//! Queue completed attempts by server tick. Ordinary movement never touches
//! SQLite. Durable receipts may arrive in any order, keyed by ticket.
use super::*;
#[cfg(test)]
use carve_db::BatchWriter;
use carve_db::{BatchPort, RecordFailure, Reply, Staged, Submission, Ticket};
use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::Arc;
#[cfg(test)]
use std::sync::mpsc::{self, Receiver, SyncSender};

struct Pending {
    clock: u64,
    failed: Option<RecordFailure>,
    id: u64,
    main: bool,
    record: WorldRecord,
}

/// A durable result or an explicit failure. Carries the split line of the
/// original attempt, even if its owner has already restarted or left.
pub struct Receipt {
    pending: Pending,
    result: Reply,
}

impl Receipt {
    pub fn durable_wr(&self) -> Option<(carve_db::RecordId, carve_db::Run)> {
        let outcome = self.result.as_ref().ok()?;
        if outcome.pending_review || !outcome.world_record {
            return None;
        }
        Some((outcome.saved?, self.pending.record.run))
    }
    /// A disconnected or restarted player no longer has a matching
    /// finish panel. The rest of the world still sees a durable win.
    pub fn detached_announcement(&self) -> Option<Announcement> {
        let (id, run) = self.durable_wr()?;
        let mut text = ArrayString::new();
        let _ = write!(
            text,
            "WR  •  {}  •  {}  •  record #{}",
            Time(run.elapsed_ns),
            run.board.style.label(),
            id.0
        );
        Some(Announcement {
            tone: Tone::WR,
            topic: Topic::Records,
            except: None,
            text,
        })
    }
    pub fn failure(&self) -> Option<&str> {
        self.result.as_ref().err().map(|e| &**e)
    }
    pub fn rejected(&self) -> bool {
        matches!(self.result, Err(RecordFailure::Rejected(_)))
    }

    pub fn player(&self) -> PlayerId {
        self.pending.record.run.player
    }

    pub fn publish(&self, runner: &mut Runner) {
        if let Ok(result) = self.result
            && !result.pending_review
        {
            let record = &self.pending.record;
            if result.world_record {
                record.apply(runner);
            }
            if result.saved.is_some() && self.player() == runner.id {
                record.apply_personal(runner);
            }
        }
    }
}

pub(super) struct Writer {
    port: BatchPort,
    pending: BTreeMap<Ticket, Pending>,
    staged: Staged,
}

impl Writer {
    #[cfg(test)]
    fn new(db: Box<dyn BatchWriter>) -> Result<Self> {
        Ok(Self::from_port(BatchPort::isolated(db)?))
    }
    fn from_port(port: BatchPort) -> Self {
        Self {
            port,
            pending: BTreeMap::new(),
            staged: Staged::default(),
        }
    }

    #[cfg(test)]
    fn stage(
        &mut self,
        run: Run,
        main: bool,
        clock: u64,
        splits: &[Split],
        replay: Option<Vec<u8>>,
        inputs: Option<Vec<u8>>,
    ) -> Result<u64> {
        self.enqueue(
            Submission {
                run,
                splits: Arc::from(splits),
                replay,
                inputs,
                ticket: Default::default(),
                expected_course: [0; 32],
                retention: Default::default(),
                verifier: None,
            },
            main,
            clock,
        )
    }

    pub(super) fn enqueue(
        &mut self,
        submission: Submission,
        main: bool,
        clock: u64,
    ) -> Result<u64> {
        let record = WorldRecord {
            run: submission.run,
            splits: (!submission.splits.is_empty()).then(|| submission.splits.clone()),
        };
        let ticket = self.port.admit(&mut self.staged, submission)?;
        self.pending.insert(
            ticket,
            Pending {
                failed: None,
                id: ticket.0,
                main,
                clock,
                record,
            },
        );
        Ok(ticket.0)
    }

    fn dispatch(&mut self) -> Result<()> {
        self.flush(false)
    }
    fn flush(&mut self, wait: bool) -> Result<()> {
        let count = self.staged.len();
        if count > 0
            && let Err(e) = self.port.flush(&mut self.staged, wait)
        {
            let msg = RecordFailure::Storage(format!("{e:#}").into());
            for p in self.pending.values_mut().rev().take(count) {
                p.failed = Some(msg.clone());
            }
            return Err(e);
        }
        Ok(())
    }

    fn next(&mut self, wait: bool) -> Option<Receipt> {
        if wait
            && !self.staged.is_empty()
            && let Err(e) = self.flush(true)
        {
            eprintln!("record dispatch failed  {e:#}");
        }
        if self.pending.len() == self.staged.len() {
            return None;
        }
        let (&first, head) = self.pending.first_key_value()?;
        let (ticket, result) = if let Some(e) = &head.failed {
            (first, Err(e.clone()))
        } else {
            let reply = self.port.next(wait)?;
            // A disconnected port can no longer identify individual
            // outstanding requests. Fail all remaining tickets closed.
            let ticket = if reply.ticket == Ticket::default() {
                // A failed barrier has no per-ticket answer. Bound the
                // entire teardown even when thousands of receipts remain.
                if let Err(message) = &reply.result {
                    for pending in self.pending.values_mut() {
                        pending.failed = Some(message.clone());
                    }
                }
                first
            } else {
                reply.ticket
            };
            (ticket, reply.result)
        };
        Some(Receipt {
            pending: self.pending.remove(&ticket)?,
            result,
        })
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Err(e) = self.dispatch() {
            eprintln!("Record dispatch failed  {e:#}");
        }
        while let Some(item) = self.next(true) {
            if let Err(e) = item.result {
                eprintln!("Record save failed  {e}");
            }
        }
    }
}

impl Host {
    /// The server projection and record submissions use a single FIFO.
    /// Standalone tools and volatile projections submit immediately.
    pub fn start_writer(&mut self) -> Result<()> {
        if self.shared.setup.features.zones
            && self.events.writer.is_none()
            && let Some(port) = self.shared.db.writer()
        {
            self.events.writer = Some(Writer::from_port(port));
        }
        Ok(())
    }

    pub fn records_pending(&self) -> bool {
        self.events
            .writer
            .as_ref()
            .is_some_and(|w| !w.pending.is_empty())
    }
    pub fn dispatch_records(&mut self) -> Result<()> {
        if let Some(writer) = &mut self.events.writer {
            writer.dispatch()?;
        }
        Ok(())
    }

    pub fn next_receipt(&mut self, wait: bool) -> Option<Receipt> {
        self.events.writer.as_mut()?.next(wait)
    }

    pub fn confirm(&mut self, map: &Map, r: &mut Runner, receipt: &Receipt) -> Result<()> {
        let pending = &receipt.pending;
        let run = pending.record.run;
        ensure!(run.player == r.id, "wrong record owner");
        let outcome = match &receipt.result {
            Ok(outcome) => *outcome,
            Err(e) => {
                if r.core.pending_finish == Some(pending.id) {
                    r.standing.results.clear();
                }
                if r.just_finished(pending.id) {
                    r.core.timer.main.phase = Phase::Invalid;
                    r.core.timer.comparison = None;
                }
                r.notify(Tone::Error, format_args!("Time not saved  •  {e}"));
                bail!("record save failed: {e}");
            }
        };
        if outcome.pending_review {
            let label = if outcome.previous_world_ns.is_none_or(|t| run.elapsed_ns < t) {
                "WR candidate"
            } else {
                "PB candidate"
            };
            r.notice(format_args!(
                "{label} queued for verification  •  {}",
                Time(run.elapsed_ns)
            ));
            return Ok(());
        }
        // A restart, board change or reconnect must never restore the old
        // finish panel, overwrite an active split, or invalidate live play.
        if pending.main {
            if r.core.board == run.board && r.core.pending_finish == Some(pending.id) {
                // A finish teleport may have already rearmed the timer.
                // Only enrich the retained result, never the active run.
                r.standing.results.confirm(outcome);
            }
            if r.core.board != run.board || !r.just_finished(pending.id) {
                // Publication still refreshes the board. A superseded
                // capture must not produce a new finish or command echo.
                return Ok(());
            }
        } else if r.core.board.stage != 0
            || r.core.track != run.board.track
            || r.core.board.style != run.board.style
        {
            return Ok(());
        }
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        let event = Event::Complete(run, outcome);
        let cue = records::resolve(&mut services, r, event)?.filter(|_| pending.main);
        if let Some(cue) = cue {
            r.emit_tone(pending.clock, cue);
        }
        self.observers.deliver(r, Hook::Event(event));
        if let Some(cue) = cue {
            self.observers.deliver(r, Hook::Audio(cue));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_db::{MapId, RecordId};
    use carve_sim::{Style, TickRate};
    use std::time::Duration;

    struct Delayed {
        started: SyncSender<usize>,
        release: Receiver<bool>,
    }
    impl BatchWriter for Delayed {
        fn commit(&mut self, jobs: &[Submission]) -> Result<Vec<Outcome>> {
            self.started.send(jobs.len())?;
            ensure!(
                self.release.recv_timeout(Duration::from_secs(3))?,
                "simulated storage error"
            );
            Ok(jobs
                .iter()
                .map(|_| Outcome {
                    saved: Some(RecordId(9)),
                    previous_personal_ns: None,
                    previous_world_ns: None,
                    previous_personal_speed: None,
                    previous_world_speed: None,
                    pending_review: false,
                    world_record: true,
                })
                .collect())
        }
    }

    fn item() -> Run {
        Run {
            board: Board {
                sim_version: carve_sim::SimVersion::BhopV1,
                map: MapId(1),
                content: Default::default(),
                rules: [55; 32],
                track: 0,
                stage: 0,
                style: Style::Normal,
            },
            player: PlayerId(2),
            rate: TickRate::Hundred,
            ticks: 25,
            elapsed_ns: 245_000_000,
            jumps: 1,
            strafes: 1,
            sync: 0,
            finish_speed: Some(26000),
        }
    }

    #[test]
    fn retained_candidate_is_never_an_awarded_record() -> Result<()> {
        let (map, _) = trial::tests::fixture()?;
        let mut h = Host::new(
            &map,
            Physics::BHOP,
            Box::new(carve_db::Sqlite::memory()?),
            "test",
            42,
            0,
        )?;
        let mut r = h.join(&map, "Candidate", false)?;
        let run = Run {
            player: r.id,
            board: r.board(),
            ticks: 5272,
            elapsed_ns: 52_712_330_000,
            ..item()
        };
        let receipt = Receipt {
            pending: Pending {
                clock: 10,
                id: 21,
                failed: None,
                main: true,
                record: WorldRecord::new(run, &[]),
            },
            result: Ok(Outcome {
                saved: Some(RecordId(7)),
                previous_personal_ns: None,
                previous_world_ns: None,
                previous_personal_speed: None,
                previous_world_speed: None,
                pending_review: true,
                world_record: false,
            }),
        };
        r.core.pending_finish = Some(21);
        r.core.timer.main.phase = Phase::Finished;
        receipt.publish(&mut r);
        h.confirm(&map, &mut r, &receipt)?;
        assert!(
            r.latest_notice()
                .text
                .starts_with("WR candidate queued for verification  •  ")
        );
        assert_eq!(r.latest_notice().tone, Tone::Reply);
        println!("CANDIDATE {}", r.latest_notice().text);
        assert!(r.timer_tone().is_none() && r.wr_ns().is_none() && r.pr_ns().is_none());
        assert!(h.take_announcement().is_none() && receipt.detached_announcement().is_none());
        assert!(receipt.durable_wr().is_none());
        Ok(())
    }

    #[test]
    fn slow_storage_cannot_block_a_tick_or_announce_a_failed_batch() -> Result<()> {
        let (started, rx) = mpsc::sync_channel(2);
        let (tx, release) = mpsc::sync_channel(2);
        let mut writer = Writer::new(Box::new(Delayed { started, release }))?;
        let first = writer.stage(item(), true, 0, &[], None, None)?;
        let second = writer.stage(item(), true, 0, &[], None, None)?;
        writer.dispatch()?;
        assert_eq!(rx.recv_timeout(Duration::from_secs(3))?, 2);
        for _ in 0..1000 {
            assert!(writer.next(false).is_none());
        }
        let third = writer.stage(item(), true, 0, &[], None, None)?;
        writer.dispatch()?;
        tx.send(false)?;
        for id in [first, second] {
            let receipt = writer.next(true).context("receipt")?;
            assert_eq!(receipt.pending.id, id);
            assert!(
                receipt
                    .failure()
                    .is_some_and(|s| s.contains("simulated storage error"))
            );
        }
        assert_eq!(rx.recv_timeout(Duration::from_secs(3))?, 1);
        tx.send(true)?;
        let saved = writer.next(true).context("receipt")?;
        assert_eq!(saved.pending.id, third);
        assert!(saved.result.is_ok_and(|v| v.world_record));
        assert!(writer.next(true).is_none());
        Ok(())
    }

    #[test]
    fn saturated_worker_retries_owned_jobs_in_order_and_releases_bytes() -> Result<()> {
        struct Paused {
            first: Option<Receiver<()>>,
        }
        impl BatchWriter for Paused {
            fn commit(&mut self, rows: &[Submission]) -> Result<Vec<Outcome>> {
                if let Some(first) = self.first.take() {
                    first.recv_timeout(Duration::from_secs(3))?;
                }
                Ok(rows
                    .iter()
                    .map(|r| Outcome {
                        saved: Some(RecordId(r.run.player.0)),
                        pending_review: false,
                        world_record: false,
                        previous_personal_ns: None,
                        previous_world_ns: None,
                        previous_personal_speed: None,
                        previous_world_speed: None,
                    })
                    .collect())
            }
        }
        let (resume, rx) = mpsc::sync_channel(1);
        let mut writer = Writer::new(Box::new(Paused { first: Some(rx) }))?;
        for i in 1..=3000 {
            let mut run = item();
            run.player = PlayerId(i);
            let section = (i - 1) % 6;
            run.board.stage = section as u16;
            writer.stage(run, section == 0, 0, &[], Some(vec![0; 128]), None)?;
            writer.dispatch()?;
        }
        assert!(!writer.staged.is_empty(), "fixture did not saturate worker");
        assert!(writer.port.charged() >= 3000 * (4096 + 128));
        resume.send(())?;
        for i in 1..=3000 {
            assert_eq!(
                writer
                    .next(true)
                    .context("no receipt")?
                    .result
                    .unwrap()
                    .saved,
                Some(RecordId(i))
            );
        }
        assert_eq!(writer.port.charged(), 0);
        Ok(())
    }

    #[test]
    fn capacity_includes_delivered_but_unread_results_and_shutdown_drains() -> Result<()> {
        let (started, rx) = mpsc::sync_channel(1);
        let (tx, release) = mpsc::sync_channel(1);
        let mut writer = Writer::new(Box::new(Delayed { started, release }))?;
        let mut admitted = 0;
        while writer.stage(item(), true, 0, &[], None, None).is_ok() {
            admitted += 1;
        }
        assert!(admitted >= 3000);
        assert_eq!(writer.port.charged(), BatchPort::BYTE_BUDGET);
        writer.dispatch()?;
        assert_eq!(rx.recv_timeout(Duration::from_secs(3))?, admitted);
        tx.send(true)?;
        assert!(writer.stage(item(), true, 0, &[], None, None).is_err());
        drop(writer);
        Ok(())
    }
}
