//! CRV18 presentation slots. The two built-in displays are adapters. A
//! third extension needs a definition and three values, not a wire change.
use super::{ArrayString, ArrayVec, codec};
use std::sync::Arc;
pub const SLOTS: usize = 8;
const PRIMARY: usize = SLOTS * 3;
pub(super) const WORDS: usize = PRIMARY + 3;
const _: () = assert!(carve_ext_abi::MAX_WIDGETS <= SLOTS && WORDS <= 32);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HudSlot(u8);
impl HudSlot {
    pub const SSJ: Self = Self(0);
    pub const TRAINER: Self = Self(1);
    pub fn new(id: u8) -> Option<Self> {
        (usize::from(id) < SLOTS).then_some(Self(id))
    }
    pub fn index(self) -> usize {
        self.0.into()
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Values(pub [[i32; 3]; SLOTS], pub carve_ext_abi::JumpStats);
impl Values {
    pub fn set(&mut self, slot: HudSlot, values: [i32; 3]) {
        self.0[slot.index()] = values
    }
    pub fn get(&self, slot: HudSlot) -> [i32; 3] {
        self.0[slot.index()]
    }
    pub(super) fn lanes(&self) -> [u32; WORDS] {
        let quality = self.1.words();
        std::array::from_fn(|i| {
            if i < PRIMARY {
                self.0[i / 3][i % 3] as u32
            } else {
                quality[i - PRIMARY]
            }
        })
    }
    pub(super) fn from_lanes(fields: [u32; WORDS]) -> Option<Self> {
        let stats = carve_ext_abi::JumpStats::from_words([
            fields[PRIMARY],
            fields[PRIMARY + 1],
            fields[PRIMARY + 2],
        ])?;
        Some(Self(
            std::array::from_fn(|i| std::array::from_fn(|j| fields[i * 3 + j] as i32)),
            stats,
        ))
    }
}
impl From<carve_ext_abi::Values> for Values {
    fn from(v: carve_ext_abi::Values) -> Self {
        let mut out = Self::default();
        out.0[..v.0.len()].copy_from_slice(&v.0);
        out.1 = v.1;
        out
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Definition {
    pub hints: carve_ext_abi::Hints,
    pub slot: HudSlot,
    pub order: u8,
    pub accent: u8,
    pub caption: ArrayString<20>,
}
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Definitions(pub ArrayVec<Option<Definition>, SLOTS>);
impl From<&carve_ext_abi::Definitions> for Definitions {
    fn from(d: &carve_ext_abi::Definitions) -> Self {
        Self(
            d.0.iter()
                .map(|def| {
                    def.map(|v| Definition {
                        hints: v.hints,
                        slot: HudSlot(v.kind as u8),
                        order: v.order,
                        accent: v.accent,
                        caption: v.caption,
                    })
                })
                .collect(),
        )
    }
}
impl Definitions {
    pub fn set(&mut self, v: Definition) {
        while self.0.len() <= v.slot.index() {
            self.0.push(None)
        }
        self.0[v.slot.index()] = Some(v)
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        let mut b = codec::Buffer::<{ 1 + SLOTS * (24 + carve_ext_abi::Hints::WIDTH) }>::default();
        b.u8(self.0.len() as u8)?;
        for (i, d) in self.0.iter().enumerate() {
            if let Some(v) = d {
                if v.slot.index() != i {
                    return None;
                }
                b.u8(i as u8)?;
                b.u8(v.order)?;
                b.u8(v.accent)?;
                b.string(&v.caption)?;
                b.bytes(&v.hints.encode())?;
            } else {
                b.u8(255)?;
            }
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = codec::Reader(bytes);
        let mut out = Self::default();
        let n = usize::from(r.u8()?);
        if n > SLOTS {
            return None;
        }
        for i in 0..n {
            let tag = r.u8()?;
            if tag == 255 {
                out.0.push(None);
                continue;
            }
            let slot = HudSlot::new(tag)?;
            if slot.index() != i {
                return None;
            }
            let v = Definition {
                slot,
                order: r.u8()?,
                accent: r.u8()?,
                caption: r.string()?,
                hints: carve_ext_abi::Hints::decode(r.take(carve_ext_abi::Hints::WIDTH)?)?,
            };
            if v.caption.trim().is_empty() {
                return None;
            }
            out.0.push(Some(v));
        }
        r.0.is_empty().then_some(out)
    }
}

use carve_sim::game::{Comparison, Phase};
/// The latest server-confirmed timer edge. Its command tick is stable
/// across retransmissions and independent of client wall-clock time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TimerTone {
    Start = 1,
    Split = 2,
    Finish = 3,
    PersonalBest = 4,
    WorldRecord = 5,
    SplitFaster = 6,
    SplitSlower = 7,
}
impl TimerTone {
    pub fn decode(tag: u8) -> Option<Self> {
        Some(match tag {
            1 => Self::Start,
            2 => Self::Split,
            3 => Self::Finish,
            4 => Self::PersonalBest,
            5 => Self::WorldRecord,
            6 => Self::SplitFaster,
            7 => Self::SplitSlower,
            _ => return None,
        })
    }

    pub const ALL: [Self; 7] = [
        Self::Start,
        Self::Split,
        Self::Finish,
        Self::PersonalBest,
        Self::WorldRecord,
        Self::SplitFaster,
        Self::SplitSlower,
    ];
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReplayTimeline {
    pub tick: u32,
    pub last: u32,
    /// Quarter ticks of playback per simulation tick. Zero holds the camera.
    pub quarters: u8,
    pub cin: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Watching {
    pub world: bool,
    pub weapon: carve_sim::Weapon,
    pub speed: u32,
    pub buttons: u32,
    /// Recorded first-person eye offset, in 64ths of a unit. Legacy
    /// recordings use zero to request a view trace on the client.
    pub eye: u16,
}

/// Display-only practice cursor. No fields participate in simulation or proofs.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Rewind {
    pub back_deci_s: u16,
    pub available_deci_s: u16,
    pub stage: u16,
    pub flags: u16,
}
impl Rewind {
    pub const REWINDING: u16 = 1;
    pub const FROZEN: u16 = 2;
    pub const EXACT: u16 = 4;
    pub const APPROX: u16 = 8;
    pub const SLOT: u16 = 16;
    pub const CROSSED_TP: u16 = 32;
    pub const BEFORE_RESTART: u16 = 64;
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Readout {
    pub phase: Phase,
    pub track: u16,
    pub stage: u16,
    pub stages: u16,
    /// Number of completed intermediate gates on a linear course, independent
    /// of the mapper's IDs, branch count and remote overlay subscription.
    pub checkpoint: u16,
    pub checkpoints: u16,
    pub single_stage: bool,
    pub elapsed_ns: u64,
    pub split_ns: u64,
    pub jumps: u32,
    pub strafes: u32,
    pub sync: u16,
    pub saved: u16,
    pub selection: u16,
    pub wr_ns: Option<u64>,
    pub pr_ns: Option<u64>,
    pub comparison: Option<Comparison>,
    pub watching: Option<Watching>,
    pub hidden: bool,
    pub target_delta_ms: Option<i32>,
    /// Signed whole units per second, independent of the legacy split scale.
    pub target_speed_delta: Option<i32>,
    pub rewind: Rewind,
}
