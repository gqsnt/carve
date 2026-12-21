//! SQLite/PG fetch the record on their normal worker. One bounded
//! decoder shared by all maps does the CPU work, so neither the Hub
//! clock nor a durable transaction waits for a long tape. There is one
//! request per record, including during the cold load.
use super::*;
use carve_db::archive::{Media, MediaId, Request};
use std::sync::{
    LazyLock, OnceLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc::{self, SyncSender},
};

pub(crate) type SharedMap = Arc<dyn AsRef<Map> + Send + Sync>;
const MAX_PENDING: usize = 4;
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
struct Permit;
impl Permit {
    fn take() -> Option<Self> {
        let mut current = IN_FLIGHT.load(Ordering::Acquire);
        while current < MAX_PENDING {
            match IN_FLIGHT.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(Self),
                Err(actual) => current = actual,
            }
        }
        None
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::Release);
    }
}
// Only the decoder consumes media. Keep the weak reply address and
// permit outside its unwind boundary, including failed and cancelled jobs.
struct Job {
    permit: Permit,
    ticket: std::sync::Weak<Ticket>,
    prepared: Arc<std::sync::atomic::AtomicU64>,
    decode: Box<dyn FnOnce(Board) -> Result<GhostBot> + Send>,
}
impl Job {
    fn run(self) {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        let Some(ticket) = self.ticket.upgrade() else {
            return;
        };
        let result = catch_unwind(AssertUnwindSafe(|| (self.decode)(ticket.board)))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("replay preparation panicked")));
        self.prepared.fetch_add(1, Ordering::Relaxed);
        drop(self.permit);
        let _ = ticket.prepared.set(result);
    }
}
static QUEUE: LazyLock<std::io::Result<SyncSender<Job>>> = LazyLock::new(|| {
    let (sender, jobs) = mpsc::sync_channel::<Job>(MAX_PENDING);
    std::thread::Builder::new()
        .name("carve-replay".into())
        .spawn(move || {
            for job in jobs {
                job.run()
            }
        })?;
    Ok(sender)
});

// Personal media never enters the database or the cross-account record pool.
// Its sealed bytes and decoded index are each shared once across all viewers.
enum Source {
    Archive(MediaId),
    Personal {
        record: Box<Record>,
        splits: Vec<Split>,
        ghost: Arc<[u8]>,
    },
}

impl Source {
    fn media(&self) -> Option<Media> {
        let Self::Personal {
            record,
            splits,
            ghost,
        } = self
        else {
            return None;
        };
        Some(Media::Record {
            record: record.as_ref().clone(),
            splits: splits.clone(),
            ghost: ghost.clone(),
            inputs: None,
        })
    }
}

pub(crate) struct Ticket {
    source: Source,
    board: Board,
    sent: AtomicBool,
    prepared: OnceLock<Result<GhostBot>>,
}

/// The source template never references its ticket. Each viewer keeps
/// the ticket alive and gets private cursor, preview and transport state.
#[derive(Clone)]
pub struct ReplayLoad(pub(super) Arc<Ticket>);

impl ReplayBank {
    /// An admitted media job can complete independently of the next simulation
    /// tick. A request still waiting for a permit needs another tick to progress.
    pub fn replay_in_flight(&self) -> bool {
        let pending = |load: &ReplayLoad| {
            load.0.sent.load(Ordering::Acquire) && load.0.prepared.get().is_none()
        };
        self.pending_replay
            .as_ref()
            .is_some_and(|p| p.jobs.iter().flatten().any(|j| pending(&j.load)))
    }
}

impl ReplayLoad {
    pub(crate) fn acquire(pool: &mut Pool, media: MediaId, board: Board) -> Result<Self> {
        // Board picks, typed commands and row actions decode the same
        // immutable record. Incident reviews remain isolated.
        let MediaId::Record(id) = media else {
            return Ok(Self::new(media, board));
        };
        pool.acquire(id, || Ok(Self::new(media, board).0)).map(Self)
    }

    pub(super) fn new(id: MediaId, board: Board) -> Self {
        Self::ticket(Source::Archive(id), board)
    }
    pub(crate) fn personal(tape: facts::FinishTape, name: &str) -> Self {
        let facts::FinishTape { run, splits, ghost } = tape;
        let record = Record {
            id: carve_db::RecordId(0),
            provenance: carve_db::Provenance::UnknownLegacy,
            name: name.into(),
            run,
        };
        Self::ticket(
            Source::Personal {
                record: Box::new(record),
                splits,
                ghost,
            },
            run.board,
        )
    }
    pub(crate) fn personal_run(&self) -> Option<Run> {
        match &self.0.source {
            Source::Personal { record, .. } => Some(record.run),
            Source::Archive(_) => None,
        }
    }
    fn ticket(source: Source, board: Board) -> Self {
        Self(Arc::new(Ticket {
            source,
            board,
            sent: AtomicBool::new(false),
            prepared: OnceLock::new(),
        }))
    }
    pub(crate) fn start(&self, shared: &Sources<'_>) -> Result<()> {
        let task = &self.0;
        if task.sent.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some(permit) = Permit::take() else {
            return Ok(());
        };
        let queue = QUEUE
            .as_ref()
            .map_err(|e| anyhow::anyhow!("replay worker: {e}"))?;
        let arena = shared.playback_map.clone().context("missing replay map")?;
        let rate = shared.rate;
        let initial_io = Box::new(shared.initial_io.clone());
        let signal = Arc::downgrade(task);
        let prepared = shared.prepared.clone();
        let reply = signal.clone();
        let done = move |media: Result<Media>| {
            let sent = queue.try_send(Job {
                permit,
                ticket: signal,
                prepared,
                decode: Box::new(move |board| {
                    GhostBot::from_archive(arena.as_ref().as_ref(), rate, board, media?, initial_io)
                }),
            });
            if sent.is_err()
                && let Some(task) = reply.upgrade()
            {
                let _ = task
                    .prepared
                    .set(Err(anyhow::anyhow!("replay worker stopped")));
            }
        };
        if let Source::Archive(id) = task.source {
            shared.media.request_media(Request {
                id,
                done: Box::new(done),
            })?;
        } else {
            done(task.source.media().context("missing personal ghost"));
        }
        task.sent.store(true, Ordering::Release);
        Ok(())
    }

    pub(super) fn ready(&self, s: &Ports<'_>) -> Result<bool> {
        if !s.sources.live {
            // Standalone offline tools and plugin unit tests have no server
            // thread or shared map. Use the same decoder synchronously.
            self.0.prepared.get_or_init(|| {
                let media = match self.0.source {
                    Source::Archive(id) => s.sources.media.read_media(id)?,
                    _ => self.0.source.media().context("missing personal ghost")?,
                };
                GhostBot::from_archive(
                    s.map,
                    s.sources.rate,
                    self.0.board,
                    media,
                    Box::new(s.sources.initial_io.clone()),
                )
            });
        } else {
            self.start(&s.sources)?;
        }
        Ok(self.0.prepared.get().is_some())
    }
    pub(super) fn viewer(&self) -> Result<GhostBot> {
        let template = self
            .0
            .prepared
            .get()
            .context("not ready")?
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut bot = template.clone();
        bot.source = Some(self.clone());
        Ok(bot)
    }
    pub(crate) fn prepared(&self, sources: &Sources<'_>) -> Result<Option<GhostBot>> {
        self.start(sources)?;
        let Some(_) = self.0.prepared.get() else {
            return Ok(None);
        };
        let bot = self.viewer()?;
        // A shared decoder can outlive a moderation or retention update.
        if matches!(self.0.source, Source::Archive(MediaId::Record(_))) {
            ensure!(
                sources.boards.retains_replay(&bot.record)?,
                "record unavailable"
            );
        }
        Ok(Some(bot))
    }
}

#[test]
fn panic_and_cancellation_settle_and_restore_replay_capacity() -> Result<()> {
    use carve_db::{MapId, RecordId};
    use carve_sim::{Style, TickRate};
    use std::time::{Duration, Instant};
    let board = Board {
        sim_version: Physics::BHOP.sim_version(),
        map: MapId(1),
        content: Default::default(),
        rules: [0; 32],
        track: 0,
        stage: 0,
        style: Style::Normal,
    };
    let ticket = || ReplayLoad::new(MediaId::Record(RecordId(1)), board);
    let queue = QUEUE.as_ref().map_err(|e| anyhow::anyhow!("{e}"))?;
    let count = Arc::new(std::sync::atomic::AtomicU64::default());
    let send = |load: &ReplayLoad,
                decode: Box<dyn FnOnce(Board) -> Result<GhostBot> + Send>|
     -> Result<()> {
        queue
            .try_send(Job {
                ticket: Arc::downgrade(&load.0),
                prepared: count.clone(),
                permit: Permit::take().context("permit")?,
                decode,
            })
            .map_err(|_| anyhow::anyhow!("worker queue"))
    };
    let (release, wait) = mpsc::sync_channel(1);
    let failed = ticket();
    let cancelled = ticket();
    let done = ticket();
    let final_job = ticket();
    let started = Instant::now();
    send(
        &failed,
        Box::new(move |_| {
            wait.recv_timeout(Duration::from_secs(3))?;
            panic!("forced replay worker panic")
        }),
    )?;
    send(
        &cancelled,
        Box::new(|_| panic!("cancelled job must not run")),
    )?;
    drop(cancelled);
    let decode = |board| -> Result<_> {
        let rate = TickRate::Hundred;
        let mut tape = ghost::Recorder::new(rate);
        for _ in 0..=100 {
            ensure!(tape.push(Frame::default()), "encode");
        }
        let replay = Ghost::open(tape.seal().context("tape")?.to_vec())?;
        let record = Record {
            id: RecordId(1),
            name: "test".into(),
            provenance: carve_db::Provenance::VerifiedCarve,
            run: Run {
                board,
                player: PlayerId(1),
                rate,
                ticks: 100,
                elapsed_ns: 1_000_000_000,
                jumps: 1,
                strafes: 1,
                sync: 0,
                finish_speed: None,
            },
        };
        GhostBot::prepare(record, replay, vec![], false, rate, 1, 0)
    };
    send(&done, Box::new(decode))?;
    send(&final_job, Box::new(decode))?;
    assert_eq!(IN_FLIGHT.load(Ordering::Acquire), MAX_PENDING);
    for _ in 0..500 {
        assert!(Permit::take().is_none());
    }
    release.send(())?;
    while final_job.0.prepared.get().is_none() {
        ensure!(started.elapsed() < Duration::from_secs(5), "stuck decoder");
        std::thread::yield_now();
    }
    assert!(
        failed
            .viewer()
            .is_err_and(|e| e.to_string().contains("panicked"))
    );
    assert_eq!(done.viewer()?.record.run.ticks, 100);
    assert_eq!(final_job.viewer()?.record.run.ticks, 100);
    assert_eq!(count.load(Ordering::Acquire), 3);
    assert_eq!(IN_FLIGHT.load(Ordering::Acquire), 0);
    println!(
        "replay jobs 4, forced panic 1, cancelled 1, successful decodes 2, saturated requests 500, remaining permits in use 0, elapsed_us={}",
        started.elapsed().as_micros()
    );
    Ok(())
}
