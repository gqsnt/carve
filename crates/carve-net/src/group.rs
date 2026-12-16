//! Event membership rides in authoritative snapshots. The infrequently
//! changed results list has its own reliable generation and no avatar slots.
use super::{
    AvatarStyle, SessionId,
    codec::{Buffer, Reader},
};
use arrayvec::{ArrayString, ArrayVec};
pub use carve_ext_abi::{
    Caption,
    world::{MAX_GROUP, Stage, Status},
};
use std::sync::Arc;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Membership {
    pub id: u32,
    pub user: SessionId,
    /// Number of *subsequent* movement steps still frozen.
    pub freeze_ticks: u16,
    pub elapsed: u32,
}
impl Membership {
    pub(super) fn write(self, b: &mut Buffer<4096>) -> Option<()> {
        b.u32(self.id)?;
        b.u32(self.user.0)?;
        b.u16(self.freeze_ticks)?;
        b.u32(self.elapsed)
    }
    pub(super) fn read(r: &mut Reader<'_>) -> Option<Self> {
        let id = r.u32()?;
        let user = SessionId(r.u32()?);
        let freeze_ticks = r.u16()?;
        let elapsed = r.u32()?;
        (id != 0 && user.0 != 0 && (freeze_ticks == 0 || elapsed == 0)).then_some(Self {
            id,
            user,
            freeze_ticks,
            elapsed,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub user: SessionId,
    pub name: ArrayString<16>,
    pub status: Status,
    pub gate: u16,
    pub ticks: u32,
    pub style: AvatarStyle,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub epoch: u32,
    pub id: u32,
    pub title: Caption,
    pub round: u8,
    pub phase: Stage,
    pub eligible: bool,
    pub rows: ArrayVec<Row, MAX_GROUP>,
}
pub const MAX_BYTES: usize = 8192;
impl Table {
    pub fn rank(&self, user: SessionId) -> Option<usize> {
        self.rows.iter().position(|v| v.user == user).map(|p| p + 1)
    }
    pub fn participant(&self, user: SessionId) -> Option<&Row> {
        self.rows.iter().find(|r| r.user == user)
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        let mut b = Buffer::<MAX_BYTES>::default();
        b.u32(self.epoch)?;
        b.u32(self.id)?;
        b.string(&self.title)?;
        b.u8(self.round)?;
        b.u8(self.phase as u8)?;
        b.u8(self.eligible.into())?;
        b.u8(self.rows.len() as u8)?;
        for p in &self.rows {
            b.u32(p.user.0)?;
            b.string(&p.name)?;
            b.u8(p.status as u8)?;
            b.u16(p.gate)?;
            b.u32(p.ticks)?;
            match p.style {
                AvatarStyle::Solid => b.u8(0)?,
                AvatarStyle::Hidden => b.u8(1)?,
                AvatarStyle::Ghost {
                    alpha,
                    fade_near,
                    tint,
                } => {
                    b.u8(2)?;
                    b.u8(alpha)?;
                    b.u16(fade_near)?;
                    b.bytes(&tint)?;
                }
            }
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_BYTES {
            return None;
        }
        let mut r = Reader(bytes);
        let epoch = r.u32()?;
        let id = r.u32()?;
        let title: Caption = r.string()?;
        let round = r.u8()?;
        let phase = Stage::read(r.u8()?)?;
        let eligible = r.flag()?;
        let n = usize::from(r.u8()?);
        if epoch == 0 || id == 0 || title.is_empty() || !(1..=MAX_GROUP).contains(&n) {
            return None;
        }
        let mut rows = ArrayVec::new();
        let mut ids = ArrayVec::<u32, MAX_GROUP>::new();
        for _ in 0..n {
            let user = SessionId(r.u32()?);
            if user.0 == 0 {
                return None;
            }
            ids.push(user.0);
            let name: ArrayString<16> = r.string()?;
            let status = Status::read(r.u8()?)?;
            let gate = r.u16()?;
            let ticks = r.u32()?;
            let style = match r.u8()? {
                0 => AvatarStyle::Solid,
                1 => AvatarStyle::Hidden,
                2 => {
                    let alpha = r.u8()?;
                    let fade_near = r.u16()?;
                    if !(1..=4096).contains(&fade_near) {
                        return None;
                    }
                    AvatarStyle::Ghost {
                        alpha,
                        fade_near,
                        tint: r.take(3)?.try_into().ok()?,
                    }
                }
                _ => return None,
            };
            rows.try_push(Row {
                user,
                name,
                status,
                gate,
                ticks,
                style,
            })
            .ok()?;
        }
        ids.sort_unstable();
        if ids.windows(2).any(|p| p[0] == p[1]) || !r.0.is_empty() {
            return None;
        }
        Some(Self {
            epoch,
            id,
            title,
            round,
            phase,
            eligible,
            rows,
        })
    }
}
impl super::View {
    /// Client command sequence time, including unacknowledged movement.
    pub fn frozen(&self, at: u32) -> bool {
        self.group.is_some_and(|g| {
            at.wrapping_sub(self.tick) <= u32::from(g.freeze_ticks) && g.freeze_ticks != 0
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_hundred_standings_are_independent_of_avatar_slots() {
        let mut board = Table {
            epoch: 7,
            id: 1,
            title: Caption::from("Example").unwrap(),
            round: 9,
            phase: Stage::Running,
            eligible: true,
            rows: ArrayVec::new(),
        };
        for i in 1..=200 {
            board.rows.push(Row {
                user: SessionId(i),
                name: ArrayString::from("1234567890123456").unwrap(),
                status: Status::Running,
                gate: 3,
                ticks: 144,
                style: AvatarStyle::Ghost {
                    alpha: 100,
                    fade_near: 99,
                    tint: [1, 2, 3],
                },
            });
        }
        let bytes = board.encode().unwrap();
        assert!(bytes.len() < 7100);
        let copy = Table::decode(&bytes).unwrap();
        assert_eq!(copy, board);
        assert_eq!(copy.rank(SessionId(199)), Some(199));
        assert!(Table::decode(&bytes[..bytes.len() - 1]).is_none());
        board.rows[199] = board.rows[161];
        assert!(Table::decode(&board.encode().unwrap()).is_none());
        let v = super::super::View {
            tick: u32::MAX - 5,
            group: Some(Membership {
                freeze_ticks: 8,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(v.frozen(2));
        assert!(!v.frozen(3));
    }
}
