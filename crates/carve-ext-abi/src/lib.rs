#![no_std]
//! Internal-unstable until the public WASM boundary.
//! Version 3 of the extension boundary. No engine handles, borrowed strings,
//! platform-dependent layout, or authority to mutate simulation or storage.
//! All integers and IEEE-754 fields use little-endian lanes. Reserved bytes
//! must be zero, so a value has just one valid wire representation.
use arrayvec::ArrayString;

pub const VERSION: u8 = 3;
pub mod world;
pub use world::{AvatarStyle, SessionId};
pub const EVENT_BYTES: usize = 40;
pub const EFFECT_BYTES: usize = 112;
pub const NOTICE: u8 = 1;
pub const WIDGET: u8 = 2;
pub const TELEMETRY_FLAG: u8 = 4;
pub const GROUND: u16 = 1;
pub const JUMP: u16 = 2;
pub const TELEPORT: u16 = 4;
pub const WALK: u16 = 8;
pub const PRESSED: u16 = 16;
pub const AIR: u16 = 32;
pub const TURN_KEY: u16 = 64;
/// A direction change accepted by the host's style-specific run statistics.
pub const STRAFE: u16 = 128;
pub const MAX_WIDGETS: usize = 2;
pub type Caption = ArrayString<20>;
pub type Message = ArrayString<96>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Widget {
    Ssj,
    Trainer,
}
impl Widget {
    pub const ALL: [Self; MAX_WIDGETS] = [Self::Ssj, Self::Trainer];
    fn get(id: u8) -> Option<Self> {
        Self::ALL.get(id as usize).copied()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Slot {
    Centre = 1,
    Rail,
    Log,
    Card,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ModeHint {
    #[default]
    Any,
    Surf,
    Bhop,
}

/// Three ascending percentage thresholds, in gain, sync and efficiency
/// order. A zero triple leaves that metric to the client.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Hints {
    pub slot: Option<Slot>,
    pub mode: ModeHint,
    pub bands: [[u8; 3]; 3],
}
impl Hints {
    pub const WIDTH: usize = 11;
    pub const SSJ: Self = Self {
        slot: Some(Slot::Log),
        mode: ModeHint::Bhop,
        bands: [[55, 70, 82], [70, 85, 94], [55, 70, 83]],
    };
    pub fn encode(self) -> [u8; Self::WIDTH] {
        let mut b = [0; Self::WIDTH];
        b[0] = self.slot.map_or(0, |s| s as u8);
        b[1] = self.mode as u8;
        b[2..].copy_from_slice(self.bands.as_flattened());
        b
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let b: &[u8; Self::WIDTH] = bytes.try_into().ok()?;
        let slot = *[
            None,
            Some(Slot::Centre),
            Some(Slot::Rail),
            Some(Slot::Log),
            Some(Slot::Card),
        ]
        .get(b[0] as usize)?;
        let mode = *[ModeHint::Any, ModeHint::Surf, ModeHint::Bhop].get(b[1] as usize)?;
        let mut bands = [[0; 3]; 3];
        bands.as_flattened_mut().copy_from_slice(&b[2..]);
        bands
            .iter()
            .all(|&[a, b, c]| c == 0 && b == 0 && a == 0 || a < b && b < c && c <= 100)
            .then_some(Self { slot, mode, bands })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetDef {
    pub hints: Hints,
    pub kind: Widget,
    pub order: u8,
    pub caption: Caption,
    pub accent: u8,
}
/// These scalar lanes are the only routinely replicated extension data.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Values(pub [[i32; 3]; MAX_WIDGETS], pub JumpStats);

/// Completed flight, in hundredths of one percent. Speed may decrease
/// or exceed ideal air acceleration on contact with a moving surface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JumpStats {
    pub gain: i32,
    pub sync: u16,
    pub efficiency: u16,
    pub strafes: u8,
    pub air_ticks: u16,
    pub flags: u8,
}

impl JumpStats {
    pub const FLIGHT: u8 = 1;
    // Keep nearest-hundredth readouts, but preserve strict comparisons
    // against a boundary when a measurement rounded up to that boundary.
    pub const GAIN_ROUNDED_UP: u8 = 1 << 1;
    pub const SYNC_ROUNDED_UP: u8 = 1 << 2;
    pub const EFF_ROUNDED_UP: u8 = 1 << 3;
    pub const DELTA_ROUNDED_UP: u8 = 1 << 4;
    pub const TINY_POSITIVE_DELTA: u8 = 1 << 5;

    pub fn words(self) -> [u32; 3] {
        [
            self.gain as u32,
            u32::from(self.sync) | u32::from(self.efficiency) << 16,
            u32::from(self.strafes) | u32::from(self.air_ticks) << 8 | u32::from(self.flags) << 24,
        ]
    }
    pub fn from_words([gain, rates, flight]: [u32; 3]) -> Option<Self> {
        let v = Self {
            gain: gain as i32,
            sync: rates as u16,
            efficiency: (rates >> 16) as u16,
            strafes: flight as u8,
            air_ticks: (flight >> 8) as u16,
            flags: (flight >> 24) as u8,
        };
        (v.sync <= 10000 && v.efficiency <= 10000).then_some(v)
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Definitions(pub [Option<WidgetDef>; MAX_WIDGETS]);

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
    Init { bhop: bool },
    Reset,
    Telemetry(ExtTelemetry),
    Command(Widget, u8),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtEffect {
    Notice(Widget, Message),
    UpsertWidgetDef(WidgetDef),
    RemoveWidget(Widget),
    UpdateWidgetVal(Widget, [i32; 3]),
    UpdateJumpStats(JumpStats),
    FlagTelemetry { code: u8, tick: u32, value: i32 },
}
pub trait Extension {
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
            Self::Init { bhop } => {
                b[1] = 1;
                b[2] = bhop.into();
            }
            Self::Reset => b[1] = 2,
            Self::Command(w, arg) => {
                b[1] = 3;
                b[2] = w as u8;
                b[3] = arg;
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
            1 => Self::Init { bhop: b[2] != 0 },
            2 => Self::Reset,
            3 => Self::Command(Widget::get(b[2])?, b[3]),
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
            Self::FlagTelemetry { .. } => TELEMETRY_FLAG,
            _ => WIDGET,
        }
    }
    pub fn encode(self) -> [u8; EFFECT_BYTES] {
        let mut b = [0; EFFECT_BYTES];
        b[0] = VERSION;
        let mut label = None;
        match self {
            Self::Notice(w, text) => {
                b[1] = 1;
                b[2] = w as u8;
                label = Some(text);
            }
            Self::UpsertWidgetDef(d) => {
                b[1] = 2;
                b[2] = d.kind as u8;
                b[3] = d.order;
                b[4] = d.accent;
                b[26..26 + Hints::WIDTH].copy_from_slice(&d.hints.encode());
                label = Message::from(d.caption.as_str()).ok();
            }
            Self::RemoveWidget(w) => {
                b[1] = 3;
                b[2] = w as u8;
            }
            Self::UpdateWidgetVal(w, values) => {
                b[1] = 4;
                b[2] = w as u8;
                for (out, v) in b[4..].as_chunks_mut::<4>().0.iter_mut().zip(values) {
                    *out = v.to_le_bytes();
                }
            }
            Self::UpdateJumpStats(stats) => {
                b[1] = 6;
                let [gain, rates, flight] = stats.words();
                b[4..8].copy_from_slice(&gain.to_le_bytes());
                b[8..12].copy_from_slice(&rates.to_le_bytes());
                b[12..16].copy_from_slice(&flight.to_le_bytes());
            }
            Self::FlagTelemetry { code, tick, value } => {
                b[1] = 5;
                b[2] = code;
                b[4..8].copy_from_slice(&tick.to_le_bytes());
                b[8..12].copy_from_slice(&value.to_le_bytes());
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
            (!s.is_empty() && !s.chars().any(char::is_control)).then_some(())?;
            Some(s)
        };
        let effect = match b[1] {
            1 => Self::Notice(Widget::get(b[2])?, Message::from(label()?).ok()?),
            2 if b[4] <= 3 => Self::UpsertWidgetDef(WidgetDef {
                kind: Widget::get(b[2])?,
                order: b[3],
                accent: b[4],
                caption: Caption::from(label()?).ok()?,
                hints: Hints::decode(&b[26..26 + Hints::WIDTH])?,
            }),
            3 => Self::RemoveWidget(Widget::get(b[2])?),
            4 => Self::UpdateWidgetVal(
                Widget::get(b[2])?,
                [word(b, 4)? as i32, word(b, 8)? as i32, word(b, 12)? as i32],
            ),
            6 => Self::UpdateJumpStats(JumpStats::from_words([
                word(b, 4)?,
                word(b, 8)?,
                word(b, 12)?,
            ])?),
            5 => Self::FlagTelemetry {
                code: b[2],
                tick: word(b, 4)?,
                value: word(b, 8)? as i32,
            },
            _ => return None,
        };
        (effect.encode() == *b).then_some(effect)
    }
}
impl Definitions {
    pub fn encode(self) -> [u8; EFFECT_BYTES * MAX_WIDGETS] {
        let mut result = [0; EFFECT_BYTES * MAX_WIDGETS];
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
        (data.len() == EFFECT_BYTES * MAX_WIDGETS).then_some(())?;
        let mut result = Self::default();
        for (i, p) in data.as_chunks::<EFFECT_BYTES>().0.iter().enumerate() {
            if *p == [0; EFFECT_BYTES] {
                continue;
            }
            let ExtEffect::UpsertWidgetDef(d) = ExtEffect::decode(p)? else {
                return None;
            };
            (d.kind as usize == i).then_some(())?;
            result.0[i] = Some(d);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v3_jump_word_and_semantic_hints() {
        assert_eq!((VERSION, EVENT_BYTES, EFFECT_BYTES), (3, 40, 112));
        assert_eq!(
            [
                JumpStats::FLIGHT,
                JumpStats::GAIN_ROUNDED_UP,
                JumpStats::SYNC_ROUNDED_UP,
                JumpStats::EFF_ROUNDED_UP,
                JumpStats::DELTA_ROUNDED_UP,
                JumpStats::TINY_POSITIVE_DELTA
            ],
            [1, 2, 4, 8, 16, 32]
        );
        let s = JumpStats {
            gain: -505,
            sync: 9499,
            efficiency: 8021,
            strafes: 5,
            air_ticks: 513,
            flags: 1,
        };
        assert_eq!(s.words()[2], 0x0102_0105);
        let fx = ExtEffect::UpdateJumpStats(s);
        assert_eq!(ExtEffect::decode(&fx.encode()), Some(fx));
        let mut old = fx.encode();
        old[0] = 2;
        assert!(ExtEffect::decode(&old).is_none());
        let d = ExtEffect::UpsertWidgetDef(WidgetDef {
            kind: Widget::Ssj,
            order: 1,
            accent: 0,
            hints: Hints::SSJ,
            caption: Caption::from("jump").unwrap(),
        });
        let mut b = d.encode();
        assert_eq!(ExtEffect::decode(&b), Some(d));
        b[29] = 0;
        assert!(ExtEffect::decode(&b).is_none());
    }
}
