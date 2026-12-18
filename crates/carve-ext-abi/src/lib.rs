#![no_std]
//! Internal-unstable until the public WASM boundary.
//! Version 4 of the extension boundary. No engine handles, borrowed strings,
//! platform-dependent layout, or authority to mutate simulation or storage.
//! All integers and IEEE-754 fields use little-endian lanes. Reserved bytes
//! must be zero, so a value has just one valid wire representation.
use arrayvec::ArrayString;

pub const VERSION: u8 = 4;
pub mod world;
pub use world::{AvatarStyle, SessionId, WorldMode};
pub const EVENT_BYTES: usize = 40;
pub const EFFECT_BYTES: usize = 112;
pub const NOTICE: u8 = 1;
pub const WIDGET: u8 = 2;
pub const GROUND: u16 = 1;
pub const JUMP: u16 = 2;
pub const TELEPORT: u16 = 4;
pub const WALK: u16 = 8;
pub const PRESSED: u16 = 16;
pub const AIR: u16 = 32;
pub const TURN_KEY: u16 = 64;
/// A direction change accepted by the host's style-specific run statistics.
pub const STRAFE: u16 = 128;
pub const MAX_SLOTS: usize = 8;
pub type Caption = ArrayString<20>;
pub type Message = ArrayString<96>;

/// A validated index into the shared wire banks. New observers need only
/// a free slot, never a new discriminant or an engine type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct SlotId(u8);
impl SlotId {
    pub const fn new(id: u8) -> Option<Self> {
        if (id as usize) < MAX_SLOTS {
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
pub struct WidgetDef {
    pub hints: Hints,
    pub slot: SlotId,
    pub order: u8,
    pub caption: Caption,
    pub accent: u8,
}
/// These scalar lanes are the only routinely replicated extension data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Values(pub [[i32; 3]; MAX_SLOTS]);
impl Values {
    pub fn set(&mut self, slot: SlotId, values: [i32; 3]) {
        self.0[slot.index()] = values;
    }
    pub fn get(&self, slot: SlotId) -> [i32; 3] {
        self.0[slot.index()]
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Definitions(pub [Option<WidgetDef>; MAX_SLOTS]);

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ExtTelemetry {
    pub tick: u32,
    pub dt_ns: u32,
    pub flags: u16,
    pub yaw_delta: f32,
    pub side: f32,
    pub forward: f32,
    pub speed: f32,
    pub after: f32,
    /// Full-input projection limit and available change in u/s on this
    /// movement tick. Zero cap means no dry air movement was performed.
    pub air_cap: f32,
    pub air_step: f32,
}
impl ExtTelemetry {
    pub fn has(self, flag: u16) -> bool {
        self.flags & flag != 0
    }
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ExtEvent {
    Init { mode: ModeHint },
    Reset,
    Telemetry(ExtTelemetry),
    Command { arg: u8 },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtEffect {
    Notice(Message),
    UpsertWidgetDef(WidgetDef),
    RemoveWidget(SlotId),
    UpdateWidgetVal(SlotId, [i32; 3]),
}

/// A per-runner, presentation-only observer. No references to mutable game
/// state or host services cross this boundary.
pub trait Observer: Send {
    fn capabilities(&self) -> u8;
    fn dispatch(&mut self, event: ExtEvent, emit: &mut dyn FnMut(ExtEffect));
}
fn word(buf: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(at..at + 4)?.try_into().ok()?))
}
impl ExtEvent {
    pub fn encode(self) -> [u8; EVENT_BYTES] {
        let mut b = [0; EVENT_BYTES];
        b[0] = VERSION;
        match self {
            Self::Init { mode } => {
                b[1] = 1;
                b[2] = mode as u8;
            }
            Self::Reset => b[1] = 2,
            Self::Command { arg } => {
                b[1] = 3;
                b[2] = arg;
            }
            Self::Telemetry(t) => {
                b[1] = 4;
                b[2..4].copy_from_slice(&t.flags.to_le_bytes());
                let lanes = [
                    t.tick,
                    t.dt_ns,
                    t.yaw_delta.to_bits(),
                    t.side.to_bits(),
                    t.forward.to_bits(),
                    t.speed.to_bits(),
                    t.after.to_bits(),
                    t.air_cap.to_bits(),
                    t.air_step.to_bits(),
                ];
                for (out, v) in b[4..].as_chunks_mut::<4>().0.iter_mut().zip(lanes) {
                    *out = v.to_le_bytes();
                }
            }
        }
        b
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let b: &[u8; EVENT_BYTES] = bytes.try_into().ok()?;
        let event = match b[1] {
            1 => Self::Init {
                mode: ModeHint::read(b[2])?,
            },
            2 => Self::Reset,
            3 => Self::Command { arg: b[2] },
            4 => {
                let scalar = |i| {
                    let v = f32::from_bits(word(b, i)?);
                    (v.abs() <= 1e8).then_some(v)
                };
                let t = ExtTelemetry {
                    tick: word(b, 4)?,
                    dt_ns: word(b, 8)?,
                    flags: u16::from_le_bytes([b[2], b[3]]),
                    yaw_delta: scalar(12)?,
                    side: scalar(16)?,
                    forward: scalar(20)?,
                    speed: scalar(24)?,
                    after: scalar(28)?,
                    air_cap: scalar(32)?,
                    air_step: scalar(36)?,
                };
                (t.flags < 256
                    && t.speed >= 0.
                    && t.after >= 0.
                    && (0.0..=30.).contains(&t.air_cap)
                    && (0.0..=t.air_cap).contains(&t.air_step)
                    && t.yaw_delta.abs() <= 180.
                    && (1..=1_000_000_000).contains(&t.dt_ns))
                .then_some(())?;
                Self::Telemetry(t)
            }
            _ => return None,
        };
        (event.encode() == *b).then_some(event)
    }
}
impl ExtEffect {
    pub fn capability(self) -> u8 {
        match self {
            Self::Notice(..) => NOTICE,
            _ => WIDGET,
        }
    }
    pub fn encode(self) -> [u8; EFFECT_BYTES] {
        let mut b = [0; EFFECT_BYTES];
        b[0] = VERSION;
        let mut label = None;
        match self {
            Self::Notice(text) => {
                b[1] = 1;
                label = Some(text);
            }
            Self::UpsertWidgetDef(d) => {
                b[1] = 2;
                b[2] = d.slot.get();
                b[3] = d.order;
                b[4] = d.accent;
                b[26..26 + Hints::WIDTH].copy_from_slice(&d.hints.encode());
                label = Message::from(d.caption.as_str()).ok();
            }
            Self::RemoveWidget(w) => {
                b[1] = 3;
                b[2] = w.get();
            }
            Self::UpdateWidgetVal(w, values) => {
                b[1] = 4;
                b[2] = w.get();
                for (out, v) in b[4..].as_chunks_mut::<4>().0.iter_mut().zip(values) {
                    *out = v.to_le_bytes();
                }
            }
        }
        if let Some(text) = label {
            b[5] = text.len() as u8;
            b[6..6 + text.len()].copy_from_slice(text.as_bytes());
        }
        b
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let b: &[u8; EFFECT_BYTES] = bytes.try_into().ok()?;
        let label = || {
            let s = core::str::from_utf8(b.get(6..6 + b[5] as usize)?).ok()?;
            (!s.trim().is_empty() && !s.chars().any(char::is_control)).then_some(())?;
            Some(s)
        };
        let effect = match b[1] {
            1 => Self::Notice(Message::from(label()?).ok()?),
            2 if b[4] <= 3 => Self::UpsertWidgetDef(WidgetDef {
                slot: SlotId::new(b[2])?,
                order: b[3],
                accent: b[4],
                caption: Caption::from(label()?).ok()?,
                hints: Hints::decode(&b[26..26 + Hints::WIDTH])?,
            }),
            3 => Self::RemoveWidget(SlotId::new(b[2])?),
            4 => Self::UpdateWidgetVal(
                SlotId::new(b[2])?,
                [word(b, 4)? as i32, word(b, 8)? as i32, word(b, 12)? as i32],
            ),
            _ => return None,
        };
        (effect.encode() == *b).then_some(effect)
    }
}
impl Definitions {
    pub fn encode(self) -> [u8; EFFECT_BYTES * MAX_SLOTS] {
        let mut result = [0; EFFECT_BYTES * MAX_SLOTS];
        for (def, dst) in self
            .0
            .into_iter()
            .zip(result.as_chunks_mut::<EFFECT_BYTES>().0)
        {
            if let Some(def) = def {
                *dst = ExtEffect::UpsertWidgetDef(def).encode();
            }
        }
        result
    }
    pub fn decode(data: &[u8]) -> Option<Self> {
        (data.len() == EFFECT_BYTES * MAX_SLOTS).then_some(())?;
        let mut result = Self::default();
        for (i, p) in data.as_chunks::<EFFECT_BYTES>().0.iter().enumerate() {
            if *p == [0; EFFECT_BYTES] {
                continue;
            }
            let ExtEffect::UpsertWidgetDef(d) = ExtEffect::decode(p)? else {
                return None;
            };
            (d.slot.index() == i).then_some(())?;
            result.0[i] = Some(d);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v4_slots_and_semantic_hints() {
        assert_eq!(
            (VERSION, EVENT_BYTES, EFFECT_BYTES, MAX_SLOTS),
            (4, 40, 112, 8)
        );
        assert_eq!(core::mem::size_of::<SlotId>(), 1);
        assert_eq!(core::mem::size_of::<Values>(), 96);
        assert!(SlotId::new(8).is_none());
        let mut defs = Definitions::default();
        for (i, cell) in defs.0.iter_mut().enumerate() {
            let slot = SlotId::new(i as u8).unwrap();
            let d = WidgetDef {
                slot,
                order: 1,
                accent: 0,
                hints: Hints {
                    anchor: Some(Anchor::Log),
                    mode: ModeHint::Bhop,
                    bands: [[25, 50, 75], [10, 20, 30], [0; 3]],
                },
                caption: Caption::from("Δ speed").unwrap(),
            };
            *cell = Some(d);
            for fx in [
                ExtEffect::UpsertWidgetDef(d),
                ExtEffect::RemoveWidget(slot),
                ExtEffect::UpdateWidgetVal(slot, [i32::MIN, 0, i32::MAX]),
                ExtEffect::Notice(Message::from("✓").unwrap()),
            ] {
                let mut b = fx.encode();
                assert_eq!(ExtEffect::decode(&b), Some(fx));
                b[0] = 3;
                assert_eq!(ExtEffect::decode(&b), None);
                b[0] = 4;
                b[2] = 8;
                assert_eq!(ExtEffect::decode(&b), None);
            }
            let mut b = ExtEffect::UpsertWidgetDef(d).encode();
            for index in [26, 27, 29] {
                b[index] = 255;
                assert!(ExtEffect::decode(&b).is_none());
                b = ExtEffect::UpsertWidgetDef(d).encode();
            }
        }
        let mut b = defs.encode();
        assert_eq!(Definitions::decode(&b), Some(defs));
        b[2] = 1;
        assert_eq!(Definitions::decode(&b), None);
        for tag in [0, 5, 6, 255] {
            let mut b = [0; EFFECT_BYTES];
            b[0] = VERSION;
            b[1] = tag;
            assert_eq!(ExtEffect::decode(&b), None);
        }
    }
}
