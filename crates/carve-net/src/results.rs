//! Change-only completion identity and Practice validity. Elapsed time in
//! play continues to ride the existing timer readout in each snapshot.
use crate::{
    TimerTone,
    codec::{Buffer, Reader},
    reliable::Extension,
};
use carve_sim::Style;
use std::sync::Arc;

const VERSION: u8 = 1;
const LIMIT: usize = Extension::RunStatus.cap();

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub struct RunStatus {
    pub world_epoch: u32,
    pub view_epoch: u32,
    pub in_start: bool,
    pub in_end: bool,
    pub practice_clocked: bool,
    pub clocked_saves: u16,
    pub completion: Option<Completion>,
}

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub struct Completion {
    pub serial: u64,
    /// Crossing tick in the same time domain as View, even on a delayed receipt.
    pub tick: u32,
    pub practice: bool,
    pub elapsed_ns: Option<u64>,
    pub track: u16,
    pub stage: u16,
    pub style: Style,
    pub speed: u32,
    pub jumps: u32,
    pub strafes: u32,
    pub sync: u16,
    pub wr_ns: Option<u64>,
    pub pr_ns: Option<u64>,
    pub launch_rank: Option<(u32, u32)>,
    pub rank: Option<(u32, u32)>,
    pub rank_gain: Option<i32>,
    pub outcome: Option<TimerTone>,
}

impl Completion {
    fn valid(&self) -> bool {
        self.serial != 0
            && self.sync <= 10_000
            && (self.practice || self.elapsed_ns.is_some_and(|t| t > 0))
            && (!self.practice
                || (self.outcome.is_none() && self.rank.is_none() && self.launch_rank.is_none()))
            && [self.launch_rank, self.rank]
                .into_iter()
                .flatten()
                .all(|(p, n)| (1..=n).contains(&p))
            && self.rank_gain.is_none_or(|g| {
                self.launch_rank
                    .zip(self.rank)
                    .is_some_and(|(a, b)| i64::from(a.0) - i64::from(b.0) == i64::from(g))
            })
            && matches!(
                self.outcome,
                None | Some(TimerTone::Finish | TimerTone::PersonalBest | TimerTone::WorldRecord)
            )
    }

    fn write(self, b: &mut Buffer<LIMIT>) -> Option<()> {
        self.valid().then_some(())?;
        b.u64(self.serial)?;
        b.u32(self.tick)?;
        b.u8(u8::from(self.practice))?;
        b.u16(self.track)?;
        b.u16(self.stage)?;
        b.u8(self.style.wire_id())?;
        b.u32(self.speed)?;
        b.u32(self.jumps)?;
        b.u32(self.strafes)?;
        b.u16(self.sync)?;
        for time in [self.elapsed_ns, self.wr_ns, self.pr_ns] {
            b.u8(u8::from(time.is_some()))?;
            if let Some(t) = time {
                b.u64(t)?;
            }
        }
        for rank in [self.launch_rank, self.rank] {
            b.u8(u8::from(rank.is_some()))?;
            if let Some((p, n)) = rank {
                b.u32(p)?;
                b.u32(n)?;
            }
        }
        b.u8(u8::from(self.rank_gain.is_some()))?;
        if let Some(g) = self.rank_gain {
            b.u32(g as u32)?;
        }
        b.u8(self.outcome.map_or(0, |v| v as u8))
    }

    fn read(r: &mut Reader<'_>) -> Option<Self> {
        fn time(r: &mut Reader<'_>) -> Option<Option<u64>> {
            Some(if r.flag()? { Some(r.u64()?) } else { None })
        }
        fn rank(r: &mut Reader<'_>) -> Option<Option<(u32, u32)>> {
            Some(if r.flag()? {
                Some((r.u32()?, r.u32()?))
            } else {
                None
            })
        }
        let v = Self {
            serial: r.u64()?,
            tick: r.u32()?,
            practice: r.flag()?,
            track: r.u16()?,
            stage: r.u16()?,
            style: Style::from_wire_id(r.u8()?)?,
            speed: r.u32()?,
            jumps: r.u32()?,
            strafes: r.u32()?,
            sync: r.u16()?,
            elapsed_ns: time(r)?,
            wr_ns: time(r)?,
            pr_ns: time(r)?,
            launch_rank: rank(r)?,
            rank: rank(r)?,
            rank_gain: if r.flag()? {
                Some(r.u32()? as i32)
            } else {
                None
            },
            outcome: match r.u8()? {
                0 => None,
                n => Some(TimerTone::decode(n)?),
            },
        };
        v.valid().then_some(v)
    }
}

impl RunStatus {
    pub fn encode(self) -> Option<Arc<[u8]>> {
        let mut b = Buffer::<LIMIT>::default();
        b.u8(VERSION)?;
        b.u32(self.world_epoch)?;
        b.u32(self.view_epoch)?;
        b.u8(u8::from(self.in_start))?;
        b.u8(u8::from(self.in_end))?;
        b.u8(u8::from(self.practice_clocked))?;
        b.u16(self.clocked_saves)?;
        b.u8(u8::from(self.completion.is_some()))?;
        if let Some(f) = self.completion {
            f.write(&mut b)?;
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        (bytes.len() <= LIMIT && r.u8()? == VERSION).then_some(())?;
        let v = Self {
            world_epoch: r.u32()?,
            view_epoch: r.u32()?,
            in_start: r.flag()?,
            in_end: r.flag()?,
            practice_clocked: r.flag()?,
            clocked_saves: r.u16()?,
            completion: if r.flag()? {
                Some(Completion::read(&mut r)?)
            } else {
                None
            },
        };
        r.0.is_empty().then_some(v)
    }
}

#[test]
fn bounded_v1_completion_keeps_distinct_launch_and_final_population() -> anyhow::Result<()> {
    let v = RunStatus {
        in_end: true,
        world_epoch: 22,
        view_epoch: 6,
        completion: Some(Completion {
            serial: 9,
            tick: 763,
            elapsed_ns: Some(456),
            wr_ns: Some(432),
            pr_ns: Some(500),
            speed: 44571,
            sync: 8784,
            launch_rank: Some((61, 171)),
            rank: Some((27, 177)),
            rank_gain: Some(34),
            outcome: Some(TimerTone::PersonalBest),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut bytes = v.encode().unwrap().to_vec();
    assert_eq!(RunStatus::decode(&bytes), Some(v));
    for n in 0..bytes.len() {
        assert!(RunStatus::decode(&bytes[..n]).is_none());
    }
    bytes.push(0);
    assert!(RunStatus::decode(&bytes).is_none());
    bytes.pop();
    bytes[0] += 1;
    assert!(RunStatus::decode(&bytes).is_none());
    Ok(())
}
