//! Additive Watch presentation. Metadata owns the timeline and focus.
//! Replacing an unacknowledged movement window never replaces metadata.
use crate::{
    Name, SessionId, View,
    codec::{Buffer, Reader},
    reliable::Extension,
};
use arrayvec::ArrayVec;
use carve_sim::game::Phase;
use std::{fmt, sync::Arc};

const VERSION: u8 = 1;
pub const STAGES: usize = 512;
pub const WINDOW: usize = 32;
const META: usize = Extension::WatchMeta.cap();
const SAMPLES: usize = Extension::WatchSamples.cap();

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct WatchAsk {
    pub ssj_enabled: bool,
}
impl WatchAsk {
    pub fn encode(self) -> Arc<[u8]> {
        [VERSION, u8::from(self.ssj_enabled)].into()
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [VERSION, n @ 0..=1] => Some(Self {
                ssj_enabled: *n == 1,
            }),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Selector {
    #[default]
    Wr,
    Pr,
    Rank(u32),
    Group(u8),
    Next,
    Archive,
    Saved(u8),
    Live(SessionId),
}

impl fmt::Display for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wr => f.write_str("WR"),
            Self::Pr => f.write_str("PR"),
            Self::Rank(n) => write!(f, "#{n}"),
            Self::Group(n) => write!(f, "G{n}"),
            Self::Next => f.write_str("Next"),
            Self::Archive => f.write_str("Archive"),
            Self::Saved(n) => write!(f, "s{n}"),
            Self::Live(id) => write!(f, "#{id}"),
        }
    }
}
impl Selector {
    fn encode(self, b: &mut Buffer<META>) -> Option<()> {
        match self {
            Self::Wr => b.u8(1),
            Self::Pr => b.u8(2),
            Self::Rank(n @ 1..=1_000_000) => {
                b.u8(3)?;
                b.u32(n)
            }
            Self::Group(g @ 1..=6) => {
                b.u8(4)?;
                b.u8(g)
            }
            Self::Next => b.u8(5),
            Self::Archive => b.u8(6),
            Self::Saved(s @ 1..=3) => {
                b.u8(7)?;
                b.u8(s)
            }
            Self::Live(SessionId(id)) if id > 0 => {
                b.u8(8)?;
                b.u32(id)
            }
            _ => None,
        }
    }
    fn decode(r: &mut Reader<'_>) -> Option<Self> {
        Some(match r.u8()? {
            1 => Self::Wr,
            2 => Self::Pr,
            3 => {
                let n = r.u32()?;
                (1..=1_000_000).contains(&n).then_some(Self::Rank(n))?
            }
            4 => {
                let g = r.u8()?;
                (1..=6).contains(&g).then_some(Self::Group(g))?
            }
            5 => Self::Next,
            6 => Self::Archive,
            7 => {
                let s = r.u8()?;
                (1..=3).contains(&s).then_some(Self::Saved(s))?
            }
            8 => {
                let id = r.u32()?;
                (id != 0).then_some(Self::Live(SessionId(id)))?
            }
            _ => return None,
        })
    }
}

/// One publication at a source change, then only when a live fact changes.
/// Tick zero is implicit. Each additional stage boundary comes from a split.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WatchMeta {
    pub generation: u32,
    pub world_epoch: u32,
    pub view_epoch: u32,
    /// Stable through pause, step and seek. Replacing even the same record
    /// starts a new focus so a pointer drag cannot address its successor.
    pub focus_epoch: u64,
    pub selector: Selector,
    pub holder_name: Name,
    pub total_ns: u64,
    pub last: u32,
    pub stage_ticks: ArrayVec<u32, STAGES>,
    pub eligible_live_count: u16,
    pub ping_ms: Option<u16>,
    pub pr_ns: Option<u64>,
}

impl WatchMeta {
    pub fn matches(&self, v: &View) -> bool {
        v.hud.watching.is_some()
            && self.world_epoch == v.world_epoch
            && self.view_epoch == v.view_epoch
            && match self.selector {
                Selector::Live(id) => v.focus == Some(id) && v.playback.is_none(),
                _ => v.focus.is_none() && v.playback.is_some_and(|p| p.last == self.last),
            }
    }
    fn valid(&self) -> bool {
        self.generation != 0
            && !self.holder_name.trim().is_empty()
            && !self.holder_name.chars().any(char::is_control)
            && self.stage_ticks.is_sorted()
            && self.stage_ticks.last().is_none_or(|&t| t <= self.last)
            && match self.selector {
                Selector::Live(_) => {
                    self.total_ns == 0
                        && self.last == 0
                        && self.stage_ticks.is_empty()
                        && usize::from(self.eligible_live_count) <= crate::MAX_RUNNERS
                        && self.pr_ns != Some(0)
                }
                _ => {
                    self.eligible_live_count == 0
                        && self.ping_ms.is_none()
                        && self.pr_ns.is_none()
                        && self.total_ns > 0
                }
            }
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        self.valid().then_some(())?;
        let mut b = Buffer::<META>::default();
        b.u8(VERSION)?;
        b.u32(self.generation)?;
        b.u32(self.world_epoch)?;
        b.u32(self.view_epoch)?;
        b.u64(self.focus_epoch)?;
        self.selector.encode(&mut b)?;
        b.string(&self.holder_name)?;
        b.u64(self.total_ns)?;
        b.u32(self.last)?;
        b.u16(self.stage_ticks.len() as u16)?;
        for &t in &self.stage_ticks {
            b.u32(t)?;
        }
        b.u16(self.eligible_live_count)?;
        b.u8(u8::from(self.ping_ms.is_some()))?;
        if let Some(ms) = self.ping_ms {
            b.u16(ms)?;
        }
        b.u64(self.pr_ns.unwrap_or(0))?;
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        (bytes.len() <= META && r.u8()? == VERSION).then_some(())?;
        let mut m = Self {
            generation: r.u32()?,
            world_epoch: r.u32()?,
            view_epoch: r.u32()?,
            focus_epoch: r.u64()?,
            selector: Selector::decode(&mut r)?,
            holder_name: r.string()?,
            total_ns: r.u64()?,
            last: r.u32()?,
            ..Default::default()
        };
        let n = usize::from(r.u16()?);
        (n <= STAGES).then_some(())?;
        for _ in 0..n {
            m.stage_ticks.push(r.u32()?);
        }
        m.eligible_live_count = r.u16()?;
        if r.flag()? {
            m.ping_ms = Some(r.u16()?);
        }
        let pr = r.u64()?;
        m.pr_ns = (pr != 0).then_some(pr);
        (r.0.is_empty() && m.valid()).then_some(m)
    }
}

/// Unrounded source measurements. No display colors, percentages or input
/// commands are transmitted. On a jump z is the takeoff plane.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Sample {
    pub before: f32,
    pub after: f32,
    pub air_cap: f32,
    pub z: f32,
    pub jumped: bool,
    pub grounded: bool,
    pub air: bool,
    pub strafe: bool,
    pub strafing: bool,
    pub cut: bool,
    pub phase: Phase,
}

impl Sample {
    fn valid(self) -> bool {
        [self.before, self.after, self.air_cap]
            .into_iter()
            .all(|v| (0.0..=1.0e8).contains(&v))
            && self.z.is_finite()
            && !(self.grounded && self.air)
    }
    fn write(self, b: &mut Buffer<SAMPLES>) -> Option<()> {
        self.valid().then_some(())?;
        b.u8(self.phase.wire_id())?;
        let flags = [
            self.jumped,
            self.grounded,
            self.air,
            self.strafe,
            self.strafing,
            self.cut,
        ]
        .into_iter()
        .enumerate()
        .fold(0, |mask, (i, on)| mask | (u8::from(on) << i));
        b.u8(flags)?;
        for value in [self.before, self.after, self.air_cap, self.z] {
            b.u32(value.to_bits())?;
        }
        Some(())
    }
    fn read(r: &mut Reader<'_>) -> Option<Self> {
        let phase = Phase::from_wire_id(r.u8()?)?;
        let flags = r.u8()?;
        (flags & !63 == 0).then_some(())?;
        let v = Self {
            phase,
            jumped: flags & 1 != 0,
            grounded: flags & 2 != 0,
            air: flags & 4 != 0,
            strafe: flags & 8 != 0,
            strafing: flags & 16 != 0,
            cut: flags & 32 != 0,
            before: f32::from_bits(r.u32()?),
            after: f32::from_bits(r.u32()?),
            air_cap: f32::from_bits(r.u32()?),
            z: f32::from_bits(r.u32()?),
        };
        v.valid().then_some(v)
    }
}

/// Optional raw prefix of a launch already in flight at replay tick zero.
/// The receiver performs rounding, formatting and segment evaluation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Launch {
    pub speed: f32,
    pub z: f32,
    pub peak: f32,
    pub gain: f64,
    pub cap: f64,
    pub air: u32,
    pub gaining: u32,
    pub strafes: u32,
}
impl Launch {
    fn valid(self) -> bool {
        (0.0..=1.0e8).contains(&self.speed)
            && self.z.is_finite()
            && self.peak.is_finite()
            && self.peak >= self.z
            && (0.0..=1.0e16).contains(&self.gain)
            && (0.0..=1.0e16).contains(&self.cap)
            && self.air > 0
            && self.gaining <= self.air
            && self.strafes <= self.air
    }
    fn write(self, b: &mut Buffer<SAMPLES>) -> Option<()> {
        self.valid().then_some(())?;
        for v in [self.speed, self.z, self.peak] {
            b.u32(v.to_bits())?;
        }
        b.u64(self.gain.to_bits())?;
        b.u64(self.cap.to_bits())?;
        b.u32(self.air)?;
        b.u32(self.gaining)?;
        b.u32(self.strafes)
    }
    fn read(r: &mut Reader<'_>) -> Option<Self> {
        let v = Self {
            speed: f32::from_bits(r.u32()?),
            z: f32::from_bits(r.u32()?),
            peak: f32::from_bits(r.u32()?),
            gain: f64::from_bits(r.u64()?),
            cap: f64::from_bits(r.u64()?),
            air: r.u32()?,
            gaining: r.u32()?,
            strafes: r.u32()?,
        };
        v.valid().then_some(v)
    }
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct WatchSamples {
    pub generation: u32,
    pub world_epoch: u32,
    pub base_tick: u32,
    pub launch: Option<Launch>,
    pub samples: ArrayVec<Sample, WINDOW>,
}

impl WatchSamples {
    pub fn matches(&self, meta: &WatchMeta) -> bool {
        self.generation == meta.generation
            && self.world_epoch == meta.world_epoch
            && (self.launch.is_none() || !matches!(meta.selector, Selector::Live(_)))
            && (matches!(meta.selector, Selector::Live(_))
                || self
                    .base_tick
                    .checked_add(self.samples.len().saturating_sub(1) as u32)
                    .is_some_and(|end| end <= meta.last))
    }

    pub fn encode(&self) -> Option<Arc<[u8]>> {
        (self.generation != 0 && !self.samples.is_empty()).then_some(())?;
        let mut b = Buffer::<SAMPLES>::default();
        b.u8(VERSION)?;
        b.u32(self.generation)?;
        b.u32(self.world_epoch)?;
        b.u32(self.base_tick)?;
        b.u8(self.samples.len() as u8)?;
        b.u8(u8::from(self.launch.is_some()))?;
        if let Some(prefix) = self.launch {
            (self.base_tick == 0).then_some(())?;
            prefix.write(&mut b)?;
        }
        for &s in &self.samples {
            s.write(&mut b)?;
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        (bytes.len() <= SAMPLES && r.u8()? == VERSION).then_some(())?;
        let mut w = Self {
            generation: r.u32()?,
            world_epoch: r.u32()?,
            base_tick: r.u32()?,
            ..Default::default()
        };
        let n = usize::from(r.u8()?);
        (w.generation != 0 && (1..=WINDOW).contains(&n)).then_some(())?;
        if r.flag()? {
            (w.base_tick == 0).then_some(())?;
            w.launch = Some(Launch::read(&mut r)?);
        }
        for _ in 0..n {
            w.samples.push(Sample::read(&mut r)?);
        }
        r.0.is_empty().then_some(w)
    }
}
