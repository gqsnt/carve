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
        let n = IN_FLIGHT.fetch_add(1, Ordering::AcqRel);
        let permit = Self;
        (n < MAX_PENDING).then_some(permit)
    }
}
impl Drop for Permit {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::Release);
    }
}
type Job = Box<dyn FnOnce() + Send>;
static QUEUE: LazyLock<std::io::Result<SyncSender<Job>>> = LazyLock::new(|| {
    let (sender, jobs) = mpsc::sync_channel::<Job>(MAX_PENDING);
    std::thread::Builder::new()
        .name("carve-replay".into())
        .spawn(move || {
            for job in jobs {
                job()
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

impl Runner {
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
    pub(super) fn acquire(shared: &mut Shared, media: MediaId, board: Board) -> Result<Self> {
        // Board picks, typed commands and row actions decode the same
        // immutable record. Incident reviews remain isolated.
        let MediaId::Record(id) = media else {
            return Ok(Self::new(media, board));
        };
        shared
            .replays
            .acquire(id, || Ok(Self::new(media, board).0))
            .map(Self)
    }

    pub(super) fn new(id: MediaId, board: Board) -> Self {
        Self::ticket(Source::Archive(id), board)
    }
    pub(crate) fn personal(run: Run, name: &str, splits: &[Split], data: &[u8]) -> Self {
        let record = Record {
            id: carve_db::RecordId(0),
            provenance: carve_db::Provenance::UnknownLegacy,
            name: name.into(),
            run,
        };
        Self::ticket(
            Source::Personal {
                record: Box::new(record),
                splits: splits.into(),
                ghost: data.into(),
            },
            run.board,
        )
    }
    pub(super) fn personal_run(&self) -> Option<Run> {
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
    fn start(&self, shared: &Shared) -> Result<()> {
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
        let rate = shared.cfg.rate;
        let initial_io = Box::new(shared.initial_io.clone());
        let signal = Arc::downgrade(task);
        let prepared = shared.prepared.clone();
        let reply = signal.clone();
        let done = move |media: Result<Media>| {
            let sent = queue.try_send(Box::new(move || {
                let _permit = permit;
                if let Some(task) = signal.upgrade() {
                    let bot = media.and_then(|m| {
                        GhostBot::from_archive(
                            arena.as_ref().as_ref(),
                            rate,
                            task.board,
                            m,
                            initial_io,
                        )
                    });
                    prepared.fetch_add(1, Ordering::Relaxed);
                    let _ = task.prepared.set(bot);
                }
            }));
            if sent.is_err()
                && let Some(task) = reply.upgrade()
            {
                let _ = task
                    .prepared
                    .set(Err(anyhow::anyhow!("replay worker stopped")));
            }
        };
        if let Source::Archive(id) = task.source {
            shared.db.request_media(Request {
                id,
                done: Box::new(done),
            })?;
        } else {
            done(task.source.media().context("missing personal ghost"));
        }
        task.sent.store(true, Ordering::Release);
        Ok(())
    }

    pub(super) fn ready(&self, s: &Services<'_>) -> Result<bool> {
        if !s.shared.db.live() {
            // Standalone offline tools and plugin unit tests have no server
            // thread or shared map. Use the same decoder synchronously.
            self.0.prepared.get_or_init(|| {
                let media = match self.0.source {
                    Source::Archive(id) => s.shared.db.read_media(id)?,
                    _ => self.0.source.media().context("missing personal ghost")?,
                };
                GhostBot::from_archive(
                    s.map,
                    s.physics().rate,
                    self.0.board,
                    media,
                    Box::new(s.initial_io()),
                )
            });
        } else {
            self.start(s.shared)?;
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
    pub fn poll(&self, host: &Host) -> Result<Option<GhostBot>> {
        self.start(&host.shared)?;
        let Some(_) = self.0.prepared.get() else {
            return Ok(None);
        };
        let bot = self.viewer()?;
        // A shared decoder can outlive a moderation or retention update.
        if matches!(self.0.source, Source::Archive(MediaId::Record(_))) {
            ensure!(
                host.boards().retains_replay(&bot.record)?,
                "record unavailable"
            );
        }
        Ok(Some(bot))
    }
}

impl Host {
    pub fn set_playback_map(&mut self, map: SharedMap) {
        self.shared.playback_map = Some(map);
    }
    pub fn archive(&mut self, board: Board, media: MediaId) -> Result<ReplayLoad> {
        let job = ReplayLoad::acquire(&mut self.shared, media, board)?;
        job.start(&self.shared)?;
        Ok(job)
    }
    pub fn replay_counts(&self) -> (u64, u64) {
        (
            self.shared.prepared.load(Ordering::Relaxed),
            self.shared.seeks,
        )
    }
}
