//! Typed transition protocol. The endpoint stays fixed across a move.
//! A unique serial distinguishes separate attempts into the same epoch.
use super::{
    codec::{Buffer, Reader},
    *,
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Destination {
    pub serial: u32,
    pub world_epoch: u32,
}
impl Destination {
    fn packet(self, token: u64, kind: PacketKind) -> Option<Packet> {
        codec::packet(kind, token, |b| {
            b.u32(self.serial)?;
            b.u32(self.world_epoch)
        })
    }
    pub fn enter(self, token: u64) -> Option<Packet> {
        self.packet(token, PacketKind::Enter)
    }
    pub fn stay(self, token: u64) -> Option<Packet> {
        self.packet(token, PacketKind::Stay)
    }
    pub fn read_packet(p: &PacketRef<'_>) -> Option<Self> {
        if !matches!(p.kind, PacketKind::Enter | PacketKind::Stay) {
            return None;
        }
        let mut r = Reader(p.payload);
        let dest = Self::read(&mut r)?;
        r.0.is_empty().then_some(dest)
    }
    fn read(r: &mut Reader<'_>) -> Option<Self> {
        let serial = r.u32()?;
        let world_epoch = r.u32()?;
        (serial != 0 && world_epoch != 0).then_some(Self {
            serial,
            world_epoch,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Prepare,
    Commit,
    Abort,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldTransition {
    pub destination: Destination,
    pub phase: Phase,
    pub info: ServerInfo,
}
impl WorldTransition {
    pub fn encode(self) -> Option<Arc<[u8]>> {
        let mut b = Buffer::<512>::default();
        b.u32(self.destination.serial)?;
        b.u32(self.destination.world_epoch)?;
        b.u8(self.phase as u8)?;
        b.info(self.info, true)?;
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let destination = Destination::read(&mut r)?;
        let phase = *[Phase::Prepare, Phase::Commit, Phase::Abort].get(usize::from(r.u8()?))?;
        let info = r.info(true)?;
        r.0.is_empty().then_some(Self {
            destination,
            phase,
            info,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub destination: Destination,
    pub ready: bool,
}
impl Prepared {
    pub fn encode(self) -> Arc<[u8]> {
        let mut b = [0; 9];
        b[..4].copy_from_slice(&self.destination.serial.to_le_bytes());
        b[4..8].copy_from_slice(&self.destination.world_epoch.to_le_bytes());
        b[8] = u8::from(self.ready);
        b.into()
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let destination = Destination::read(&mut r)?;
        let ready = r.flag()?;
        r.0.is_empty().then_some(Self { destination, ready })
    }
}

/// A deep link cannot carry arbitrary server commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Navigate {
    Join(SessionId),
    Watch(SessionId),
    World(u32),
    Record(i64),
    Report(i64),
    Invite(auth::Invite),
}
impl Navigate {
    pub fn encode(self) -> Arc<[u8]> {
        let mut b = Vec::with_capacity(82);
        let (op, id) = match self {
            Self::Join(s) => (0, s.0),
            Self::Watch(s) => (1, s.0),
            Self::World(w) => (2, w),
            Self::Record(n) | Self::Report(n) => {
                b.push(if matches!(self, Self::Record(_)) {
                    3
                } else {
                    4
                });
                b.extend_from_slice(&n.to_le_bytes());
                return b.into();
            }
            Self::Invite(i) => {
                b.push(5);
                b.extend_from_slice(i.bytes());
                return b.into();
            }
        };
        b.push(op);
        b.extend_from_slice(&id.to_le_bytes());
        b.into()
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (&op, raw) = bytes.split_first()?;
        match op {
            0..=2 => {
                let id = u32::from_le_bytes(raw.try_into().ok()?);
                (id != 0).then_some(match op {
                    0 => Self::Join(SessionId(id)),
                    1 => Self::Watch(SessionId(id)),
                    _ => Self::World(id),
                })
            }
            3 | 4 => {
                let id = i64::from_le_bytes(raw.try_into().ok()?);
                (id > 0).then_some(if op == 3 {
                    Self::Record(id)
                } else {
                    Self::Report(id)
                })
            }
            5 => Some(Self::Invite(auth::Invite::decode(raw)?)),
            _ => None,
        }
    }
}

pub const WORLDS: usize = 12;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Role {
    Featured,
    Rally,
    Overtime,
    Draining,
}
impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Self::Featured => "Featured",
            Self::Rally => "Rally",
            Self::Overtime => "Overtime",
            Self::Draining => "Draining",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WorldRow {
    pub epoch: u32,
    pub role: Role,
    pub players: u16,
    pub map: Text,
    pub tier: Option<u8>,
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Member {
    pub session: SessionId,
    pub name: Name,
    pub epoch: u32,
}
#[derive(Default, Clone, PartialEq, Eq, Debug)]
pub struct HubSummary {
    pub total: u32,
    pub recommended: ServerName,
    pub address: ServerName,
    pub worlds: ArrayVec<WorldRow, WORLDS>,
    /// Leader first. A party is scoped to the current Hub.
    pub party: ArrayVec<Member, 5>,
}
impl HubSummary {
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        let mut b = Buffer::<4096>::default();
        b.u32(self.total)?;
        b.string(&self.recommended)?;
        b.string(&self.address)?;
        b.u8(self.worlds.len() as u8)?;
        for w in &self.worlds {
            b.u32(w.epoch)?;
            b.u8(w.role as u8)?;
            b.u16(w.players)?;
            b.u8(w.tier.unwrap_or(0))?;
            b.string(&w.map)?;
        }
        b.u8(self.party.len() as u8)?;
        for p in &self.party {
            b.u32(p.session.0)?;
            b.u32(p.epoch)?;
            b.string(&p.name)?;
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let mut v = Self {
            total: r.u32()?,
            recommended: r.string()?,
            address: r.string()?,
            ..Default::default()
        };
        let mut featured = 0;
        for _ in 0..r.u8()? {
            let epoch = r.u32()?;
            let role = *[Role::Featured, Role::Rally, Role::Overtime, Role::Draining]
                .get(usize::from(r.u8()?))?;
            featured += u8::from(role == Role::Featured);
            let players = r.u16()?;
            let tier = match r.u8()? {
                0 => None,
                i @ 1..=8 => Some(i),
                _ => return None,
            };
            let map: Text = r.string()?;
            if !valid_stem(&map)
                || epoch == 0
                || players as usize > MAX_RUNNERS
                || v.worlds
                    .iter()
                    .any(|w| w.epoch == epoch || w.map.eq_ignore_ascii_case(&map))
            {
                return None;
            }
            v.worlds
                .try_push(WorldRow {
                    epoch,
                    role,
                    players,
                    tier,
                    map,
                })
                .ok()?;
        }
        for _ in 0..r.u8()? {
            let session = SessionId(r.u32()?);
            let epoch = r.u32()?;
            let name: Name = r.string()?;
            if name.trim().is_empty()
                || session.0 == 0
                || v.party.iter().any(|m| m.session == session)
                || !v.worlds.iter().any(|w| w.epoch == epoch)
            {
                return None;
            }
            v.party
                .try_push(Member {
                    session,
                    epoch,
                    name,
                })
                .ok()?;
        }
        (featured == 1 && r.0.is_empty()).then_some(v)
    }
}
