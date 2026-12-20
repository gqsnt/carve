//! Low frequency, requested only while the board is visible. A generation
//! contains one or two independently checked datagrams of at most 16 names.
//! Do not display a partial generation or splice old rows into a new one.
use super::*;
use carve_sim::{Style, game::Phase};

/// Page capacity is unrelated to spatial interest or player limits.
pub const SCORE_PAGE: usize = 32;
pub const SCORE_PAGES: u8 = MAX_RUNNERS.div_ceil(SCORE_PAGE) as u8;
const HALF: usize = SCORE_PAGE / 2;
const _: () =
    assert!(SCORE_PAGE == 32 && 17 + HALF * (4 + 1 + 48 + 2 + 2 + 3 + 4 + 2) <= codec::PAYLOAD);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Standing {
    pub session: SessionId,
    pub name: Name,
    pub style: Style,
    pub phase: Phase,
    pub spectating: bool,
    pub single_stage: bool,
    pub track: u16,
    pub stage: u16,
    pub elapsed_ms: u32,
    pub ping_ms: Option<u16>,
}

impl Standing {
    pub fn from_hud(
        session: SessionId,
        name: Name,
        style: Style,
        hud: Readout,
        ping_ms: Option<u16>,
    ) -> Self {
        Self {
            session,
            name,
            style,
            ping_ms,
            phase: hud.phase,
            spectating: hud.watching.is_some(),
            track: hud.track,
            stage: hud.display_stage(hud.stage),
            single_stage: hud.single_stage,
            elapsed_ms: (hud.elapsed_ns / 1_000_000).min(u64::from(u32::MAX)) as u32,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Scoreboard {
    pub tick: u32,
    /// Page-local viewer index, or u8::MAX when the viewer is on another page.
    pub viewer: u8,
    pub total: u16,
    pub requested: u8,
    pub world_epoch: u32,
    pub slots: [Option<Standing>; SCORE_PAGE],
}

impl Scoreboard {
    pub fn pages(&self) -> u8 {
        usize::from(self.total).div_ceil(SCORE_PAGE).max(1) as u8
    }
    pub fn page(&self) -> u8 {
        self.requested.min(self.pages() - 1)
    }
    fn valid(&self, mask: u32) -> bool {
        let total = usize::from(self.total);
        let local = total
            .saturating_sub(usize::from(self.page()) * SCORE_PAGE)
            .min(SCORE_PAGE);
        (1..=MAX_RUNNERS).contains(&total)
            && self.requested < SCORE_PAGES
            && local == mask.count_ones() as usize
            && if self.viewer == u8::MAX {
                total > local
            } else {
                usize::from(self.viewer) < SCORE_PAGE && mask & (1 << self.viewer) != 0
            }
    }
    pub fn send(&self, token: u64, mut send: impl FnMut(&Packet)) -> Option<usize> {
        let mask = self
            .slots
            .iter()
            .enumerate()
            .fold(0_u32, |mask, (i, s)| mask | (u32::from(s.is_some()) << i));
        self.valid(mask).then_some(())?;
        let mut count = 0;
        for (page, rows) in self.slots.as_chunks::<HALF>().0.iter().enumerate() {
            if rows.iter().all(Option::is_none) {
                continue;
            }
            let packet = codec::packet(PacketKind::Scores, token, |b| {
                b.u32(self.tick)?;
                b.u8(self.viewer)?;
                b.u32(mask)?;
                b.u8(page as u8)?;
                for row in rows.iter().flatten() {
                    b.u32(row.session.0)?;
                    b.string(&row.name)?;
                    b.u16(row.track)?;
                    b.u16(row.stage)?;
                    b.u8(row.style.wire_id())?;
                    b.u8(row.phase.wire_id())?;
                    b.u8(u8::from(row.spectating) | (u8::from(row.single_stage) << 1))?;
                    b.u32(row.elapsed_ms)?;
                    b.u16(row.ping_ms.unwrap_or(u16::MAX))?;
                }
                b.u32(self.world_epoch)?;
                b.u8(self.requested)?;
                b.u16(self.total)
            })?;
            send(&packet);
            count += 1;
        }
        Some(count)
    }
}

struct Page {
    tick: u32,
    viewer: u8,
    mask: u32,
    requested: u8,
    total: u16,
    world_epoch: u32,
    number: usize,
    rows: [Option<Standing>; HALF],
}

impl Page {
    fn parse(p: &PacketRef<'_>) -> Option<Self> {
        p.parse(PacketKind::Scores, |r| {
            let tick = r.u32()?;
            let viewer = r.u8()?;
            let mask = r.u32()?;
            let number = r.u8()? as usize;
            if number > 1 {
                return None;
            }
            let used = (mask >> (number * HALF)) as u16;
            if used == 0 {
                return None;
            }
            let mut rows = [None; HALF];
            for (i, dst) in rows.iter_mut().enumerate() {
                if used & (1 << i) == 0 {
                    continue;
                }
                let session = SessionId(r.u32()?);
                if session.0 == 0 {
                    return None;
                }
                let name: Name = r.string()?;
                if name.is_empty() || name.trim() != name.as_str() {
                    return None;
                }
                let track = r.u16()?;
                let stage = r.u16()?;
                let style = Style::from_wire_id(r.u8()?)?;
                let phase = Phase::from_wire_id(r.u8()?)?;
                let flags = r.u8()?;
                (flags & !3 == 0).then_some(())?;
                let elapsed_ms = r.u32()?;
                let ping = r.u16()?;
                *dst = Some(Standing {
                    session,
                    name,
                    track,
                    stage,
                    elapsed_ms,
                    style,
                    phase,
                    spectating: flags & 1 != 0,
                    single_stage: flags & 2 != 0,
                    ping_ms: (ping != u16::MAX).then_some(ping),
                });
            }
            let world_epoch = r.u32()?;
            let requested = r.u8()?;
            let total = r.u16()?;
            (Scoreboard {
                tick,
                viewer,
                total,
                requested,
                world_epoch,
                ..Default::default()
            })
            .valid(mask)
            .then_some(())?;
            Some(Self {
                tick,
                world_epoch,
                requested,
                total,
                viewer,
                mask,
                number,
                rows,
            })
        })
    }

    fn put(self, board: &mut Scoreboard) {
        let start = self.number * HALF;
        board.slots[start..start + HALF].copy_from_slice(&self.rows);
    }
}

#[derive(Default)]
pub(super) struct Scores {
    partial: Option<Page>,
    pub current: Option<Scoreboard>,
    pub request: u8,
    pub world_epoch: u32,
}

impl Scores {
    pub fn select(&mut self, page: u8, epoch: u32) {
        if self.request != page || self.world_epoch != epoch {
            self.partial = None;
            self.current = None;
            self.request = page;
            self.world_epoch = epoch;
        }
    }
    pub fn receive(&mut self, p: &PacketRef<'_>) -> Option<bool> {
        let page = Page::parse(p)?;
        if page.requested != self.request || page.world_epoch != self.world_epoch {
            return Some(false);
        }
        if self
            .current
            .as_ref()
            .is_some_and(|b| !after(page.tick, b.tick))
            || self
                .partial
                .as_ref()
                .is_some_and(|other| after(other.tick, page.tick))
        {
            return Some(false);
        }
        let mut board = Scoreboard {
            tick: page.tick,
            viewer: page.viewer,
            requested: page.requested,
            world_epoch: page.world_epoch,
            total: page.total,
            ..Default::default()
        };
        if page.mask as u16 != 0 && page.mask >> HALF != 0 {
            match self.partial.as_ref() {
                Some(first) if first.tick == page.tick => {
                    if first.mask != page.mask
                        || first.viewer != page.viewer
                        || first.requested != page.requested
                        || first.total != page.total
                        || first.world_epoch != page.world_epoch
                    {
                        return None;
                    }
                    if first.number == page.number {
                        return Some(false);
                    }
                    self.partial.take()?.put(&mut board);
                }
                _ => {
                    self.partial = Some(page);
                    return Some(false);
                }
            }
        }
        self.partial = None;
        page.put(&mut board);
        self.current = Some(board);
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, Result};

    fn entries(tick: u32, mask: u32) -> Result<(Scoreboard, Vec<Packet>)> {
        let mut b = Scoreboard {
            tick,
            viewer: mask.trailing_zeros() as u8,
            total: mask.count_ones() as u16,
            ..Scoreboard::default()
        };
        for (i, s) in b.slots.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                *s = Some(Standing {
                    session: SessionId(700 + i as u32),
                    name: Name::from(&format!("{i:048}")).ok().context("long name")?,
                    style: Style::ALL[i % 6],
                    phase: Phase::ALL[(i / 2) % 6],
                    spectating: i % 2 == 0,
                    single_stage: i % 3 == 0,
                    track: i as u16,
                    stage: 33 - i as u16,
                    elapsed_ms: u32::MAX - i as u32,
                    ping_ms: (i % 4 != 0).then_some((i * 4) as u16),
                });
            }
        }
        let mut packets = vec![];
        let sent = b
            .send(12, |p| packets.push(p.clone()))
            .context("packet exceeded MTU")?;
        assert_eq!(sent, packets.len());
        Ok((b, packets))
    }

    #[test]
    fn reorder_duplicates_loss_wrap_and_departure() -> Result<()> {
        let mut scores = Scores::default();
        let (full, p) = entries(u32::MAX - 1, u32::MAX)?;
        assert_eq!(p.len(), 2);
        let wire = |p: &Packet| scores.receive(&decode(p)?);
        let mut apply = wire;
        assert_eq!(apply(&p[1]), Some(false));
        assert_eq!(apply(&p[1]), Some(false));
        assert_eq!(apply(&p[0]), Some(true));
        assert_eq!(scores.current.as_ref(), Some(&full));

        let (_, next) = entries(u32::MAX, 0x80000001)?;
        let (latest, only) = entries(1, 1 << 31)?;
        assert_eq!(
            scores.receive(&decode(&next[1]).context("bad frame")?),
            Some(false)
        );
        assert_eq!(scores.current.as_ref(), Some(&full));
        assert_eq!(
            scores.receive(&decode(&only[0]).context("bad frame")?),
            Some(true)
        );
        assert_eq!(
            scores.receive(&decode(&next[0]).context("bad frame")?),
            Some(false)
        );
        assert_eq!(scores.current.as_ref(), Some(&latest));
        Ok(())
    }
    #[test]
    fn malformed_scores_cannot_replace_the_board() -> Result<()> {
        let (b, p) = entries(5, 1)?;
        let frame = decode(&p[0]).context("bad frame")?;
        let mut scores = Scores::default();
        for n in 0..frame.payload.len() {
            assert_eq!(
                scores.receive(&PacketRef {
                    payload: &frame.payload[..n],
                    ..frame
                }),
                None
            );
        }
        for (index, value) in [
            (4, 32),
            (4, 1),
            (9, 2),
            (14, 255),
            (15, 0),
            (15, 255),
            (67, 7),
            (67, 7 << 3),
            (68, 7),
            (69, 4),
        ] {
            let mut payload = frame.payload.to_vec();
            payload[index] = value;
            assert_eq!(
                scores.receive(&PacketRef {
                    payload: &payload,
                    ..frame
                }),
                None
            );
        }
        assert!(scores.current.is_none());
        assert_eq!(scores.receive(&frame), Some(true));
        assert_eq!(scores.current, Some(b));
        Ok(())
    }
}
