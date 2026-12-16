//! One FIFO for accounts, edits, commands and batched finishes. Blocking
//! operations are confined to construction, worker execution and teardown.
use super::*;
use anyhow::{Context, bail};
use projection::Live;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread::{self, JoinHandle},
};
// A full 512-runner world can enqueue every account before the first
// worker turn, or finish a stage and the main course on one tick.
const DEPTH: usize = 1024;
pub type Reply = Result<Outcome, Arc<str>>;

pub(super) enum Work {
    Media(archive::Request),
    Resolve(Principal, SyncSender<Result<Admission>>),
    Mount(Revision),
    Account(AccountId, String, String),
    Tier(MapTier),
    Zones(Vec<Zone>),
    Moderate(Decision),
    Batch(Vec<Submission>),
    Invalidate(RecordId, AccountId, String),
    Ghost(RecordId),
    Timeline(RecordId),
}
struct Queue {
    tx: Option<SyncSender<Work>>,
    thread: Option<JoinHandle<()>>,
}
impl Queue {
    fn send(&self, job: Work) -> Result<()> {
        self.tx
            .as_ref()
            .context("storage stopped")?
            .try_send(job)
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => anyhow::anyhow!("storage queue full"),
                mpsc::TrySendError::Disconnected(_) => anyhow::anyhow!("storage worker stopped"),
            })
    }
}
impl Drop for Queue {
    fn drop(&mut self) {
        self.tx.take();
        if self.thread.take().is_some_and(|t| t.join().is_err()) {
            eprintln!("storage worker stopped unexpectedly")
        }
    }
}

#[derive(Default)]
struct Updates {
    refresh: bool,
    next: Option<Arc<Projection>>,
    errors: VecDeque<String>,
}
// Reserve scratch capacity for concurrent flags once per worker. Sparse
// anchors normally fit in a small lease. Bursty restarts may need more.
struct Pool {
    recycle: SyncSender<Vec<u8>>,
    available: Receiver<Vec<u8>>,
    capacity: usize,
}
impl Pool {
    fn new(n: usize, capacity: usize) -> Self {
        let (recycle, available) = mpsc::sync_channel(n);
        for _ in 0..n {
            let _ = recycle.try_send(Vec::with_capacity(capacity));
        }
        Self {
            recycle,
            available,
            capacity,
        }
    }
    fn lease(&self, len: usize, ctx: &incident::ContextData) -> Option<admin::Evidence> {
        if len > self.capacity {
            return None;
        }
        Some(admin::Evidence {
            context: ctx.clone(),
            bytes: self.available.try_recv().ok()?,
            recycle: Some(self.recycle.clone()),
        })
    }
}
pub(super) struct Client {
    buffers: [Pool; 2],
    queue: Arc<Queue>,
    updates: Arc<Mutex<Updates>>,
    pub backend: &'static str,
}

impl Client {
    pub fn flag(
        &self,
        actor: AccountId,
        kind: &'static str,
        tick: u32,
        data: incident::Clip<'_>,
    ) -> bool {
        let Some(mut evidence) = self
            .buffers
            .iter()
            .find_map(|pool| pool.lease(data.data.stream.len() + 12, &data.context))
        else {
            return false;
        };
        data.data.write(&mut evidence.bytes);
        let work = Work::Moderate(Decision {
            actor,
            reason: String::new(),
            action: Action::Flag {
                tick,
                kind,
                evidence,
            },
        });
        self.queue
            .tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(work).is_ok())
    }

    pub fn send(&self, job: Work) -> Result<()> {
        self.queue.send(job)
    }
    pub fn poll(
        &mut self,
        data: &mut Arc<Projection>,
        edited: &mut Option<Vec<Zone>>,
    ) -> Result<bool> {
        // Never block a tick, even during publication of a new snapshot.
        let (next, error, refresh) = match self.updates.try_lock() {
            Ok(mut updates) => (
                updates.next.take(),
                updates.errors.pop_front(),
                std::mem::take(&mut updates.refresh),
            ),
            Err(std::sync::TryLockError::WouldBlock) => return Ok(false),
            Err(_) => bail!("storage publication failed"),
        };
        if let Some(view) = next {
            if edited.as_ref() == Some(&view.zones) {
                *edited = None
            }
            *data = view;
        }
        if let Some(error) = error {
            *edited = None;
            bail!("storage failure  {error}")
        }
        Ok(refresh)
    }
}

/// The host bounds all accepted but undelivered submissions by CAPACITY.
/// A worker can always publish every outstanding receipt on shutdown.
pub struct BatchPort {
    queue: Arc<Queue>,
    rx: Receiver<Reply>,
}
impl BatchPort {
    pub const CAPACITY: usize = DEPTH;
    pub fn dispatch(&self, batch: Vec<Submission>) -> Result<()> {
        ensure!(
            !batch.is_empty() && batch.len() <= Self::CAPACITY,
            "invalid batch length"
        );
        self.queue.send(Work::Batch(batch))
    }
    pub fn next(&self, wait: bool) -> Option<Reply> {
        let r = if wait {
            self.rx.recv().ok()
        } else {
            match self.rx.try_recv() {
                Ok(v) => Some(v),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => None,
            }
        };
        Some(r.unwrap_or_else(|| Err("storage stopped".into())))
    }
    /// For an independently injected writer with no read backend.
    pub fn isolated(mut backend: Box<dyn BatchWriter>) -> Result<Self> {
        let (tx, work) = mpsc::sync_channel(DEPTH);
        let (results, rx) = mpsc::sync_channel(DEPTH);
        let thread = thread::Builder::new()
            .name("carve-test-store".into())
            .spawn(move || {
                for job in work {
                    if let Work::Batch(batch) = job {
                        deliver(&results, batch.len(), backend.commit(&batch));
                    }
                }
            })?;
        Ok(Self {
            queue: Arc::new(Queue {
                tx: Some(tx),
                thread: Some(thread),
            }),
            rx,
        })
    }
}
fn deliver(tx: &SyncSender<Reply>, count: usize, replies: Result<Vec<Outcome>>) {
    match replies.and_then(|v| {
        ensure!(v.len() == count, "wrong result count");
        Ok(v)
    }) {
        Ok(values) => {
            for v in values {
                let _ = tx.send(Ok(v));
            }
        }
        Err(e) => {
            let reason: Arc<str> = format!("{e:#}").into();
            for _ in 0..count {
                let _ = tx.send(Err(reason.clone()));
            }
        }
    }
}

fn publish(updates: &Mutex<Updates>, view: Option<Arc<Projection>>, err: Option<anyhow::Error>) {
    let error = err.map(|e| format!("{e:#}"));
    if let Ok(mut u) = updates.lock() {
        if view.is_some() {
            u.next = view;
        }
        if let Some(e) = error {
            if u.errors.len() == DEPTH {
                u.errors.pop_front();
            }
            u.errors.push_back(e)
        }
    }
}

fn publish_refresh(output: &Mutex<Updates>, view: &Arc<Projection>) {
    if let Ok(mut u) = output.lock() {
        u.refresh = true;
        u.next = Some(view.clone());
    }
}

pub fn serve(db: Box<dyn Storage>, name: &str, directory: u32) -> Result<Box<dyn Storage>> {
    if db.live() {
        return Ok(db);
    }
    start(db, name, directory, std::time::Duration::ZERO)
}
// The backend owns the connection. Networked implementations are created
// and dropped inside this thread, including all of their runtime resources.
pub(crate) trait Backend: Send + 'static {
    fn media(&mut self, id: archive::MediaId) -> Result<archive::Media>;
    fn mount(&mut self, revision: Revision) -> Result<()>;
    fn moderate(&mut self, d: Decision) -> Result<()>;
    fn project(&mut self, map: MapId) -> Result<Projection>;
    fn resolve(&mut self, p: &Principal) -> Result<(AccountId, Access)>;
    fn account(&mut self, id: AccountId, provider: &str, name: &str) -> Result<()>;
    fn set_tier(&mut self, map: MapId, tier: MapTier) -> Result<()>;
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()>;
    fn invalidate(&mut self, id: RecordId, actor: AccountId, reason: &str) -> Result<()>;
    fn replay(&mut self, id: RecordId) -> Result<Vec<u8>>;
    fn timeline(&mut self, id: RecordId) -> Option<Arc<[u8]>>;
    fn commit(&mut self, batch: &[Submission]) -> Result<Vec<Outcome>>;
    fn interval(&self) -> Option<std::time::Duration> {
        None
    }
    fn changed(&mut self) -> Result<bool> {
        Ok(false)
    }
}
impl Backend for Box<dyn Storage> {
    fn media(&mut self, id: archive::MediaId) -> Result<archive::Media> {
        self.as_ref().read_media(id)
    }
    fn interval(&self) -> Option<std::time::Duration> {
        self.shared_policy()
            .then_some(std::time::Duration::from_millis(100))
    }
    fn changed(&mut self) -> Result<bool> {
        self.policy_changed()
    }
    fn mount(&mut self, revision: Revision) -> Result<()> {
        self.as_mut().mount(revision)
    }
    fn moderate(&mut self, d: Decision) -> Result<()> {
        self.as_mut().moderate(d)
    }
    fn project(&mut self, map: MapId) -> Result<Projection> {
        self.as_mut().project(map)
    }
    fn resolve(&mut self, p: &Principal) -> Result<(AccountId, Access)> {
        self.as_mut().resolve(p)
    }
    fn account(&mut self, id: AccountId, provider: &str, name: &str) -> Result<()> {
        self.as_mut().account(id, provider, name)
    }
    fn set_tier(&mut self, map: MapId, tier: MapTier) -> Result<()> {
        self.as_mut().set_tier(map, tier)
    }
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()> {
        self.as_mut().replace_zones(map, zones)
    }
    fn invalidate(&mut self, id: RecordId, actor: AccountId, reason: &str) -> Result<()> {
        self.as_mut().invalidate(id, actor, reason)
    }
    fn timeline(&mut self, id: RecordId) -> Option<Arc<[u8]>> {
        self.as_ref().timeline(id, false)
    }
    fn replay(&mut self, id: RecordId) -> Result<Vec<u8>> {
        self.as_ref().replay(id)
    }
    fn commit(&mut self, batch: &[Submission]) -> Result<Vec<Outcome>> {
        self.as_mut().commit(batch)
    }
}
fn live(map: MapId, data: Arc<Projection>) -> Live {
    Live {
        worker: None,
        data,
        map,
        port: None,
        names: Default::default(),
        zone_edit: None,
        directory: Default::default(),
        history: vec![],
        dirty: false,
    }
}
fn start(
    mut db: Box<dyn Storage>,
    name: &str,
    directory: u32,
    lag: std::time::Duration,
) -> Result<Box<dyn Storage>> {
    let backend = db.backend();
    if backend == "volatile" && lag.is_zero() {
        let map = db.map(name, directory)?;
        let mut live = live(map, Arc::new(db.project(map)?));
        live.history = live.data.boards.values().flatten().cloned().collect();
        return Ok(Box::new(live));
    }
    let name = name.to_owned();
    launch(backend, lag, move || {
        let map = db.map(&name, directory)?;
        Ok((db, map))
    })
}

pub(crate) fn launch<D: Backend>(
    backend: &'static str,
    lag: std::time::Duration,
    init: impl FnOnce() -> Result<(D, MapId)> + Send + 'static,
) -> Result<Box<dyn Storage>> {
    use std::time::Instant;
    let (ready, boot) = mpsc::sync_channel(1);
    let (tx, work) = mpsc::sync_channel(DEPTH);
    let (results, rx) = mpsc::sync_channel(DEPTH);
    let updates = Arc::new(Mutex::new(Updates::default()));
    let output = updates.clone();
    let thread = thread::Builder::new()
        .name("carve-storage".into())
        .spawn(move || {
            let (mut db, map, mut view) = match init().and_then(|(mut db, map)| {
                let view = Arc::new(db.project(map)?);
                Ok((db, map, view))
            }) {
                Ok(started) => started,
                Err(e) => {
                    let _ = ready.send(Err(e));
                    return;
                }
            };
            if ready.send(Ok((map, view.clone()))).is_err() {
                return;
            }
            let mut due = Instant::now();
            let mut warn = due;
            loop {
                let job = if let Some(period) = db.interval() {
                    if Instant::now() >= due {
                        let refreshed = db.changed().and_then(|changed| {
                            if !changed {
                                return Ok(());
                            }
                            view = Arc::new(db.project(map)?);
                            publish_refresh(&output, &view);
                            Ok(())
                        });
                        if let Err(e) = refreshed
                            && Instant::now() >= warn
                        {
                            warn = Instant::now() + std::time::Duration::from_secs(5);
                            publish(&output, None, Some(e));
                        }
                        due = Instant::now() + period;
                    }
                    match work.recv_timeout(due.saturating_duration_since(Instant::now())) {
                        Ok(job) => job,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    }
                } else {
                    let Ok(job) = work.recv() else {
                        break;
                    };
                    job
                };
                if !lag.is_zero() {
                    thread::sleep(lag);
                }
                let result = (|| -> Result<()> {
                    match job {
                        Work::Media(r) => {
                            (r.done)(db.media(r.id));
                            return Ok(());
                        }
                        Work::Resolve(p, reply) => {
                            let answer = db.resolve(&p).map(|(id, access)| {
                                if view.access != access {
                                    Arc::make_mut(&mut view).access = access.clone();
                                    publish(&output, Some(view.clone()), None);
                                }
                                Admission {
                                    id,
                                    access: Arc::new(access),
                                }
                            });
                            let _ = reply.try_send(answer);
                            return Ok(());
                        }
                        Work::Mount(revision) => db.mount(revision)?,
                        Work::Account(id, provider, name) => {
                            db.account(id, &provider, &name)?;
                            let p = Arc::make_mut(&mut view);
                            for r in p
                                .boards
                                .values_mut()
                                .flatten()
                                .filter(|r| r.run.player == id)
                            {
                                r.name.clone_from(&name)
                            }
                            p.identities.insert(id, (provider, name));
                        }
                        Work::Tier(tier) => {
                            db.set_tier(map, tier.clone())?;
                            Arc::make_mut(&mut view).tier = Some(tier);
                        }
                        Work::Zones(zones) => {
                            db.replace_zones(map, &zones)?;
                            Arc::make_mut(&mut view).zones = zones;
                        }
                        Work::Moderate(d) => {
                            let refresh = matches!(
                                d.action,
                                Action::Ban { .. }
                                    | Action::Unban { .. }
                                    | Action::Mute { .. }
                                    | Action::Edit { .. }
                                    | Action::Tier { .. }
                            );
                            db.moderate(d)?;
                            if refresh {
                                view = Arc::new(db.project(map)?);
                                publish_refresh(&output, &view);
                            }
                            return Ok(());
                        }
                        Work::Invalidate(id, actor, reason) => {
                            db.invalidate(id, actor, &reason)?;
                            view = Arc::new(db.project(map)?);
                            publish_refresh(&output, &view);
                            return Ok(());
                        }
                        Work::Timeline(id) => {
                            let data = db.timeline(id).unwrap_or_default();
                            let cache = &mut Arc::make_mut(&mut view).captures;
                            cache.retain(|(old, _)| *old != id);
                            cache.push_back((id, data));
                            while cache.len() > 8
                                || (cache.len() > 1
                                    && cache.iter().map(|(_, b)| b.len()).sum::<usize>()
                                        > 8 * 1024 * 1024)
                            {
                                cache.pop_front();
                            }
                        }
                        Work::Ghost(id) => {
                            let g = db.replay(id);
                            Arc::make_mut(&mut view).remember(id, g.unwrap_or_default());
                        }
                        Work::Batch(batch) => {
                            let n = batch.len();
                            let result = db.commit(&batch);
                            drop(batch);
                            if result.is_ok() {
                                match db.project(map) {
                                    Ok(data) => {
                                        view = Arc::new(data);
                                        if db.interval().is_some() {
                                            publish_refresh(&output, &view);
                                        } else {
                                            publish(&output, Some(view.clone()), None);
                                        }
                                    }
                                    Err(e) => publish(&output, None, Some(e)),
                                }
                            }
                            deliver(&results, n, result);
                            return Ok(());
                        }
                    }
                    publish(&output, Some(view.clone()), None);
                    Ok(())
                })();
                if let Err(e) = result {
                    publish(&output, None, Some(e))
                }
            }
        })?;
    let (map, data) = boot.recv().context("storage failed to initialize")??;
    let mut live = live(map, data);
    let queue = Arc::new(Queue {
        tx: Some(tx),
        thread: Some(thread),
    });
    live.port = Some(BatchPort {
        queue: queue.clone(),
        rx,
    });
    live.worker = Some(Client {
        buffers: [
            Pool::new(32, 256 * 1024),
            Pool::new(2, 8 * 1024 * 1024 + 12),
        ],
        queue,
        updates,
        backend,
    });
    Ok(Box::new(live))
}

#[cfg(feature = "test-support")]
pub fn delayed(
    db: Box<dyn Storage>,
    name: &str,
    directory: u32,
    latency: std::time::Duration,
) -> Result<Box<dyn Storage>> {
    start(db, name, directory, latency)
}
