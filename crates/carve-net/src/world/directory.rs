//! Two independent reliable values. Never put audience-specific fields
//! (even a party location) in the shared public directory.
use super::*;
use reliable::Key;

const FORMAT: u8 = 1;
pub const WORLDS: usize = 32;
pub const PRIVATE_WORLDS: usize = 8;
pub const CHANNEL_BITS: usize = 30;
pub const CAN_CREATE_VIP: u32 = 1 << 30;
pub const IS_STAFF: u32 = 1 << 31;

pub mod flags {
    pub const CHANNEL: u16 = 1;
    pub const ROTATING: u16 = 2;
    pub const LOCKED: u16 = 4;
    pub const PRIVATE: u16 = 8;
    pub const UNLISTED: u16 = 16;
    pub const UNRANKED: u16 = 32;
    pub const WATCH_ONLY: u16 = 64;
    // Recipient-only hints in the existing flags field. Authorization stays at the Hub.
    pub const OWNER: u16 = 128;
    pub const SOLO: u16 = 256;
}

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum DirectoryState {
    Dormant,
    Preparing,
    Active,
    Overtime,
    Draining,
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
    pub fn locked(&self, index: usize, caps: u32) -> bool {
        self.flags & flags::LOCKED != 0
            && (self.flags & flags::CHANNEL == 0
                || index >= CHANNEL_BITS
                || caps & (1 << index) == 0)
    }
    /// UI hint only. The Hub checks authorization again on every move.
    pub fn navigate(&self, current: u32, index: usize, caps: u32) -> Option<Navigate> {
        if self.epoch != 0 && self.epoch == current
            || self.locked(index, caps)
            || self.flags & flags::WATCH_ONLY != 0
            || self.state == DirectoryState::Draining && self.flags & flags::CHANNEL == 0
        {
            return None;
        }
        if self.flags & flags::CHANNEL != 0 {
            Some(Navigate::Channel(self.channel_id))
        } else {
            (self.epoch != 0).then_some(Navigate::World(self.epoch))
        }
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
    /// Count of unlisted rooms only. Hidden rooms are entirely absent.
    pub hidden_rooms: u16,
    pub recommended: ServerName,
    pub address: ServerName,
    pub worlds: ArrayVec<DirectoryRow, WORLDS>,
}
impl HubSummary {
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        let mut b = Buffer::<{ Key::Hub.cap() }>::default();
        b.u8(FORMAT)?;
        b.u16(self.landing)?;
        b.u32(self.total)?;
        b.u16(self.hidden_rooms)?;
        b.string(&self.recommended)?;
        b.string(&self.address)?;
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
            hidden_rooms: r.u16()?,
            recommended: r.string()?,
            address: r.string()?,
            worlds: read_rows(r)?,
        })
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct Member {
    pub session: SessionId,
    pub name: Name,
    /// Zero when the location is outside this viewer's audience.
    pub epoch: u32,
}

#[derive(Default, Clone, PartialEq, Eq, Debug, Hash)]
pub struct Personal {
    /// Leader first. A party is scoped to the current Hub.
    pub party: ArrayVec<Member, 5>,
    pub private_worlds: ArrayVec<DirectoryRow, PRIVATE_WORLDS>,
    /// Low bits correspond to the stable leading public channel rows.
    pub viewer_caps: u32,
}
impl Personal {
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        let mut b = Buffer::<{ Key::Personal.cap() }>::default();
        b.u8(FORMAT)?;
        b.u32(self.viewer_caps)?;
        b.u8(self.party.len() as u8)?;
        for p in &self.party {
            b.u32(p.session.0)?;
            b.u32(p.epoch)?;
            b.string(&p.name)?;
        }
        rows(&mut b, &self.private_worlds)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        if bytes.len() > Key::Personal.cap() || r.u8()? != FORMAT {
            return None;
        }
        let viewer_caps = r.u32()?;
        let mut party = ArrayVec::<Member, 5>::new();
        for _ in 0..r.u8()? {
            let session = SessionId(r.u32()?);
            let epoch = r.u32()?;
            let name: Name = r.string()?;
            if name.trim().is_empty()
                || session.0 == 0
                || party.iter().any(|m| m.session == session)
            {
                return None;
            }
            party
                .try_push(Member {
                    session,
                    epoch,
                    name,
                })
                .ok()?;
        }
        Some(Self {
            party,
            viewer_caps,
            private_worlds: read_rows(r)?,
        })
    }
}
