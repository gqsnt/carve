//! One FIFO for accounts, edits, commands and batched finishes. Blocking
//! operations are confined to construction, worker execution and teardown.
use super::*;
use anyhow::{Context, bail};
use projection::Live;
use std::sync::atomic::{AtomicUsize, Ordering};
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ticket(pub u64);
#[derive(Debug)]
pub struct RecordReply {
    pub ticket: Ticket,
    pub result: Reply,
}
pub type Reply = Result<Outcome, Arc<str>>;

pub(super) enum Work {
    Media(archive::Request),
    Mount(Revision),
    Account(AccountId, String, String),
    Tier(MapTier),
    Zones(Vec<Zone>),
    Moderate(Decision),
    Batch(Staged),
    Invalidate(RecordId, AccountId, String),
    Ghost(RecordId),
}
mod gate;
mod inbox;
mod service;
mod verify;
pub use gate::{RecordGate, Verifier};
use inbox::{Inbox, Mailbox, Next, ReceiverGuard};
pub use service::StorageService;
type Delivery = Arc<Mutex<Updates>>;
type Boot = Result<(MapId, Arc<Projection>)>;
enum Message {
    Resolve(Principal, SyncSender<Result<Admission>>),
    #[cfg(feature = "test-support")]
    Drain {
        ready: SyncSender<()>,
        release: Receiver<()>,
    },
    Open {
        id: u64,
        scratch: bool,
        name: String,
        directory: u32,
        results: Replies,
        output: Delivery,
        ready: SyncSender<Boot>,
    },
    Job(u64, Work),
    Close(u64),
}
struct Queue {
    mail: Mailbox,
    thread: Option<JoinHandle<()>>,
    buffers: Mutex<[Pool; 3]>,
    charged: Arc<AtomicUsize>,
    #[cfg(feature = "test-support")]
    counters: Arc<Counters>,
}
struct Endpoint {
    id: u64,
    scratch: bool,
    queue: Arc<Queue>,
}
impl Endpoint {
    fn send(&self, job: Work) -> Result<()> {
        ensure!(
            !self.scratch || matches!(job, Work::Media(_) | Work::Ghost(_)),
            "Scratch storage is read-only"
        );
        self.queue.send(Message::Job(self.id, job))
    }
}
impl Queue {
    fn send(&self, msg: Message) -> Result<()> {
        ensure!(
            Inbox::push(&self.mail, msg, false)?.is_none(),
            "storage queue full"
        );
        Ok(())
    }
    fn wait(&self, msg: Message) -> Result<()> {
        Inbox::push(&self.mail, msg, true)?;
        Ok(())
    }
}
impl Drop for Endpoint {
    fn drop(&mut self) {
        if self.id != 0 {
            let _ = self.queue.wait(Message::Close(self.id));
        }
    }
}
impl Drop for Queue {
    fn drop(&mut self) {
        Inbox::close(&self.mail);
        if self.thread.take().is_some_and(|t| t.join().is_err()) {
            eprintln!("storage worker stopped unexpectedly")
        }
    }
}

#[derive(Default)]
struct Updates {
    retired: Option<Arc<Projection>>,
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
    endpoint: Arc<Endpoint>,
    map: MapId,
    updates: Arc<Mutex<Updates>>,
    pub backend: &'static str,
}

impl Client {
    pub fn resolve(&self, p: Principal, tx: SyncSender<Result<Admission>>) -> Result<()> {
        ensure!(!self.scratch(), "Scratch storage is read-only");
        self.endpoint.queue.send(Message::Resolve(p, tx))
    }
    pub fn scratch(&self) -> bool {
        self.endpoint.scratch
    }
    pub fn flag(
        &self,
        actor: AccountId,
        kind: &'static str,
        tick: u32,
        data: incident::Clip<'_>,
    ) -> bool {
        if self.scratch() {
            return false;
        }
        let Some(mut evidence) = self
            .endpoint
            .queue
            .buffers
            .try_lock()
            .ok()
            .and_then(|pools| {
                pools
                    .iter()
                    .find_map(|pool| pool.lease(data.data.stream.len() + 12, &data.context))
            })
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
        self.endpoint.send(work).is_ok()
    }

    pub fn send(&self, job: Work) -> Result<()> {
        self.endpoint.send(job)
    }
    pub fn poll(
        &mut self,
        data: &mut Arc<Projection>,
        edited: &mut Option<Vec<Zone>>,
    ) -> Result<bool> {
        // Never block a tick, even during publication of a new snapshot.
        let (error, refresh) = match self.updates.try_lock() {
            Ok(mut updates) => {
                if let Some(view) = updates.next.take() {
                    if edited.as_ref() == view.zones.get(&self.map).map(Arc::as_ref) {
                        *edited = None
                    }
                    // The last strong reference to an old board is released
                    // by the worker, even if this was the last user of it.
                    debug_assert!(updates.retired.is_none());
                    updates.retired = Some(std::mem::replace(data, view));
                }
                (
                    updates.errors.pop_front(),
                    std::mem::take(&mut updates.refresh),
                )
            }
            Err(std::sync::TryLockError::WouldBlock) => return Ok(false),
            Err(_) => bail!("storage publication failed"),
        };
        if let Some(error) = error {
            *edited = None;
            bail!("storage failure  {error}")
        }
        Ok(refresh)
    }
}

/// Credits cover every stage from initial admission to consumption of the
/// durable receipt. Even a runner disconnect or a dropped world releases
/// them. The 4 KiB floor bounds small-job and channel metadata as well.
const FLOOR: usize = 4096;
struct Credit {
    ticket: Ticket,
    charged: Arc<AtomicUsize>,
    bytes: usize,
}
impl Drop for Credit {
    fn drop(&mut self) {
        self.charged.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}
type Replies = mpsc::Sender<(RecordReply, Credit)>;
#[derive(Default)]
pub struct Staged {
    rows: Vec<Submission>,
    credits: Vec<Credit>,
    atomic: bool,
}
impl Staged {
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}
pub struct BatchPort {
    endpoint: Arc<Endpoint>,
    // This channel always carries a non-cloneable permit. At most
    // BYTE_BUDGET/FLOOR results can exist across all worlds combined.
    rx: Receiver<(RecordReply, Credit)>,
}
impl BatchPort {
    pub const BYTE_BUDGET: usize = 256 * 1024 * 1024;
    pub fn charged(&self) -> usize {
        self.endpoint.queue.charged.load(Ordering::Relaxed)
    }
    pub fn admit(&self, staged: &mut Staged, mut v: Submission) -> Result<Ticket> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut current = NEXT.load(Ordering::Relaxed);
        let ticket = loop {
            let next = current.checked_add(1).context("record tickets exhausted")?;
            match NEXT.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(n) => break Ticket(n),
                Err(n) => current = n,
            }
        };
        v.ticket = ticket;
        for bytes in [&mut v.replay, &mut v.inputs].into_iter().flatten() {
            if bytes.capacity() > bytes.len().saturating_mul(2).max(FLOOR) {
                bytes.shrink_to_fit();
            }
        }
        let bytes = FLOOR
            + std::mem::size_of_val(v.splits.as_ref())
            + v.replay.as_ref().map_or(0, Vec::capacity)
            + v.inputs.as_ref().map_or(0, Vec::capacity);
        let charged = &self.endpoint.queue.charged;
        let mut current = charged.load(Ordering::Relaxed);
        loop {
            let next = current
                .checked_add(bytes)
                .filter(|n| *n <= Self::BYTE_BUDGET)
                .context("record byte budget exhausted, time not saved")?;
            match charged.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => break,
                Err(now) => current = now,
            }
        }
        staged.credits.push(Credit {
            ticket,
            charged: charged.clone(),
            bytes,
        });
        staged.rows.push(v);
        Ok(ticket)
    }
    /// A full FIFO returns ownership for retry next tick. Only an explicit
    /// teardown barrier may wait here.
    pub fn flush(&self, staged: &mut Staged, wait: bool) -> Result<bool> {
        if staged.is_empty() {
            return Ok(true);
        }
        let msg = Message::Job(self.endpoint.id, Work::Batch(std::mem::take(staged)));
        if let Some(Message::Job(_, Work::Batch(batch))) =
            Inbox::push(&self.endpoint.queue.mail, msg, wait)?
        {
            *staged = batch;
            return Ok(false);
        }
        Ok(true)
    }
    /// Direct callers request an atomic transaction. A server tick uses
    /// independently admitted finishes, divided into small transactions.
    pub fn dispatch(&self, batch: Vec<Submission>) -> Result<()> {
        ensure!(!batch.is_empty(), "empty batch");
        let mut staged = Staged {
            atomic: true,
            ..Staged::default()
        };
        for v in batch {
            self.admit(&mut staged, v)?;
        }
        ensure!(self.flush(&mut staged, false)?, "storage queue full");
        Ok(())
    }
    pub fn next(&self, wait: bool) -> Option<RecordReply> {
        let r = if wait {
            self.rx.recv().ok()
        } else {
            match self.rx.try_recv() {
                Ok(v) => Some(v),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => None,
            }
        };
        Some(r.map_or_else(
            || RecordReply {
                ticket: Ticket::default(),
                result: Err("storage stopped".into()),
            },
            |(v, _)| v,
        ))
    }
    /// For an independently injected writer with no read backend.
    pub fn isolated(mut backend: Box<dyn BatchWriter>) -> Result<Self> {
        let mail = Mailbox::default();
        let work = ReceiverGuard(mail.clone());
        let (results, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("carve-test-store".into())
            .spawn(move || {
                loop {
                    match Inbox::next(
                        &work.0,
                        Some(std::time::Instant::now() + std::time::Duration::from_secs(60)),
                    ) {
                        Next::Task(Message::Job(_, Work::Batch(batch))) => {
                            deliver(&results, batch.credits, backend.commit(&batch.rows))
                        }
                        Next::Closed => break,
                        _ => {}
                    }
                }
            })?;
        Ok(Self {
            endpoint: Arc::new(Endpoint {
                id: 0,
                scratch: false,
                queue: Arc::new(Queue {
                    mail,
                    thread: Some(thread),
                    buffers: Mutex::new(std::array::from_fn(|_| Pool::new(0, 0))),
                    charged: Arc::default(),
                    #[cfg(feature = "test-support")]
                    counters: Arc::default(),
                }),
            }),
            rx,
        })
    }
}
fn reply(tx: &Replies, permit: Credit, result: Reply) {
    let _ = tx.send((
        RecordReply {
            ticket: permit.ticket,
            result,
        },
        permit,
    ));
}
fn deliver(tx: &Replies, credits: Vec<Credit>, results: Result<Vec<Outcome>>) {
    match results.and_then(|rows| {
        ensure!(rows.len() == credits.len(), "wrong result count");
        Ok(rows)
    }) {
        Ok(rows) => {
            for (row, permit) in rows.into_iter().zip(credits) {
                reply(tx, permit, Ok(row));
            }
        }
        Err(e) => {
            let message: Arc<str> = format!("{e:#}").into();
            for permit in credits {
                reply(tx, permit, Err(message.clone()));
            }
        }
    }
}

fn publish(output: &Delivery, view: &Arc<Projection>, refresh: bool) {
    let (old, retired) = {
        let mut u = output.lock().unwrap_or_else(|e| e.into_inner());
        u.refresh |= refresh;
        (u.next.replace(view.clone()), u.retired.take())
    };
    drop((old, retired));
}
fn failed(output: &Delivery, error: String) {
    let mut u = output.lock().unwrap_or_else(|e| e.into_inner());
    if u.errors.len() == DEPTH {
        u.errors.pop_front();
    }
    u.errors.push_back(error);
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
    // Amortize SQLite WAL FULL sync over one small group. Networked
    // transactions have a separate lock hold budget.
    const TRANSACTION_ROWS: usize = 32;
    fn media(&mut self, id: archive::MediaId) -> Result<archive::Media>;
    fn mount(&mut self, revision: Revision) -> Result<()>;
    fn moderate(&mut self, d: Decision) -> Result<()>;
    fn unmount(&mut self, content: ContentIdentity);
    fn map(&mut self, name: &str, directory: u32) -> Result<MapId>;
    fn existing_map(&mut self, name: &str, directory: u32) -> Result<Option<MapId>>;
    fn cursor(&mut self) -> Result<i64>;
    fn changes(&mut self, cursor: i64, force: bool) -> Result<Vec<(i32, i64, i64)>>;
    fn refresh(&mut self, p: &mut Projection, scope: Refresh) -> Result<()>;
    fn resolve(&mut self, p: &Principal) -> Result<(AccountId, Access)>;
    fn account(&mut self, id: AccountId, provider: &str, name: &str) -> Result<()>;
    fn set_tier(&mut self, map: MapId, tier: MapTier) -> Result<()>;
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()>;
    fn invalidate(&mut self, id: RecordId, actor: AccountId, reason: &str) -> Result<()>;
    fn replay(&mut self, id: RecordId) -> Result<Vec<u8>>;
    fn commit(&mut self, batch: &[Submission], gate: RecordGate<'_>) -> Result<Vec<Outcome>>;
    fn interval(&self) -> std::time::Duration {
        std::time::Duration::from_millis(100)
    }
}
impl Backend for Box<dyn Storage> {
    fn media(&mut self, id: archive::MediaId) -> Result<archive::Media> {
        self.as_ref().read_media(id)
    }
    fn unmount(&mut self, content: ContentIdentity) {
        self.as_mut().unmount(content)
    }
    fn existing_map(&mut self, name: &str, directory: u32) -> Result<Option<MapId>> {
        self.as_mut().existing_map(name, directory)
    }
    fn map(&mut self, name: &str, directory: u32) -> Result<MapId> {
        self.as_mut().map(name, directory)
    }
    fn cursor(&mut self) -> Result<i64> {
        self.as_ref().cursor()
    }
    fn changes(&mut self, cursor: i64, _force: bool) -> Result<Vec<(i32, i64, i64)>> {
        self.as_mut().changes(cursor)
    }
    fn refresh(&mut self, p: &mut Projection, scope: Refresh) -> Result<()> {
        self.as_mut().refresh(p, scope)
    }
    fn mount(&mut self, revision: Revision) -> Result<()> {
        self.as_mut().mount(revision)
    }
    fn moderate(&mut self, d: Decision) -> Result<()> {
        self.as_mut().moderate(d)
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
    fn replay(&mut self, id: RecordId) -> Result<Vec<u8>> {
        self.as_ref().replay(id)
    }
    fn commit(&mut self, batch: &[Submission], gate: RecordGate<'_>) -> Result<Vec<Outcome>> {
        self.as_mut().commit_checked(batch, gate)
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
        live.history = live
            .data
            .boards
            .values()
            .flat_map(|t| t.rows.iter().cloned())
            .collect();
        return Ok(Box::new(live));
    }
    StorageService::launch(backend, lag, move || Ok(db))?.world(name, directory)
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

#[cfg(feature = "test-support")]
#[derive(Default)]
pub struct Counters {
    pub score_queries: std::sync::atomic::AtomicU64,
    pub full_loads: std::sync::atomic::AtomicU64,
    pub policy_reads: std::sync::atomic::AtomicU64,
    pub published: std::sync::atomic::AtomicI64,
    pub fail_next_policy_read: std::sync::atomic::AtomicBool,
    pub injected: std::sync::atomic::AtomicU64,
}
