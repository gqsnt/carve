//! Single owner of a channel's deadlines and decisions. A load borrows a
//! ticket for exactly one plan. The physical slot stays with Load/Realm until
//! its worker has been joined, even if the decision is cancelled in flight.
use super::*;
use carve_plugins::mapvote::{BallotAccess, BallotDecision, EXTENSION};

const DELAY_EXTENSION: Duration = Duration::from_secs(300);
const MAX_RETRIES: u8 = 2;
const VOTE_LEAD_SECONDS: u32 = 180;
const MIN_AUTO_VOTE_ROOM: u32 = 65;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum Election {
    #[default]
    Armed,
    Ineligible(u64),
    Running(u32),
    Selected {
        id: u32,
        map: usize,
    },
}

pub(super) struct RotationPlan {
    retries: u8,
    pub cursor: usize,
    pub map: String,
    pub due: Instant,
    pub ack: Option<i64>,
    pub ready: Option<u32>,
    pub election: Option<u32>,
    pub rtv_voters: Option<Arc<HashSet<AccountId>>>,
}

pub(super) struct ChannelRotation {
    pub target: Target,
    head: Option<u32>,
    lease: Option<Instant>,
    pub cursor: usize,
    pub waiters: Option<Vec<(SessionId, (u32, u64))>>,
    retry: Instant,
    planned: Option<RotationPlan>,
    pub pending: VecDeque<ledger::Command>,
    pub activation: Option<(i64, bool)>,
    pub acknowledge: Option<(i64, bool)>,
    pub finished_seq: i64,
    election: Election,
    ticket: u64,
    #[cfg(feature = "test-support")]
    pub candidate_builds: u64,
}

impl ChannelRotation {
    pub fn new(target: Target, cursor: usize, now: Instant) -> Self {
        Self {
            target,
            cursor,
            head: None,
            lease: None,
            retry: now,
            waiters: None,
            planned: None,
            pending: VecDeque::new(),
            activation: None,
            acknowledge: None,
            finished_seq: 0,
            ticket: 0,
            election: Election::Armed,
            #[cfg(feature = "test-support")]
            candidate_builds: 0,
        }
    }
    pub fn activate(&mut self, epoch: u32, cursor: usize, now: Instant, duration: u32) {
        self.head = Some(epoch);
        self.lease = Some(now + seconds(duration));
        self.cursor = cursor;
        self.retry = now;
        self.election = Election::Armed;
    }
    pub fn head(&self) -> Option<u32> {
        self.head
    }
    pub fn lease(&self) -> Option<Instant> {
        self.lease
    }
    pub fn plan(&self) -> Option<&RotationPlan> {
        self.planned.as_ref()
    }
    pub fn retry_at(&self) -> Instant {
        self.retry
    }
    pub fn defer_wake(&mut self, now: Instant) {
        self.retry = now + seconds(1);
    }
    pub fn idle(&mut self) {
        self.lease = None;
        self.election = Election::Armed;
    }
    pub fn remove_head(&mut self) {
        self.head = None;
        self.idle();
    }
    pub fn armed(&self) -> bool {
        self.election == Election::Armed
    }
    pub fn rearm(&mut self) {
        self.election = Election::Armed;
    }
    pub fn opened(&mut self, id: Option<u32>, occupancy: u64) {
        self.election = id.map_or(Election::Ineligible(occupancy), Election::Running);
    }
    pub fn selected(&self) -> Option<&str> {
        if let Election::Selected { map, .. } = self.election {
            return Some(&self.target.maps()[map]);
        }
        None
    }
    pub fn preloaded(&mut self, epoch: u32, name: &str, channel: u16) -> Result<()> {
        let plan = self.planned.as_mut().context("missing rotation plan")?;
        ensure!(
            plan.map == name
                && self.target.id == channel
                && plan.ready.is_none_or(|old| old == epoch),
            "stale rotation target"
        );
        plan.ready = Some(epoch);
        Ok(())
    }
    pub fn move_cursor(&mut self, cursor: usize) {
        if let Some(plan) = &mut self.planned {
            plan.cursor = cursor;
        }
    }
    pub fn complete(&mut self) {
        self.planned = None;
        self.rearm();
    }
    pub fn ticket(&self) -> Option<u64> {
        self.planned.as_ref().map(|_| self.ticket)
    }
    pub fn access(&self) -> BallotAccess {
        if self.planned.is_some() {
            BallotAccess::Locked
        } else if let Election::Selected { map, .. } = self.election {
            BallotAccess::Selected(map)
        } else {
            BallotAccess::Open
        }
    }
    pub fn select(
        &mut self,
        map: String,
        due: Instant,
        ack: Option<i64>,
        rtv_voters: Option<HashSet<AccountId>>,
    ) {
        debug_assert!(self.planned.is_none());
        self.ticket = self.ticket.wrapping_add(1);
        let election = match self.election {
            Election::Selected { id, .. } if ack.is_none() => Some(id),
            _ => None,
        };
        self.planned = Some(RotationPlan {
            retries: 0,
            cursor: 0,
            map,
            due,
            ack,
            ready: None,
            election,
            rtv_voters: rtv_voters.map(Arc::new),
        });
    }
    pub fn consume(&mut self, decision: BallotDecision, now: Instant, cfg: &Config) {
        let Some(lease) = self.lease else { return };
        match decision {
            BallotDecision::Extend { election_id }
                if election_id.is_none_or(|id| self.election == Election::Running(id)) =>
            {
                self.lease = Some((lease + EXTENSION).min(now + seconds(u32::from(u16::MAX))));
                self.election = Election::Armed;
            }
            BallotDecision::Select {
                election_id,
                map,
                rtv,
            } if map < self.target.maps().len()
                && (rtv.is_some() || self.election == Election::Running(election_id)) =>
            {
                self.election = Election::Selected {
                    id: election_id,
                    map,
                };
                if rtv.is_some() {
                    self.select(
                        self.target.maps()[map].clone(),
                        now + cfg.countdown(),
                        None,
                        rtv,
                    );
                }
            }
            _ => {} // superseded election or an index outside the pinned pool
        }
    }
    pub fn should_open(&self, now: Instant, cfg: &Config, occupancy: u64) -> bool {
        cfg.rotation_seconds > VOTE_LEAD_SECONDS
            && self.planned.is_none()
            && matches!(self.election, Election::Armed | Election::Ineligible(_))
            && self.election != Election::Ineligible(occupancy)
            && self.lease.is_some_and(|lease| {
                lease <= now + seconds(VOTE_LEAD_SECONDS)
                    && lease > now + cfg.countdown() + seconds(MIN_AUTO_VOTE_ROOM)
            })
    }
    pub fn delay(&mut self, now: Instant, countdown: Duration) -> bool {
        let Some(plan) = &mut self.planned else {
            return false;
        };
        if plan.due > now + countdown || self.retry > now {
            return false;
        }
        plan.due = now + DELAY_EXTENSION.max(countdown);
        self.lease = Some(plan.due);
        self.retry = now + seconds(1);
        true
    }
    /// Preserve the winning generation and consent set across recoverable
    /// failures. Staff commands instead receive a terminal durable outcome.
    pub fn abort(&mut self, now: Instant, cfg: &Config, retryable: bool) -> Option<RotationPlan> {
        self.retry = now + seconds(10);
        if let Some(plan) = self.planned.as_mut()
            && retryable
            && plan.election.is_some()
            && self.head.is_some()
            && plan.retries < MAX_RETRIES
        {
            plan.retries += 1;
            self.ticket = self.ticket.wrapping_add(1);
            plan.ready = None;
            plan.cursor = 0;
            plan.due = plan
                .due
                .max((self.retry + cfg.countdown()).min(now + seconds(u32::from(u16::MAX))));
            self.lease = Some(plan.due);
            return None;
        }
        self.election = Election::Armed;
        self.lease = self.head.map(|_| now + seconds(cfg.rotation_seconds));
        self.planned.take()
    }
    pub fn cancel(&mut self) -> Option<RotationPlan> {
        self.election = Election::Armed;
        self.activation = None;
        self.planned.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_manual_extension_and_stale_same_map_tickets() -> Result<()> {
        let cfg = Config::default();
        let now = Instant::now();
        let mut ch = ChannelRotation::new(
            Target(
                Arc::new(Spec::single(&cfg)),
                Arc::from(["first".to_owned(), "winner".to_owned()]),
            ),
            0,
            now,
        );
        ch.activate(11, 0, now, 900);
        ch.consume(BallotDecision::Extend { election_id: None }, now, &cfg);
        assert_eq!(ch.lease(), Some(now + seconds(1500)));
        ch.activate(11, 0, now, 65_500);
        ch.consume(BallotDecision::Extend { election_id: None }, now, &cfg);
        assert_eq!(ch.lease(), Some(now + seconds(65_535)));
        ch.select("winner".to_owned(), now, Some(1), None);
        let old = ch.ticket();
        ch.cancel();
        ch.select("winner".to_owned(), now, Some(2), None);
        assert_ne!(ch.ticket(), old);
        assert!(ch.preloaded(12, "first", 1).is_err());
        assert!(ch.preloaded(12, "winner", 2).is_err());
        ch.preloaded(12, "winner", 1)?;
        assert!(ch.preloaded(13, "winner", 1).is_err());
        assert_eq!(ch.cancel().and_then(|p| p.ready), Some(12));
        assert!(ch.cancel().is_none());
        Ok(())
    }
}
