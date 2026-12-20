//! Private, replaceable tool state. No board authority or personal tape
//! crosses this lane. Moving comparison poses use the existing Peers codec.
use super::{
    Avatar, Name, Peers, SessionId, Text,
    codec::{Buffer, Reader},
};
use arrayvec::{ArrayString, ArrayVec};
use std::sync::Arc;

pub const GHOSTS: usize = 6;
pub const SAVES: usize = 15;
pub const FIRST_VIRTUAL: u32 = u32::MAX - GHOSTS as u32;
const VERSION: u8 = 1;
const LIMIT: usize = super::reliable::Extension::Tools.cap();

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ghost {
    pub label: ArrayString<8>,
    pub player: Name,
    pub elapsed_ns: u64,
    /// Correlates a visible WR row with a comparison, never an action ID.
    pub record_token: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Checkpoint {
    pub stage: u16,
    pub speed: u32,
    pub elapsed_ns: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tools {
    pub active: [Option<Ghost>; GHOSTS],
    pub nominated: Option<Text>,
    pub saved: [Option<u64>; 3],
    pub finish: Option<(u8, u64)>,
    /// Saves belong to one board, even while watching another runner.
    pub checkpoint_track: u16,
    pub selected: u8,
    pub checkpoints: ArrayVec<Checkpoint, SAVES>,
}

impl Tools {
    pub fn count(&self) -> usize {
        self.active.iter().flatten().count()
    }
    fn valid(&self) -> bool {
        (self.checkpoints.is_empty() == (self.selected == 0))
            && usize::from(self.selected) <= self.checkpoints.len()
            && (self.selected > 0 || self.checkpoint_track == 0)
            && self
                .finish
                .is_none_or(|(s, ns)| (1..=30).contains(&s) && ns > 0)
            && self.nominated.as_deref().is_none_or(super::valid_stem)
            && !self.saved.contains(&Some(0))
            && self.active.iter().flatten().all(|g| {
                !g.label.is_empty()
                    && g.label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'#')
                    && !g.player.is_empty()
                    && !g.player.chars().any(char::is_control)
                    && g.elapsed_ns > 0
            })
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        self.valid().then_some(())?;
        let mut b = Buffer::<LIMIT>::default();
        b.u8(VERSION)?;
        for slot in &self.active {
            b.u8(u8::from(slot.is_some()))?;
            if let Some(g) = slot {
                b.string(&g.label)?;
                b.string(&g.player)?;
                b.u64(g.elapsed_ns)?;
                b.u64(g.record_token)?;
            }
        }
        b.string(self.nominated.as_deref().unwrap_or_default())?;
        for saved in self.saved {
            b.u64(saved.unwrap_or(0))?;
        }
        b.u8(self.finish.map_or(0, |v| v.0))?;
        if let Some((_, ns)) = self.finish {
            b.u64(ns)?;
        }
        b.u8(self.selected)?;
        b.u8(self.checkpoints.len() as u8)?;
        if !self.checkpoints.is_empty() {
            b.u16(self.checkpoint_track)?;
        }
        for cp in &self.checkpoints {
            b.u16(cp.stage)?;
            b.u32(cp.speed)?;
            b.u64(cp.elapsed_ns)?;
        }
        Some(b.0.as_slice().into())
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        (bytes.len() <= LIMIT && r.u8()? == VERSION).then_some(())?;
        let mut tools = Self::default();
        for slot in &mut tools.active {
            if r.flag()? {
                *slot = Some(Ghost {
                    label: r.string()?,
                    player: r.string()?,
                    elapsed_ns: r.u64()?,
                    record_token: r.u64()?,
                });
            }
        }
        let map: Text = r.string()?;
        tools.nominated = (!map.is_empty()).then_some(map);
        for saved in &mut tools.saved {
            let time = r.u64()?;
            *saved = (time != 0).then_some(time);
        }
        let seconds = r.u8()?;
        if seconds != 0 {
            tools.finish = Some((seconds, r.u64()?));
        }
        tools.selected = r.u8()?;
        let n = usize::from(r.u8()?);
        (n <= SAVES).then_some(())?;
        if n != 0 {
            tools.checkpoint_track = r.u16()?;
        }
        for _ in 0..n {
            tools.checkpoints.push(Checkpoint {
                stage: r.u16()?,
                speed: r.u32()?,
                elapsed_ns: r.u64()?,
            });
        }
        (r.0.is_empty() && tools.valid()).then_some(tools)
    }
}

/// A second sparse interest window keeps 31 real runners intact. The held
/// marker has no pose, so even the final all-empty update is unambiguous.
/// Slots 0 and 1 normally use View. A borrowed camera slot spills here too.
pub fn comparisons(world_epoch: u32, tick: u32, poses: [Option<Avatar>; GHOSTS]) -> Peers {
    let mut peers = Peers {
        world_epoch,
        tick,
        held: 1,
        ..Default::default()
    };
    peers.occupants[0] = SessionId(u32::MAX);
    for (i, pose) in poses.into_iter().enumerate() {
        if pose.is_some() {
            peers.occupants[i + 1] = SessionId(FIRST_VIRTUAL + i as u32);
            peers.poses[i + 1] = pose;
        }
    }
    peers
}

pub fn is_comparison_window(p: &Peers) -> bool {
    p.held == 1
        && p.occupants[0] == SessionId(u32::MAX)
        && p.poses[0].is_none()
        && p.occupants
            .iter()
            .zip(&p.poses)
            .enumerate()
            .skip(1)
            .all(|(i, (id, pose))| {
                if pose.is_some() {
                    i <= GHOSTS && id.0 == FIRST_VIRTUAL + (i - 1) as u32
                } else {
                    id.0 == 0
                }
            })
}

/// Accept either packet order. Never draw a future comparison on an older
/// camera frame or blend across a seek when the companion packet was lost.
#[derive(Default)]
pub(super) struct ComparisonView {
    peers: super::PeerView,
    tick: Option<u32>,
    pending: Option<Peers>,
}

impl ComparisonView {
    pub fn receive(&mut self, peers: Peers, tick: u32) {
        if peers.tick == tick {
            self.tick = Some(tick);
            self.peers.receive(peers);
        } else if super::after(peers.tick, tick)
            && self
                .pending
                .as_ref()
                .is_none_or(|p| super::after(peers.tick, p.tick))
        {
            self.pending = Some(peers);
        }
    }

    pub fn advance(&mut self, tick: u32) {
        if let Some(peers) = self.pending.take_if(|p| !super::after(p.tick, tick)) {
            self.receive(peers, tick);
        }
    }

    pub fn sample(&self, tick: u32, f: f32) -> [Option<Avatar>; GHOSTS] {
        if self.tick != Some(tick) {
            return [None; GHOSTS];
        }
        let poses = self.peers.sample(f);
        std::array::from_fn(|i| poses[i + 1])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PeerView, decode, encode};
    use anyhow::{Context, Result};

    #[test]
    fn tools_fit_a_single_fragment_and_reject_bad_frames() -> Result<()> {
        let mut t = Tools {
            active: [Some(Ghost {
                label: ArrayString::from("#1000000").unwrap(),
                player: Name::from(&"a".repeat(48)).unwrap(),
                elapsed_ns: 123,
                record_token: 7,
            }); GHOSTS],
            nominated: Some(Text::from(&"a".repeat(super::super::TEXT)).unwrap()),
            saved: [Some(123); 3],
            finish: Some((30, 123)),
            selected: 15,
            checkpoint_track: 3,
            checkpoints: [Checkpoint::default(); SAVES].into_iter().collect(),
        };
        let b = t.encode().context("max tool state")?;
        assert!(b.len() <= LIMIT);
        assert_eq!(Tools::decode(&b), Some(t.clone()));
        for i in 0..b.len() {
            assert!(Tools::decode(&b[..i]).is_none());
        }
        let count = b.len() - SAVES * 14 - 2 - 1;
        // Version, presence flag, checkpoint count, selection and buffer time.
        for i in [0, 1, count, count - 1, count - 10] {
            let mut bad = b.to_vec();
            bad[i] = 255;
            assert!(Tools::decode(&bad).is_none());
        }
        let mut bad = b.to_vec();
        bad.push(0);
        assert!(Tools::decode(&bad).is_none());
        let mut no_saves = Tools::default();
        assert_eq!(
            Tools::decode(&no_saves.encode().context("empty")?),
            Some(no_saves.clone())
        );
        no_saves.checkpoint_track = 1;
        assert!(no_saves.encode().is_none());
        t.finish = Some((0, 1));
        assert!(t.encode().is_none());
        Ok(())
    }

    #[test]
    fn split_snapshot_reorders_without_showing_wrong_seek_tick() {
        let mut view = ComparisonView::default();
        let packet = |tick, x, cut| {
            let mut a = Avatar {
                cut,
                ..Default::default()
            };
            a.position.x = x;
            comparisons(1, tick, [Some(a); GHOSTS])
        };
        view.receive(packet(8, 8., 1), 7);
        assert!(view.sample(7, 1.)[2].is_none());
        view.advance(8);
        assert_eq!(view.sample(8, 1.)[2].unwrap().position.x, 8.);
        view.advance(9);
        assert!(view.sample(9, 0.)[2].is_none());
        view.receive(packet(9, 10., 1), 9);
        assert_eq!(view.sample(9, 0.5)[2].unwrap().position.x, 9.);
        view.receive(packet(11, 100., 2), 9);
        view.receive(packet(10, 12., 1), 9);
        view.advance(11);
        assert_eq!(view.sample(11, 0.)[2].unwrap().position.x, 100.);
        view.receive(packet(9, 5., 1), 11);
        assert_eq!(view.sample(11, 1.)[2].unwrap().position.x, 100.);
    }

    #[test]
    fn virtual_roster_uses_unmodified_peers_and_clears_without_touching_people() -> Result<()> {
        let mut extra = PeerView::default();
        let mut people = PeerView::default();
        let mut real = Peers {
            tick: 88,
            world_epoch: 93,
            ..Default::default()
        };
        for i in 1..crate::VISIBLE_PEERS {
            real.poses[i] = Some(Avatar::default());
            real.occupants[i] = SessionId(i as u32);
        }
        assert!(!is_comparison_window(&real));
        assert!(people.receive(real));
        let poses = [Some(Avatar::default()); GHOSTS];
        for (tick, poses) in [(88, poses), (89, [None; GHOSTS])] {
            let window = comparisons(93, tick, poses);
            let bytes = encode::peers(7, &window).context("virtual peers")?;
            let got = decode(&bytes).and_then(|p| p.peers()).context("decode")?;
            assert_eq!(got, window);
            assert!(is_comparison_window(&got));
            assert!(extra.receive(got));
            assert_eq!(extra.sample(1.)[1..=GHOSTS], poses);
            assert_eq!(people.sample(1.).iter().flatten().count(), 31);
        }
        Ok(())
    }
}
