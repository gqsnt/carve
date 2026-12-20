//! One bounded public directory for static channels.
use super::*;
use reliable::Key;

const FORMAT: u8 = 1;
pub const WORLDS: usize = 32;
pub mod flags {
    pub const CHANNEL: u16 = 1;
    pub const ROTATING: u16 = 2;
    pub const LOCKED: u16 = 4;
    pub const UNRANKED: u16 = 32;
    pub const WATCH_ONLY: u16 = 64;
    /// Existing forward-compatible flag word. Staff entries are available
    /// via explicit navigation, outside the public channel selector.
    pub const RESTRICTED: u16 = 128;
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum DirectoryState {
    Dormant = 0,
    Preparing = 1,
    Active = 2,
    Overtime = 3,
    Draining = 4,
}

#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct DirectoryRow {
    pub channel_id: u16,
    pub epoch: u32,
    pub state: DirectoryState,
    pub flags: u16,
    pub players: u16,
    pub capacity: u16,
    pub tier: Option<u8>,
    pub label: ArrayString<32>,
    pub map: Option<Text>,
}

impl DirectoryRow {
    fn valid(&self, prior: &[Self]) -> bool {
        self.channel_id != 0
            && self.capacity > 0
            && usize::from(self.capacity) <= MAX_RUNNERS
            && self.players <= self.capacity
            && self.tier.is_none_or(|v| (1..=8).contains(&v))
            && !self.label.trim().is_empty()
            && !self.label.chars().any(char::is_control)
            && self.map.as_ref().is_none_or(|m| valid_stem(m))
            && !prior.iter().any(|w| {
                w.epoch == self.epoch && (self.epoch != 0 || w.channel_id == self.channel_id)
            })
    }
    /// The Hub always checks access again when handling a transfer.
    pub fn navigate(&self, current: u32) -> Option<Navigate> {
        if self.epoch != 0 && self.epoch == current
            || self.flags & (flags::WATCH_ONLY | flags::LOCKED) != 0
        {
            return None;
        }
        Some(Navigate::Channel(self.channel_id))
    }
}

fn rows<const N: usize>(b: &mut Buffer<N>, list: &[DirectoryRow]) -> Option<Arc<[u8]>> {
    b.u8(list.len().try_into().ok()?)?;
    // Reserve every row including both string lengths. A map is a hint,
    // never an identifier. Keep as many complete stems as fit, shortest
    // first, with wire order breaking ties. Never truncate a name.
    let mut budget = N.checked_sub(b.0.len())?;
    let mut names = ArrayVec::<_, WORLDS>::new();
    for (i, w) in list.iter().enumerate() {
        if !w.valid(&list[..i]) {
            return None;
        }
        budget = budget.checked_sub(18 + w.label.len())?;
        if let Some(m) = &w.map {
            names.try_push((m.len(), i)).ok()?;
        }
    }
    names.sort_unstable();
    let mut include = 0u32;
    for (len, i) in names {
        if len > budget {
            break;
        }
        budget -= len;
        include |= 1 << i;
    }
    for (i, w) in list.iter().enumerate() {
        let map = if include & (1 << i) != 0 {
            w.map.as_ref()?.as_str()
        } else {
            ""
        };
        b.u16((16 + w.label.len() + map.len()) as u16)?;
        b.u16(w.channel_id)?;
        b.u32(w.epoch)?;
        b.u8(w.state as u8)?;
        b.u16(w.flags)?;
        b.u16(w.players)?;
        b.u16(w.capacity)?;
        b.u8(w.tier.unwrap_or(0))?;
        b.string(&w.label)?;
        b.string(map)?;
    }
    Some(b.0.as_slice().into())
}

fn read_rows<const N: usize>(mut r: Reader<'_>) -> Option<ArrayVec<DirectoryRow, N>> {
    let count = usize::from(r.u8()?);
    if count > N {
        return None;
    }
    let mut list = ArrayVec::new();
    for _ in 0..count {
        let len = usize::from(r.u16()?);
        let mut row = Reader(r.take(len)?);
        let channel_id = row.u16()?;
        let epoch = row.u32()?;
        let raw_state = row.u8()?;
        let state = match raw_state {
            0 => DirectoryState::Dormant,
            1 => DirectoryState::Preparing,
            2 => DirectoryState::Active,
            3 => DirectoryState::Overtime,
            _ => DirectoryState::Draining, // unknown state is never clickable
        };
        let mut flags = row.u16()?;
        if raw_state > DirectoryState::Draining as u8 {
            flags |= flags::WATCH_ONLY;
        }
        let players = row.u16()?;
        let capacity = row.u16()?;
        let tier = match row.u8()? {
            0 => None,
            n => Some(n),
        };
        let label = row.string()?;
        let map: Text = row.string()?;
        let w = DirectoryRow {
            channel_id,
            epoch,
            state,
            flags,
            players,
            capacity,
            tier,
            label,
            map: (!map.is_empty()).then_some(map),
        };
        if !w.valid(&list) {
            return None;
        }
        list.try_push(w).ok()?;
        // Future fields at the end of this bounded row are skipped.
    }
    r.0.is_empty().then_some(list)
}

#[derive(Default, Clone, PartialEq, Eq, Debug, Hash)]
pub struct HubSummary {
    pub landing: u16,
    pub total: u32,
    pub worlds: ArrayVec<DirectoryRow, WORLDS>,
}
impl HubSummary {
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        let mut b = Buffer::<{ Key::Hub.cap() }>::default();
        b.u8(FORMAT)?;
        b.u16(self.landing)?;
        b.u32(self.total)?;
        rows(&mut b, &self.worlds)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        if bytes.len() > Key::Hub.cap() || r.u8()? != FORMAT {
            return None;
        }
        Some(Self {
            landing: r.u16()?,
            total: r.u32()?,
            worlds: read_rows(r)?,
        })
    }
}
