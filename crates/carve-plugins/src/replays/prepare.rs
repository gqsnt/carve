//! SQLite/PG fetch the record on their normal worker. One bounded
//! decoder shared by all maps does the CPU work, so neither the Hub
//! clock nor a durable transaction waits for a long tape. There is one
//! request per record, including during the cold load.
use super::*;
use carve_db::archive::{MediaId, Request};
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

pub(super) struct Ticket {
    id: MediaId,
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
    pub(super) fn new(id: MediaId, board: Board) -> Self {
        Self(Arc::new(Ticket {
            id,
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
        shared.db.request_media(Request {
            id: task.id,
            done: Box::new(move |media| {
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
            }),
        })?;
        task.sent.store(true, Ordering::Release);
        Ok(())
    }

    pub(super) fn ready(&self, s: &Services<'_>) -> Result<bool> {
        if !s.shared.db.live() {
            // Standalone offline tools and plugin unit tests have no server
            // thread or shared map. Use the same decoder synchronously.
            self.0.prepared.get_or_init(|| {
                let media = s.shared.db.read_media(self.0.id)?;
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
        self.0.prepared.get().map(|_| self.viewer()).transpose()
    }
}

impl Host {
    pub fn set_playback_map(&mut self, map: SharedMap) {
        self.shared.playback_map = Some(map);
    }
    pub fn archive(&self, board: Board, media: MediaId) -> Result<ReplayLoad> {
        let job = ReplayLoad::new(media, board);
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
