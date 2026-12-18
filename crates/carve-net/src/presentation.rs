//! Network-owned identifiers and presentation fields. The optional hosts
//! translate their private ABI at the server boundary.
use arrayvec::ArrayString;
use core::fmt;
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Hash)]
pub struct SessionId(pub u32);
impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AvatarStyle {
    #[default]
    Solid,
    /// Alpha is 0–255. Fade distance is in game units. Tint is RGB.
    Ghost {
        alpha: u8,
        fade_near: u16,
        tint: [u8; 3],
    },
    Hidden,
}

pub const SLOTS: usize = 8;
pub type Caption = ArrayString<20>;
/// A validated index into the shared wire banks. New observers need only
/// a free slot, never a new discriminant or an engine type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct SlotId(u8);
impl SlotId {
    pub const fn new(id: u8) -> Option<Self> {
        if (id as usize) < SLOTS {
            Some(Self(id))
        } else {
            None
        }
    }
    pub const fn get(self) -> u8 {
        self.0
    }
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Anchor {
    Centre = 1,
    Rail = 2,
    Log = 3,
    Card = 4,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ModeHint {
    #[default]
    Any = 0,
    Surf = 1,
    Bhop = 2,
}
impl ModeHint {
    pub const fn read(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Any),
            1 => Some(Self::Surf),
            2 => Some(Self::Bhop),
            _ => None,
        }
    }
}

/// Optional ascending percentage thresholds, one triple per scalar lane.
/// A zero triple leaves that lane to the client.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Hints {
    pub anchor: Option<Anchor>,
    pub mode: ModeHint,
    pub bands: [[u8; 3]; 3],
}
impl Hints {
    pub const WIDTH: usize = 11;
    pub fn encode(self) -> [u8; Self::WIDTH] {
        let mut b = [0; Self::WIDTH];
        b[0] = self.anchor.map_or(0, |s| s as u8);
        b[1] = self.mode as u8;
        b[2..].copy_from_slice(self.bands.as_flattened());
        b
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let b: &[u8; Self::WIDTH] = bytes.try_into().ok()?;
        let anchor = match b[0] {
            0 => None,
            1 => Some(Anchor::Centre),
            2 => Some(Anchor::Rail),
            3 => Some(Anchor::Log),
            4 => Some(Anchor::Card),
            _ => return None,
        };
        let mode = ModeHint::read(b[1])?;
        let mut bands = [[0; 3]; 3];
        bands.as_flattened_mut().copy_from_slice(&b[2..]);
        bands
            .iter()
            .all(|&[a, b, c]| c == 0 && b == 0 && a == 0 || a < b && b < c && c <= 100)
            .then_some(Self {
                anchor,
                mode,
                bands,
            })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Definition {
    pub hints: Hints,
    pub slot: SlotId,
    pub order: u8,
    pub caption: Caption,
    pub accent: u8,
}
/// These scalar lanes are the only routinely replicated widget data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Values(pub [[i32; 3]; SLOTS]);
impl Values {
    pub fn set(&mut self, slot: SlotId, values: [i32; 3]) {
        self.0[slot.index()] = values;
    }
    pub fn get(&self, slot: SlotId) -> [i32; 3] {
        self.0[slot.index()]
    }
}
