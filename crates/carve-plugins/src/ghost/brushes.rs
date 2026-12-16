//! Only a frame that changes visible brush state carries a new list.
//! CGH4 uses the high bit of the legacy brush count to mark simultaneous
//! platform displacements. Seek keys can still point at one self-contained
//! list, and a recording with no moving brushes stays byte-identical CGH3.
use super::{Map, MapState, read_var};
use anyhow::Result;
use arrayvec::ArrayVec;
use carve_sim::game::MAX_MOVING;

const N: usize = 64;
const MOVERS: u8 = 128;
// Two bytes for eye height, two counts, five-byte entity varints and
// four bytes of exact scalar travel per active platform.
pub(super) type Tail = ArrayVec<u8, { 4 + N * 5 + MAX_MOVING * 9 }>;

#[derive(Default)]
pub(super) struct Brushes {
    switches: ArrayVec<(u32, bool), N>,
    moving: ArrayVec<(u32, f32), MAX_MOVING>,
}

fn varint(out: &mut Tail, mut id: u32) {
    while id >= 128 {
        out.push((id as u8) | 128);
        id >>= 7;
    }
    out.push(id as u8);
}

impl Brushes {
    pub fn clear(&mut self) {
        self.switches.clear();
        self.moving.clear();
    }
    pub fn has_motion(&self) -> bool {
        !self.moving.is_empty()
    }

    pub fn update(
        &mut self,
        changes: impl Iterator<Item = (u32, bool)> + Clone,
        positions: impl Iterator<Item = (u32, f32)> + Clone,
        out: &mut Tail,
    ) -> Option<bool> {
        if self.switches.iter().copied().eq(changes.clone())
            && self.moving.iter().copied().eq(positions.clone())
        {
            return Some(false);
        }
        self.clear();
        let at = out.len();
        out.push(0);
        for (id, on) in changes {
            if id == 0 || id > u32::MAX / 2 {
                return None;
            }
            self.switches.try_push((id, on)).ok()?;
            varint(out, (id << 1) | u32::from(on));
        }
        out[at] = self.switches.len() as u8;
        let mut positions = positions.peekable();
        if positions.peek().is_some() {
            out[at] |= MOVERS;
            let n = out.len();
            out.push(0);
            for (id, travel) in positions {
                if id == 0 || !(-131072. ..=131072.).contains(&travel) {
                    return None;
                }
                self.moving.try_push((id, travel)).ok()?;
                varint(out, id);
                out.extend(travel.to_le_bytes());
            }
            out[n] = self.moving.len() as u8;
        }
        Some(true)
    }

    pub fn read(data: &[u8], pos: &mut usize) -> Option<Self> {
        let header = *data.get(*pos)?;
        *pos += 1;
        let count = header & !MOVERS;
        if usize::from(count) > N {
            return None;
        }
        let mut list = Self::default();
        for _ in 0..count {
            let entry = read_var(data, pos)?;
            let id = entry >> 1;
            if id == 0 || list.switches.iter().any(|&(entity, _)| entity == id) {
                return None;
            }
            list.switches.push((id, entry & 1 != 0));
        }
        if header & MOVERS != 0 {
            let count = usize::from(*data.get(*pos)?);
            *pos += 1;
            if data.get(3) != Some(&b'4') || !(1..=MAX_MOVING).contains(&count) {
                return None;
            }
            for _ in 0..count {
                let id = read_var(data, pos)?;
                let position = f32::from_le_bytes(data.get(*pos..*pos + 4)?.try_into().ok()?);
                *pos += 4;
                if id == 0
                    || !(-131072. ..=131072.).contains(&position)
                    || list.moving.iter().any(|&(e, _)| e == id)
                {
                    return None;
                }
                list.moving.push((id, position));
            }
        }
        Some(list)
    }

    pub fn apply(&self, map: &Map, io: &mut MapState) -> Result<()> {
        map.replay_brushes(io, &self.switches)?;
        map.replay_offsets(io, &self.moving)
    }
}
