//! Rebuild once per roster frame. Linked buckets are circular, so even
//! 500 identical positions cost at most K successors per viewer. A stage
//! ring supplies distant avatars if no adjacent cell can fill the roster.
use super::{MapWorld, Session};
use arrayvec::ArrayVec;
use carve_net::{Avatar, Peers, SessionId, VISIBLE_PEERS};
use std::collections::HashMap;

const K: usize = VISIBLE_PEERS - 1;
type Stage = (u16, u16);
type Cell = [i16; 3];

#[derive(Default, Clone, Copy)]
struct Entry {
    stage: Stage,
    cell: Cell,
    cell_next: usize,
    stage_next: usize,
    slot: u8,
    seen: u64,
    preferred: u64,
    visible: bool,
}
impl Entry {
    fn new(s: &Session) -> Self {
        Self {
            stage: (s.runner.track(), s.runner.stage()),
            cell: s
                .runner
                .player
                .position
                .to_array()
                .map(|x| (x / 512.).floor() as i16),
            visible: !s.runner.watching() && s.focus.is_none(),
            ..Default::default()
        }
    }
    fn near(&self, other: &Entry, r: u16) -> bool {
        self.stage == other.stage && (0..3).all(|c| self.cell[c].abs_diff(other.cell[c]) <= r)
    }
}

/// A viewer owns its own slot table. Index zero is reserved for self.
#[derive(Clone, Default)]
pub struct Slots {
    tags: [SessionId; VISIBLE_PEERS],
}
impl Slots {
    pub fn session(&self, wire: usize) -> Option<SessionId> {
        self.tags.get(wire).copied().filter(|s| s.0 != 0)
    }
}

pub struct Interest {
    cells: HashMap<(Stage, Cell), usize>,
    stages: HashMap<Stage, usize>,
    entries: Vec<Entry>,
    serial: u64,
    pub probes: usize,
}
impl Interest {
    pub fn new(capacity: usize) -> Self {
        Self {
            cells: HashMap::with_capacity(capacity),
            stages: HashMap::with_capacity(capacity),
            entries: vec![Entry::default(); capacity],
            serial: 0,
            probes: 0,
        }
    }
    pub fn rebuild(&mut self, world: &MapWorld) {
        self.cells.clear();
        self.stages.clear();
        self.probes = 0;
        self.entries.resize(world.capacity(), Entry::default());
        for (i, s) in world.slots.iter().enumerate() {
            let Some(s) = s else {
                self.entries[i] = Entry::default();
                continue;
            };
            let mut item = Entry::new(s);
            if item.visible {
                let head = *self.cells.entry((item.stage, item.cell)).or_insert(i);
                item.cell_next = if head == i {
                    i
                } else {
                    std::mem::replace(&mut self.entries[head].cell_next, i)
                };
                let head = *self.stages.entry(item.stage).or_insert(i);
                item.stage_next = if head == i {
                    i
                } else {
                    std::mem::replace(&mut self.entries[head].stage_next, i)
                };
            }
            self.entries[i] = item;
        }
    }
    /// shed=0 is full rate. 1/2 reduce only distant non-party poses to
    /// half/quarter rate. Always send the generation even while holding.
    pub fn select(
        &mut self,
        world: &MapWorld,
        viewer: usize,
        slots: &mut Slots,
        shed: u8,
        frame: u32,
    ) -> Peers {
        let mut out = Peers {
            world_epoch: world.world_epoch,
            tick: world.clock(),
            ..Default::default()
        };
        let Some(s) = world.session(viewer) else {
            return out;
        };
        let eye = world.focus(viewer).unwrap_or(s);
        let here = Entry::new(eye);
        self.serial = self.serial.wrapping_add(1).max(1);
        let mark = self.serial;
        self.entries[viewer].seen = mark;
        if let Some(&j) = world.by_session.get(&eye.session) {
            self.entries[j].seen = mark
        }
        let mut chosen = ArrayVec::<usize, K>::new();
        // Preserve the wire index independently of candidate order.
        for (k, key) in slots.tags.iter().enumerate().skip(1) {
            if let Some(&j) = world.by_session.get(key) {
                self.entries[j].preferred = mark;
                self.entries[j].slot = k as u8;
            }
        }
        let mut party = 0;
        for key in s.party {
            if key.0 != 0
                && let Some(&j) = world.by_session.get(&key)
                && self.pick(j, &mut chosen)
            {
                party += 1;
            }
        }
        let start = if self.entries[viewer].visible {
            Some(viewer)
        } else {
            self.cells.get(&(here.stage, here.cell)).copied()
        };
        // One-cell exit hysteresis, except when the viewer's new cell
        // is dense. Keep a minimum of half the budget for close runners.
        for key in slots.tags.iter().skip(1) {
            if let Some(&j) = world.by_session.get(key)
                && (here.near(&self.entries[j], 0)
                    || chosen.len() < K / 2 && here.near(&self.entries[j], 2))
            {
                self.pick(j, &mut chosen);
            }
        }
        if let Some(i) = start {
            self.ring(i, false, &mut chosen)
        }
        'neighbors: for x in -1..=1 {
            for y in -1..=1 {
                for z in -1..=1 {
                    if chosen.is_full() {
                        break 'neighbors;
                    }
                    if [x, y, z] == [0; 3] {
                        continue;
                    }
                    let cell = std::array::from_fn(|a| here.cell[a].saturating_add([x, y, z][a]));
                    if let Some(&i) = self.cells.get(&(here.stage, cell)) {
                        self.ring(i, false, &mut chosen)
                    }
                }
            }
        }
        if !chosen.is_full()
            && let Some(&i) = self.stages.get(&here.stage)
        {
            self.ring(
                if start == Some(viewer) { viewer } else { i },
                true,
                &mut chosen,
            );
        }
        let mut available = !1u32;
        for &j in &chosen {
            if self.entries[j].preferred == mark {
                available &= !(1 << self.entries[j].slot)
            }
        }
        for (order, &j) in chosen.iter().enumerate() {
            let e = self.entries[j];
            let slot = if e.preferred == mark {
                e.slot as usize
            } else {
                let free = available.trailing_zeros() as usize;
                available &= available - 1;
                free
            };
            let Some(other) = world.session(j) else {
                continue;
            };
            out.occupants[slot] = other.session;
            if order >= party
                && e.preferred == mark
                && !here.near(&e, 1)
                && frame.wrapping_add(slot as u32) & ((1u32 << shed.min(2)) - 1) != 0
            {
                out.held |= 1 << slot;
            } else {
                out.poses[slot] = Some(Avatar::player(&other.runner.player, other.epoch));
            }
        }
        slots.tags = out.occupants;
        slots.tags[0] = s.session;
        out
    }
    fn pick(&mut self, i: usize, chosen: &mut ArrayVec<usize, K>) -> bool {
        self.probes += 1;
        let e = &mut self.entries[i];
        if !e.visible || e.seen == self.serial || chosen.is_full() {
            return false;
        }
        e.seen = self.serial;
        chosen.push(i);
        true
    }
    fn ring(&mut self, head: usize, stage: bool, chosen: &mut ArrayVec<usize, K>) {
        let mut i = head;
        while !chosen.is_full() {
            let e = &self.entries[i];
            i = if stage { e.stage_next } else { e.cell_next };
            self.pick(i, chosen);
            if i == head {
                break;
            }
        }
    }
}

/// Token bucket in bytes. Simulation and reliable transitions take
/// priority, accruing debt against the next presentation frames.
#[derive(Default)]
pub(crate) struct Budget {
    credit: f32,
}
impl Budget {
    pub fn refill(&mut self, rate: u32, dt: f32) {
        let burst = rate as f32 * 0.25;
        self.credit = (self.credit.max(-burst) + rate as f32 * dt).min(burst);
    }
    pub fn debit(&mut self, n: u64) {
        self.credit -= n as f32
    }
    pub fn admits(&self, n: usize) -> bool {
        self.credit >= n as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_unbounded_burst_or_starvation_after_loss() {
        let mut b = Budget::default();
        for _ in 0..100 {
            b.refill(32_000, 0.01)
        }
        assert!(b.admits(8000));
        assert!(!b.admits(8001));
        b.debit(999999);
        for _ in 0..25 {
            b.refill(32_000, 0.01)
        }
        assert!(!b.admits(1));
        for _ in 0..4 {
            b.refill(32_000, 0.01)
        }
        assert!(b.admits(1200));
    }
}
