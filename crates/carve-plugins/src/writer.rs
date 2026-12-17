//! Queue completed attempts by server tick. Ordinary movement never touches
//! SQLite. A receipt is delivered in submission order, after durable commit.
use super::*;
#[cfg(test)]
use carve_db::BatchWriter;
use carve_db::{BatchPort, Reply, Staged, Submission};
use std::sync::Arc;
#[cfg(test)]
use std::sync::mpsc::{self, Receiver, SyncSender};

struct Pending {
    clock: u64,
    failed: Option<Arc<str>>,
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
        if !outcome.world_record {
            return None;
        }
        Some((outcome.saved?, self.pending.record.run))
    }
    pub fn failure(&self) -> Option<&str> {
        self.result.as_ref().err().map(AsRef::as_ref)
    }

    pub fn player(&self) -> PlayerId {
        self.pending.record.run.player
    }

    pub fn publish(&self, runner: &mut Runner) {
        if let Ok(result) = self.result {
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
    next: u64,
    pending: VecDeque<Pending>,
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
            next: 0,
            pending: VecDeque::new(),
            staged: Staged::default(),
        }
    }

    pub(super) fn stage(
        &mut self,
        run: Run,
        main: bool,
        clock: u64,
        splits: &[Split],
        replay: Option<Vec<u8>>,
        inputs: Option<Vec<u8>>,
    ) -> Result<u64> {
        let splits: Arc<[Split]> = Arc::from(splits);
        self.next = self.next.wrapping_add(1);
        let record = WorldRecord {
            committed: None,
            run,
            splits: (!splits.is_empty()).then(|| splits.clone()),
        };
        self.port.admit(
            &mut self.staged,
            Submission {
                run,
                splits,
                replay,
                inputs,
            },
        )?;
        self.pending.push_back(Pending {
            failed: None,
            id: self.next,
            main,
            clock,
            record,
        });
        Ok(self.next)
    }

    fn dispatch(&mut self) -> Result<()> {
        self.flush(false)
    }
    fn flush(&mut self, wait: bool) -> Result<()> {
        let count = self.staged.len();
        if count > 0
            && let Err(e) = self.port.flush(&mut self.staged, wait)
        {
            let msg: Arc<str> = format!("{e:#}").into();
            for p in self.pending.iter_mut().rev().take(count) {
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
        let result = if let Some(e) = &self.pending.front()?.failed {
            Err(e.clone())
        } else {
            self.port.next(wait)?
        };
        Some(Receipt {
            pending: self.pending.pop_front()?,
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
                if r.timer.just_finished(pending.id) {
                    r.timer.main.phase = Phase::Invalid;
                    r.timer.comparison = None;
                }
                r.notify(NoticeTone::Error, format_args!("Time not saved  •  {e}"));
                bail!("record save failed: {e}");
            }
        };
        if outcome.pending_review {
            r.notice(format_args!("Pending review  •  {}", Time(run.elapsed_ns)));
            return Ok(());
        }
        // A restart, board change or reconnect must never restore the old
        // finish panel, overwrite an active split, or invalidate live play.
        if pending.main {
            if r.board != run.board || !r.timer.just_finished(pending.id) {
                r.notice(format_args!(
                    "{}  •  {}",
                    records::status(outcome),
                    Time(run.elapsed_ns)
                ));
                return Ok(());
            }
        } else if r.board.stage != 0
            || r.track != run.board.track
            || r.board.style != run.board.style
        {
            return Ok(());
        }
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        let event = Event::Complete(run, outcome);
        for plugin in &mut self.plugins {
            plugin.on_event(&mut services, r, event)?;
        }
        if pending.main
            && let Some(cue) = event.cue(r)
        {
            r.emit_tone(pending.clock, cue, &mut self.plugins);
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
