//! Queue completed attempts by server tick. Ordinary movement never touches
//! SQLite. A receipt is delivered in submission order, after durable commit.
use super::*;
use carve_db::{BatchWriter, Submission};
use std::sync::{
    Arc,
    mpsc::{self, Receiver, SyncSender, TryRecvError},
};
use std::thread::{self, JoinHandle};

// Enough for a stage and main in the same tick for every runner, twice.
// Count in-flight records through delivery. The worker always has room to
// send its last receipt, even while the server is joining it at shutdown.
const CAPACITY: usize = 128;
type Reply = Result<Outcome, Arc<str>>;

struct Pending {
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
    tx: Option<SyncSender<Vec<Submission>>>,
    rx: Receiver<Reply>,
    thread: Option<JoinHandle<()>>,
    next: u64,
    pending: VecDeque<Pending>,
    staged: Vec<Submission>,
}

impl Writer {
    fn new(mut db: Box<dyn BatchWriter>) -> Result<Self> {
        let (tx, work) = mpsc::sync_channel::<Vec<Submission>>(CAPACITY);
        let (results, rx) = mpsc::sync_channel(CAPACITY);
        let thread = thread::Builder::new()
            .name("carve-records".into())
            .spawn(move || {
                for batch in work {
                    let count = batch.len();
                    let committed = db.commit(&batch).and_then(|v| {
                        ensure!(v.len() == count, "wrong number of save results");
                        Ok(v)
                    });
                    drop(batch);
                    match committed {
                        Ok(outcomes) => {
                            for outcome in outcomes {
                                if results.send(Ok(outcome)).is_err() {
                                    return;
                                }
                            }
                        }
                        Err(e) => {
                            let message: Arc<str> = format!("{e:#}").into();
                            for _ in 0..count {
                                if results.send(Err(message.clone())).is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            tx: Some(tx),
            rx,
            thread: Some(thread),
            next: 0,
            pending: VecDeque::new(),
            staged: Vec::new(),
        })
    }

    pub(super) fn stage(
        &mut self,
        run: Run,
        main: bool,
        splits: &[Split],
        replay: Option<Vec<u8>>,
    ) -> Result<u64> {
        ensure!(
            self.pending.len() < CAPACITY,
            "save queue full, time not saved"
        );
        let splits: Arc<[Split]> = Arc::from(splits);
        self.next = self.next.wrapping_add(1);
        let record = WorldRecord {
            run,
            splits: (!splits.is_empty()).then(|| splits.clone()),
        };
        self.pending.push_back(Pending {
            id: self.next,
            main,
            record,
        });
        self.staged.push(Submission {
            run,
            splits,
            replay,
        });
        Ok(self.next)
    }

    fn dispatch(&mut self) -> Result<()> {
        if !self.staged.is_empty() {
            self.tx
                .as_ref()
                .context("closed record writer")?
                .try_send(std::mem::take(&mut self.staged))
                .map_err(|_| anyhow::anyhow!("could not dispatch records"))?;
        }
        Ok(())
    }

    fn next(&mut self, wait: bool) -> Option<Receipt> {
        if self.pending.len() == self.staged.len() {
            return None;
        }
        let result = if wait {
            self.rx.recv().ok()
        } else {
            match self.rx.try_recv() {
                Ok(v) => Some(v),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => None,
            }
        }
        .unwrap_or_else(|| Err("record writer stopped".into()));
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
        self.tx.take();
        if self.thread.take().is_some_and(|t| t.join().is_err()) {
            eprintln!("Record writer stopped unexpectedly");
        }
        while let Some(item) = self.next(true) {
            if let Err(e) = item.result {
                eprintln!("Record save failed  {e}");
            }
        }
    }
}

impl Host {
    /// Servers opt in to a second connection. Standalone plugin harnesses
    /// and in-memory stores keep the immediate submission path.
    pub fn start_writer(&mut self) -> Result<()> {
        if self.shared.setup.features.zones
            && self.events.writer.is_none()
            && let Some(db) = self.shared.db.writer()?
        {
            self.events.writer = Some(Writer::new(db)?);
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
                r.notice(format_args!("Time not saved  •  {e}"));
                bail!("record save failed: {e}");
            }
        };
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
        for plugin in &mut self.plugins {
            let event = Event::Complete(run, outcome);
            if let Some(cue) = event.cue() {
                plugin.on_audio(r, cue);
            }
            plugin.on_event(&mut services, r, event)?;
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
                    world_record: true,
                })
                .collect())
        }
    }

    fn item() -> Run {
        Run {
            board: Board {
                map: MapId(1),
                rules: 55,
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
        let first = writer.stage(item(), true, &[], None)?;
        let second = writer.stage(item(), true, &[], None)?;
        writer.dispatch()?;
        assert_eq!(rx.recv_timeout(Duration::from_secs(3))?, 2);
        for _ in 0..1000 {
            assert!(writer.next(false).is_none());
        }
        let third = writer.stage(item(), true, &[], None)?;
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
    fn capacity_includes_delivered_but_unread_results_and_shutdown_drains() -> Result<()> {
        let (started, rx) = mpsc::sync_channel(1);
        let (tx, release) = mpsc::sync_channel(1);
        let mut writer = Writer::new(Box::new(Delayed { started, release }))?;
        for _ in 0..CAPACITY {
            writer.stage(item(), true, &[], None)?;
        }
        writer.dispatch()?;
        assert_eq!(rx.recv_timeout(Duration::from_secs(3))?, CAPACITY);
        tx.send(true)?;
        assert!(writer.stage(item(), true, &[], None).is_err());
        drop(writer);
        Ok(())
    }
}
