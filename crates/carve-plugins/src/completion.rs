//! A crossing and the corresponding board receipt can arrive on different
//! ticks. Carry the crossing independently of the current phase and attach
//! a durable rank only to the same personal record.
use super::*;
use carve_db::RecordId;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Completion {
    pub serial: u64,
    pub clock: u64,
    pub practice: bool,
    pub elapsed_ns: Option<u64>,
    pub track: u16,
    pub stage: u16,
    pub style: carve_sim::Style,
    pub speed: u32,
    pub jumps: u32,
    pub strafes: u32,
    pub sync: u16,
    pub pr_ns: Option<u64>,
    pub wr_ns: Option<u64>,
    pub launch_rank: Option<(u32, u32)>,
    pub rank: Option<(u32, u32)>,
    pub rank_gain: Option<i32>,
    pub outcome: Option<TimerEdge>,
}

#[derive(Default)]
pub(super) struct Results {
    serial: u64,
    latest: Option<Completion>,
    record: Option<RecordId>,
    // A DB refresh can also precede the writer ticket.
    published: Option<(RecordId, (u32, u32))>,
}

impl Results {
    pub fn clear(&mut self) {
        self.latest = None;
        self.record = None;
    }

    fn set(&mut self, mut result: Completion) {
        self.serial = self.serial.wrapping_add(1).max(1);
        result.serial = self.serial;
        self.latest = Some(result);
        self.record = None;
    }

    pub fn confirm(&mut self, outcome: Outcome) {
        let Some(f) = self
            .latest
            .as_mut()
            .filter(|f| !f.practice && f.outcome.is_none())
        else {
            return;
        };
        f.pr_ns = outcome.previous_personal_ns;
        f.wr_ns = outcome.previous_world_ns;
        f.outcome = Some(if outcome.world_record {
            TimerEdge::WorldRecord
        } else if outcome.saved.is_some() {
            TimerEdge::PersonalBest
        } else {
            TimerEdge::Finish
        });
        if let Some(record) = outcome.saved {
            self.record = Some(record);
            f.rank = None;
            if let Some((id, rank)) = self.published {
                self.rank(id, rank);
            }
        }
    }

    pub fn rank(&mut self, id: RecordId, rank: (u32, u32)) {
        self.published = Some((id, rank));
        if self.record == Some(id)
            && let Some(f) = &mut self.latest
            && f.rank.is_none()
        {
            f.rank = Some(rank);
            f.rank_gain = gain(f.launch_rank, rank);
        }
    }
}

pub(super) fn gain(launch: Option<(u32, u32)>, rank: (u32, u32)) -> Option<i32> {
    (i64::from(launch?.0) - i64::from(rank.0)).try_into().ok()
}

impl Runner {
    pub fn completion(&self) -> Option<Completion> {
        self.standing.results.latest
    }
    /// Only a published PB has an archive identity. The crossing serial
    /// keeps a stale finish card from selecting a later attempt.
    pub fn completion_record(&self, serial: u64) -> Option<RecordId> {
        self.completion()
            .filter(|f| f.serial == serial && !f.practice)?;
        self.standing.results.record
    }
    pub fn in_start(&self) -> bool {
        self.core.timer.in_start
    }
    pub fn in_end(&self) -> bool {
        self.core.timer.in_end
    }
    pub fn practice_crossings(&self) -> u64 {
        self.core.timer.practice_crossings
    }
    pub(super) fn clear_result(&mut self) {
        self.standing.results.clear();
        self.core.pending_finish = None;
    }
    pub(super) fn complete(&mut self, run: Run) {
        self.core.pending_finish = None;
        self.standing.results.set(Completion {
            clock: self.core.clock,
            elapsed_ns: Some(run.elapsed_ns),
            track: run.board.track,
            stage: run.board.stage,
            style: run.board.style,
            speed: run.finish_speed.unwrap_or_default(),
            jumps: run.jumps,
            strafes: run.strafes,
            sync: run.sync,
            pr_ns: self.standing.pr_ns,
            wr_ns: self.wr_ns(),
            launch_rank: self.standing.launch_rank,
            rank: self.standing.card.rank,
            ..Default::default()
        });
    }

    pub(super) fn practice_finish(&mut self, elapsed_ns: Option<u64>, stats: Stats) {
        self.core.timer_tone = None;
        self.standing.results.set(Completion {
            practice: true,
            clock: self.core.clock,
            elapsed_ns,
            track: self.core.board.track,
            stage: self.core.board.stage,
            style: self.core.board.style,
            speed: (self.player.speed() * 100.).round() as u32,
            jumps: stats.jumps,
            strafes: stats.strafes,
            sync: stats.sync(),
            pr_ns: elapsed_ns.and(self.standing.pr_ns),
            wr_ns: elapsed_ns.and(self.wr_ns()),
            ..Default::default()
        });
    }
}

#[test]
fn record_identity_guards_delayed_population_and_rank_in_either_order() {
    let old = (25, 127);
    let new = (11, 132);
    let result = Completion {
        launch_rank: Some(old),
        elapsed_ns: Some(9),
        ..Default::default()
    };
    let id = RecordId(1024);
    let outcome = Outcome {
        saved: Some(id),
        previous_personal_ns: Some(14),
        previous_world_ns: Some(8),
        previous_personal_speed: None,
        previous_world_speed: None,
        world_record: false,
        pending_review: false,
    };
    for early in [true, false] {
        let mut results = Results::default();
        results.set(result);
        if early {
            results.rank(id, new);
        }
        results.confirm(outcome);
        results.rank(RecordId(1023), (3, 10));
        if !early {
            assert!(results.latest.unwrap().rank.is_none());
            results.rank(id, new);
        }
        let fixed = results.latest.unwrap();
        assert_eq!(
            (fixed.launch_rank, fixed.rank, fixed.rank_gain),
            (Some(old), Some(new), Some(14))
        );
        results.rank(id, (16, 200));
        assert_eq!(results.latest, Some(fixed));
        results.set(result);
        results.rank(id, (18, 220));
        let next = results.latest.unwrap();
        assert!(next.serial > fixed.serial && next.rank.is_none());
    }
}
