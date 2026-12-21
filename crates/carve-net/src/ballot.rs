//! Reliable world election. Each generation replaces all prior options.
//! Timing is sampled on publication, never a reason for publication.
use crate::{
    codec::{Buffer, Reader},
    reliable::Extension,
};
use arrayvec::ArrayString;
use std::{sync::Arc, time::Duration};

pub const VERSION: u8 = 1;
const LIMIT: usize = Extension::Ballot.cap();

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VoteOption {
    pub label: ArrayString<48>,
    pub votes: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveVote {
    pub extend: bool,
    pub sample_tick: u32,
    pub remaining_ticks: u16,
    pub interval_ns: u32,
    pub my_vote: u8,
    pub count: u8,
    pub options: [VoteOption; 5],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ballot {
    pub world_epoch: u32,
    pub election_id: u32,
    /// None is the explicit Closed state. It has no timing or options.
    pub active: Option<ActiveVote>,
}

/// Local presentation. The server alone resolves and closes elections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapVote {
    pub election_id: u32,
    pub extend: bool,
    pub seconds_left: u8,
    pub my_vote: u8,
    pub count: u8,
    pub options: [VoteOption; 5],
}

impl ActiveVote {
    fn valid(&self) -> bool {
        let n = usize::from(self.count);
        matches!(self.interval_ns, 7_812_500 | 10_000_000 | 15_000_000)
            && (1..=30_000_000_000_u64.div_ceil(u64::from(self.interval_ns)))
                .contains(&u64::from(self.remaining_ticks))
            && (2..=5).contains(&n)
            && (!self.extend || n == 2)
            && self.my_vote <= self.count
            && self.options[..n]
                .iter()
                .all(|o| !o.label.trim().is_empty() && !o.label.chars().any(char::is_control))
            && self.options[n..]
                .iter()
                .all(|o| *o == VoteOption::default())
            && self
                .options
                .iter()
                .map(|o| usize::from(o.votes))
                .sum::<usize>()
                <= crate::MAX_RUNNERS
    }
    fn age(&self, tick: u32) -> Duration {
        let ticks = (tick.wrapping_sub(self.sample_tick) as i32).max(0);
        Duration::from_nanos(ticks as u64 * u64::from(self.interval_ns))
    }
}
impl Ballot {
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        let mut b = Buffer::<LIMIT>::default();
        b.u8(VERSION)?;
        b.u32(self.world_epoch)?;
        b.u32(self.election_id)?;
        if let Some(v) = &self.active {
            v.valid().then_some(())?;
            b.u8(if v.extend { 1 } else { 2 })?;
            b.u32(v.sample_tick)?;
            b.u16(v.remaining_ticks)?;
            b.u32(v.interval_ns)?;
            b.u8(v.my_vote)?;
            b.u8(v.count)?;
            for opt in &v.options[..usize::from(v.count)] {
                b.u16(opt.votes)?;
                b.string(&opt.label)?;
            }
        } else {
            b.u8(0)?;
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        (bytes.len() <= LIMIT).then_some(())?;
        let mut r = Reader(bytes);
        (r.u8()? == VERSION).then_some(())?;
        let world_epoch = r.u32()?;
        let election_id = r.u32()?;
        let active = match r.u8()? {
            0 => None,
            stage @ (1 | 2) => {
                let mut v = ActiveVote {
                    extend: stage == 1,
                    sample_tick: r.u32()?,
                    remaining_ticks: r.u16()?,
                    interval_ns: r.u32()?,
                    my_vote: r.u8()?,
                    count: r.u8()?,
                    options: Default::default(),
                };
                for opt in v.options.get_mut(..usize::from(v.count))? {
                    opt.votes = r.u16()?;
                    opt.label = r.string()?;
                }
                v.valid().then_some(())?;
                Some(v)
            }
            _ => return None,
        };
        r.0.is_empty().then_some(Self {
            world_epoch,
            election_id,
            active,
        })
    }
    /// Use elapsed authority ticks to compensate for delayed delivery. A
    /// stalled snapshot stream cannot freeze the local monotonic countdown.
    pub fn project(&self, received_tick: u32, tick: u32, elapsed: Duration) -> Option<MapVote> {
        let v = self.active.as_ref()?;
        let age = v
            .age(tick)
            .max(v.age(received_tick).saturating_add(elapsed));
        let duration =
            Duration::from_nanos(u64::from(v.remaining_ticks) * u64::from(v.interval_ns));
        let seconds_left = duration
            .saturating_sub(age)
            .as_nanos()
            .div_ceil(1_000_000_000) as u8;
        Some(MapVote {
            election_id: self.election_id,
            extend: v.extend,
            seconds_left,
            my_vote: v.my_vote,
            count: v.count,
            options: v.options,
        })
    }
}
