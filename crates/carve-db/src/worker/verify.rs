//! Only the storage owner schedules work. A one-place handoff makes
//! live admission independent of replay time. Pending rows stay on disk.
use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

pub const MAX_RANKED_TICKS: u32 = 4_000_000;
/// A newer map or replay format requires another verifier. Never turn
/// this compatibility boundary into a permanent proof rejection.
#[derive(Debug)]
pub struct UnsupportedProof(pub &'static str);
impl std::fmt::Display for UnsupportedProof {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for UnsupportedProof {}

/// Live candidates have a separate course pin from their certified world.
/// A promoted historical PB may predate those pins. Its stored board digest
/// binds the archived course, physics, style and stage rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofPin {
    Course(Hash),
    Promoted,
}
impl From<Hash> for ProofPin {
    fn from(value: Hash) -> Self {
        Self::Course(value)
    }
}

/// Informational observations from a successfully replayed command stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProofReport {
    pub commands: u32,
    pub cadence: u32,
    pub reversals: u32,
    pub yaw_snap: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VerifyScope {
    #[default]
    Wr,
    TopN(u16),
    AllPbs,
}

pub type Recheck = fn(&archive::Recording, ProofPin) -> Result<ProofReport>;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub scope: VerifyScope,
    pub max_depth: usize,
    pub max_bytes_mb: usize,
    pub max_per_principal: usize,
    pub max_per_world: usize,
    pub max_ranked_ticks: u32,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            scope: VerifyScope::Wr,
            max_depth: 32,
            max_bytes_mb: 64,
            max_per_principal: 2,
            max_per_world: 16,
            max_ranked_ticks: MAX_RANKED_TICKS,
        }
    }
}
impl Limits {
    pub fn validate(self) -> Result<()> {
        ensure!(
            !matches!(self.scope, VerifyScope::TopN(0 | 1025..))
                && (1..=1024).contains(&self.max_depth)
                && (1..=256).contains(&self.max_bytes_mb)
                && (1..=1024).contains(&self.max_per_principal)
                && (1..=1024).contains(&self.max_per_world)
                && (1..=MAX_RANKED_TICKS).contains(&self.max_ranked_ticks),
            "invalid verifier limits"
        );
        Ok(())
    }
    pub fn check(self, row: &Submission) -> Result<()> {
        ensure!(
            row.verifier.is_none() || row.run.ticks <= self.max_ranked_ticks.min(MAX_RANKED_TICKS),
            "ranked tick limit exceeded ({})",
            self.max_ranked_ticks
        );
        Ok(())
    }
}

pub(super) struct VerifyJob {
    pub world_id: u64,
    pub mounted: Option<(ContentIdentity, Hash)>,
    pub submission: Submission,
    pub credit: Credit,
    pub verifier: Verifier,
}

pub(super) enum Job {
    Live(Box<VerifyJob>),
    Backfill(RecordId, ProofPin, Box<archive::Recording>, Recheck),
}
pub(super) struct VerifyDone {
    pub job: Job,
    pub verdict: Verdict,
}

/// Only a completed replay has authority to reject a stored proof.
pub(super) enum Verdict {
    Proof(Result<ProofReport>),
    Infrastructure(&'static str),
}

#[derive(Default)]
struct Round {
    world: u64,
    runners: VecDeque<(AccountId, VecDeque<Box<VerifyJob>>)>,
}
#[derive(Default)]
struct Schedule {
    worlds: VecDeque<Round>,
    last_world: Option<u64>,
    last_player: std::collections::BTreeMap<u64, AccountId>,
}
impl Schedule {
    fn push(&mut self, job: Box<VerifyJob>) {
        let id = job.world_id;
        let player = job.submission.run.player;
        let worlds = &mut self.worlds;
        let i = worlds
            .iter()
            .position(|w| w.world == id)
            .unwrap_or_else(|| {
                worlds.push_back(Round {
                    world: id,
                    ..Default::default()
                });
                worlds.len() - 1
            });
        let players = &mut worlds[i].runners;
        if let Some((_, q)) = players.iter_mut().find(|(p, _)| *p == player) {
            q.push_back(job);
        } else {
            players.push_back((player, VecDeque::from([job])));
        }
    }
    fn pop(&mut self) -> Option<Box<VerifyJob>> {
        if self.worlds.len() > 1 && self.worlds.front().map(|w| w.world) == self.last_world {
            self.worlds.rotate_left(1);
        }
        let mut world = self.worlds.pop_front()?;
        self.last_world = Some(world.world);
        if world.runners.len() > 1
            && world.runners.front().map(|(p, _)| p) == self.last_player.get(&world.world)
        {
            world.runners.rotate_left(1);
        }
        let (p, mut jobs) = world.runners.pop_front()?;
        let job = jobs.pop_front()?;
        self.last_player.insert(world.world, p);
        if !jobs.is_empty() {
            world.runners.push_back((p, jobs));
        }
        if !world.runners.is_empty() {
            self.worlds.push_back(world);
        }
        Some(job)
    }
}
pub(super) struct Lane {
    tx: SyncSender<Job>,
    mail: Mailbox,
    schedule: Schedule,
    pub limits: Limits,
    pub recheck: Option<Recheck>,
    pub in_flight: usize,
    bytes: usize,
    keys: Vec<(u64, AccountId)>,
    metrics: Arc<Counters>,
    pub scan: bool,
    pub rescan: std::time::Instant,
}
impl Lane {
    pub fn start(
        mail: Mailbox,
        metrics: Arc<Counters>,
        limits: Limits,
        recheck: Option<Recheck>,
    ) -> Result<Self> {
        limits.validate()?;
        let (tx, rx) = mpsc::sync_channel::<Job>(1);
        let (ready, boot) = mpsc::sync_channel(1);
        let counters = metrics.clone();
        let inbox = mail.clone();
        thread::Builder::new()
            .name("carve-verifier".into())
            .spawn(move || {
                let checked = carve_sim::check_environment();
                let ok = checked.is_ok();
                if ready.send(checked).is_err() || !ok {
                    return;
                }
                for job in rx {
                    #[cfg(feature = "test-support")]
                    {
                        counters.verifications.fetch_add(1, Ordering::Release);
                        let ns = counters.verifier_delay_ns.load(Ordering::Acquire);
                        if ns != 0 {
                            thread::sleep(Duration::from_nanos(ns));
                        }
                    }

                    let start = std::time::Instant::now();
                    let verdict = match catch_unwind(AssertUnwindSafe(|| match &job {
                        Job::Live(j) => (j.verifier)(&j.submission),
                        Job::Backfill(_, course, r, check) => check(r, *course),
                    })) {
                        Ok(Err(e)) if e.is::<UnsupportedProof>() => {
                            Verdict::Infrastructure("unsupported proof or simulation")
                        }
                        Ok(proof) => Verdict::Proof(proof.context("record verification failed")),
                        Err(_) => Verdict::Infrastructure("verifier panicked"),
                    };
                    let duration = match &job {
                        Job::Live(_) => &counters.live_ns,
                        Job::Backfill(..) => &counters.backfill_ns,
                    };
                    duration.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
                    if let Verdict::Proof(Ok(report)) = &verdict {
                        counters
                            .commands
                            .fetch_add(u64::from(report.commands), Ordering::Relaxed);
                    }
                    Inbox::verified(&inbox, VerifyDone { job, verdict });
                }
            })?;
        boot.recv_timeout(WAIT)
            .context("verifier startup timeout")??;
        Ok(Self {
            tx,
            mail,
            schedule: Default::default(),
            limits,
            recheck,
            in_flight: 0,
            bytes: 0,
            keys: vec![],
            metrics,
            scan: true,
            rescan: std::time::Instant::now(),
        })
    }
    pub fn defer_scan(&mut self) {
        self.rescan = std::time::Instant::now() + Duration::from_secs(5);
    }
    pub fn submit(&mut self, job: VerifyJob) -> Option<Box<VerifyJob>> {
        let key = (job.world_id, job.submission.run.player);
        let l = self.limits;
        let job = Box::new(job);
        if self.in_flight >= l.max_depth
            || self.bytes + job.credit.bytes > l.max_bytes_mb * 1024 * 1024
            || self.keys.iter().filter(|(w, _)| *w == key.0).count() >= l.max_per_world
            || self.keys.iter().filter(|(_, p)| *p == key.1).count() >= l.max_per_principal
        {
            return Some(job);
        }
        self.bytes += job.credit.bytes;
        self.keys.push(key);
        self.schedule.push(job);
        self.in_flight += 1;
        if self.in_flight == 1 {
            self.dispatch();
        }
        self.sample();
        None
    }
    fn dispatch(&mut self) {
        if let Some(job) = self.schedule.pop() {
            self.send(Job::Live(job));
        }
    }
    fn send(&self, job: Job) {
        if let Err(e) = self.tx.try_send(job) {
            let (mpsc::TrySendError::Disconnected(job) | mpsc::TrySendError::Full(job)) = e;
            Inbox::verified(
                &self.mail,
                VerifyDone {
                    job,
                    verdict: Verdict::Infrastructure("verifier unavailable"),
                },
            );
        }
    }
    pub fn backfill(
        &mut self,
        id: RecordId,
        course: ProofPin,
        r: archive::Recording,
        check: Recheck,
    ) {
        self.in_flight = 1;
        self.send(Job::Backfill(id, course, Box::new(r), check));
        self.sample();
    }
    fn sample(&self) {
        self.metrics
            .in_flight
            .store(u64::from(self.in_flight != 0), Ordering::Relaxed);
        self.metrics
            .queued
            .store(self.in_flight.saturating_sub(1) as u64, Ordering::Relaxed);
    }
    pub fn completed(&mut self, job: &Job) {
        self.in_flight -= 1;
        if let Job::Live(job) = job {
            self.bytes -= job.credit.bytes;
            if let Some(i) = self
                .keys
                .iter()
                .position(|k| *k == (job.world_id, job.submission.run.player))
            {
                self.keys.swap_remove(i);
            }
        }
        self.dispatch();
        self.sample();
    }
    pub fn forget(&mut self, id: u64) {
        self.schedule.last_player.remove(&id);
    }
}
