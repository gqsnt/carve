//! CRV20 carries eight independent presentation slots. Only scalar
//! lanes appear in State. Definitions travel on a reliable channel.
use super::codec;
pub use super::presentation::{
    Anchor, Caption, Definition, Hints, ModeHint, SLOTS, SlotId, Values,
};
use std::sync::Arc;
pub(super) const WORDS: usize = SLOTS * 3;
const _: () = assert!(WORDS == 24);
pub(super) fn lanes(v: &Values) -> [u32; WORDS] {
    std::array::from_fn(|i| v.0[i / 3][i % 3] as u32)
}
pub(super) fn from_lanes(fields: [u32; WORDS]) -> Values {
    Values(std::array::from_fn(|i| {
        std::array::from_fn(|j| fields[i * 3 + j] as i32)
    }))
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Definitions(pub [Option<Definition>; SLOTS]);
impl Definitions {
    pub fn set(&mut self, v: Definition) {
        self.0[v.slot.index()] = Some(v);
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        let mut b = codec::Buffer::<{ 1 + SLOTS * (25 + Hints::WIDTH) }>::default();
        let n = self
            .0
            .iter()
            .rposition(Option::is_some)
            .map_or(0, |i| i + 1);
        b.u8(n as u8)?;
        for (i, d) in self.0[..n].iter().enumerate() {
            if let Some(v) = d {
                if v.slot.index() != i
                    || v.accent > 3
                    || v.caption.trim().is_empty()
                    || v.caption.chars().any(char::is_control)
                    || Hints::decode(&v.hints.encode()) != Some(v.hints)
                {
                    return None;
                }
                b.u8(i as u8)?;
                b.u8(v.order)?;
                b.u8(v.accent)?;
                b.string(&v.caption)?;
                b.u8(Hints::WIDTH as u8)?;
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
        for (i, dst) in out.0.iter_mut().take(n).enumerate() {
            let tag = r.u8()?;
            if tag == 255 {
                continue;
            }
            let slot = SlotId::new(tag)?;
            if slot.index() != i {
                return None;
            }
            let v = Definition {
                slot,
                order: r.u8()?,
                accent: r.u8()?,
                caption: r.string()?,
                hints: {
                    let len = usize::from(r.u8()?);
                    (len == Hints::WIDTH).then_some(())?;
                    Hints::decode(r.take(len)?)?
                },
            };
            if v.accent > 3 || v.caption.trim().is_empty() {
                return None;
            }
            *dst = Some(v);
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
#[repr(u8)]
pub enum MapTimerKind {
    #[default]
    None = 0,
    Active = 1,
    Overtime = 2,
    Vote = 3,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MapTimer {
    pub kind: MapTimerKind,
    pub seconds: u16,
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
    /// UI preference (!noclip_triggers), independent of the effective checkpoint flag.
    pub noclip_ignore_triggers: bool,
    pub map_timer: MapTimer,
    pub target_delta_ms: Option<i32>,
    /// Signed whole units per second, independent of the legacy split scale.
    pub target_speed_delta: Option<i32>,
    pub rewind: Rewind,
}

impl Readout {
    /// A linear course starts at timer stage one. Lists use zero for
    /// Main so they do not depend on the viewer's current camera.
    pub fn display_stage(&self, stage: u16) -> u16 {
        if stage == 1 && self.stages == 1 && !self.single_stage {
            0
        } else {
            stage
        }
    }
}
