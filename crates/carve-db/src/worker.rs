//! One FIFO for accounts, edits, commands and batched finishes. Blocking
//! operations are confined to construction, worker execution and teardown.
use super::*;
use anyhow::{Context, bail};
use projection::Live;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread::{self, JoinHandle},
};

const WAIT: Duration = Duration::from_secs(30);

pub(super) fn bounded_join(handle: JoinHandle<()>) {
    let end = std::time::Instant::now() + WAIT;
    while !handle.is_finished() {
        if std::time::Instant::now() >= end {
            eprintln!(
                "{} teardown timeout",
                handle.thread().name().unwrap_or("worker")
            );
            return;
        }
        thread::sleep(Duration::from_millis(1));
    }
    if handle.join().is_err() {
        eprintln!("worker stopped unexpectedly");
    }
}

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
pub type Reply = Result<Outcome, RecordFailure>;

/// Rejected attempts are final decisions. Only infrastructure failures
/// indicate that storage could not process a finish during shutdown.
#[derive(Debug, Clone)]
pub enum RecordFailure {
    Rejected(Arc<str>),
    Storage(Arc<str>),
}
impl std::ops::Deref for RecordFailure {
    type Target = str;
    fn deref(&self) -> &str {
        match self {
            Self::Rejected(reason) | Self::Storage(reason) => reason,
        }
    }
}
impl std::fmt::Display for RecordFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self)
    }
}
impl std::error::Error for RecordFailure {}
impl From<anyhow::Error> for RecordFailure {
    fn from(error: anyhow::Error) -> Self {
        let message = format!("{error:#}").into();
        if error.is::<gate::Rejected>() {
            Self::Rejected(message)
        } else {
            Self::Storage(message)
        }
    }
}

pub(super) enum Work {
    Media(archive::Request),
    Mount(Revision),
    Unmount(ContentIdentity),
    Account(AccountId, String, String),
    Tier(MapTier),
    Zones(u64, Vec<Zone>),
    Moderate(u64, Decision),
    Batch(Staged),
    Review(RecordId, AccountId, authority::Eligibility, String),
    Ghost(RecordId),
}
mod gate;
mod inbox;
mod service;
mod verify;
pub use gate::{RecordGate, Verifier};
use inbox::{Inbox, Mailbox, Next, ReceiverGuard};
pub use service::StorageService;
pub use verify::{
    Limits, MAX_RANKED_TICKS, ProofPin, ProofReport, Recheck, UnsupportedProof, VerifyScope,
};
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
        gameplay: Option<Hash>,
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
    charged: Arc<AtomicUsize>,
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
        if let Some(t) = self.thread.take() {
            bounded_join(t);
        }
    }
}

#[derive(Default)]
struct Updates {
    retired: Option<Arc<Projection>>,
    revisions: Revisions,
    done_edit: u64,
    next: Option<Arc<Projection>>,
    errors: VecDeque<String>,
}
pub(super) struct Client {
    endpoint: Arc<Endpoint>,
    updates: Arc<Mutex<Updates>>,
    pub backend: Durability,
}

impl Client {
    pub fn resolve(&self, p: Principal, tx: SyncSender<Result<Admission>>) -> Result<()> {
        ensure!(!self.scratch(), "Scratch storage is read-only");
        self.endpoint.queue.send(Message::Resolve(p, tx))
    }
    pub fn is_alive(&self) -> bool {
        self.endpoint.queue.counters.alive.load(Ordering::Acquire)
    }
    pub fn scratch(&self) -> bool {
        self.endpoint.scratch
    }
    pub fn send(&self, job: Work) -> Result<()> {
        self.endpoint.send(job)
    }
    pub fn poll(
        &mut self,
        data: &mut Arc<Projection>,
        edited: &mut Option<(u64, Vec<Zone>)>,
    ) -> Result<Revisions> {
        // Never block a tick, even during publication of a new snapshot.
        let (error, mut revisions) = match self.updates.try_lock() {
            Ok(mut updates) => {
                if let Some(view) = updates.next.take() {
                    // The last strong reference to an old board is released
                    // by the worker, even if this was the last user of it.
                    debug_assert!(updates.retired.is_none());
                    updates.retired = Some(std::mem::replace(data, view));
                }
                if edited
                    .as_ref()
                    .is_some_and(|(seq, _)| updates.done_edit >= *seq)
                {
                    *edited = None;
                }
                (
                    updates.errors.pop_front(),
                    std::mem::take(&mut updates.revisions),
                )
            }
            Err(std::sync::TryLockError::WouldBlock) => return Ok(Revisions::default()),
            Err(_) => bail!("storage publication failed"),
        };
        if let Some(error) = error {
            bail!("storage failure  {error}")
        }
        revisions.through = data.epoch;
        Ok(revisions)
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
            match self.rx.recv_timeout(WAIT) {
                Ok(v) => Some(v),
                Err(mpsc::RecvTimeoutError::Disconnected) => None,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Some(RecordReply {
                        ticket: Ticket::default(),
                        result: Err(RecordFailure::Storage("storage receipt timeout".into())),
                    });
                }
            }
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
                result: Err(RecordFailure::Storage("storage stopped".into())),
            },
            |(v, _)| v,
        ))
    }
    /// For an independently injected writer with no read backend.
    pub fn isolated(mut backend: Box<dyn BatchWriter>) -> Result<Self> {
        let mail = Mailbox::default();
        let work = ReceiverGuard::new(mail.clone());
        let counters = work.1.clone();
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
                    charged: Arc::default(),
                    counters,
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
            let message = RecordFailure::from(e);
            for permit in credits {
                reply(tx, permit, Err(message.clone()));
            }
        }
    }
}

fn publish(output: &Delivery, view: &Arc<Projection>, policy: bool) {
    let changes = Revisions::access(policy);
    publish_ack(output, view, &changes, None, 0);
}
fn publish_ack(
    output: &Delivery,
    view: &Arc<Projection>,
    global: &Revisions,
    local: Option<&Revisions>,
    done_edit: u64,
) {
    let (old, retired) = {
        let mut u = output.lock().unwrap_or_else(|e| e.into_inner());
        u.revisions.merge(global);
        if let Some(local) = local {
            u.revisions.merge(local);
        }
        u.done_edit = u.done_edit.max(done_edit);
        (u.next.replace(view.clone()), u.retired.take())
    };
    drop((old, retired));
}
fn ack_edit(output: &Delivery, done_edit: u64) {
    let mut u = output.lock().unwrap_or_else(|e| e.into_inner());
    u.done_edit = u.done_edit.max(done_edit);
}
fn failed(output: &Delivery, error: String) {
    failed_ack(output, error, 0);
}
fn failed_ack(output: &Delivery, error: String, done_edit: u64) {
    let mut u = output.lock().unwrap_or_else(|e| e.into_inner());
    u.done_edit = u.done_edit.max(done_edit);
    if u.errors.len() == DEPTH {
        u.errors.pop_front();
    }
    u.errors.push_back(error);
}

pub fn serve(db: Box<dyn Store>, name: &str, directory: u32) -> Result<Box<dyn Store>> {
    if db.live() {
        return Ok(db);
    }
    start(db, name, directory, None, std::time::Duration::ZERO)
}
pub fn serve_gameplay(
    db: Box<dyn Store>,
    name: &str,
    directory: u32,
    gameplay: Hash,
) -> Result<Box<dyn Store>> {
    if db.live() {
        return Ok(db);
    }
    start(
        db,
        name,
        directory,
        Some(gameplay),
        std::time::Duration::ZERO,
    )
}
// The backend owns the connection. Networked implementations are created
// and dropped inside this thread, including all of their runtime resources.
pub(crate) trait Engine: Send + 'static {
    // Amortize SQLite WAL FULL sync over one small group. Networked
    // transactions have a separate lock hold budget.
    const TRANSACTION_ROWS: usize = 32;
    fn pending_proof(&mut self, cursor: &mut i64) -> Result<Option<archive::PendingProof>>;
    fn finish_verification(
        &mut self,
        id: RecordId,
        proof: Result<ProofReport, &str>,
    ) -> Result<authority::VerificationOutcome>;
    fn media(&mut self, id: archive::MediaId) -> Result<archive::Media>;
    fn mount(&mut self, revision: Revision) -> Result<Option<Hash>>;
    fn moderate(&mut self, d: Decision) -> Result<()>;
    fn unmount(&mut self, content: ContentIdentity);
    fn map(&mut self, name: &str, directory: u32, gameplay: Option<Hash>) -> Result<MapId>;
    fn existing_map(&mut self, name: &str, directory: u32) -> Result<Option<MapId>>;
    fn cursor(&mut self) -> Result<i64>;
    fn changes(&mut self, cursor: i64, force: bool) -> Result<Vec<(i32, i64, i64)>>;
    fn refresh(&mut self, p: &mut Projection, scope: Refresh) -> Result<()>;
    fn resolve(&mut self, p: &Principal) -> Result<(AccountId, Access)>;
    fn account(&mut self, id: AccountId, provider: &str, name: &str) -> Result<()>;
    fn set_tier(&mut self, map: MapId, tier: MapTier) -> Result<()>;
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()>;
    fn review(
        &mut self,
        id: RecordId,
        actor: AccountId,
        status: authority::Eligibility,
        reason: &str,
    ) -> Result<()>;
    fn replay(&mut self, id: RecordId) -> Result<Vec<u8>>;
    fn commit(
        &mut self,
        batch: &[Submission],
        gate: RecordGate<'_>,
        retry: &mut dyn FnMut(&mut Self),
    ) -> Result<Vec<Outcome>>;
    fn interval(&self) -> std::time::Duration {
        std::time::Duration::from_millis(100)
    }
}
impl Engine for Box<dyn Store> {
    fn pending_proof(&mut self, cursor: &mut i64) -> Result<Option<archive::PendingProof>> {
        self.as_mut().pending_proof(cursor)
    }
    fn finish_verification(
        &mut self,
        id: RecordId,
        proof: Result<ProofReport, &str>,
    ) -> Result<authority::VerificationOutcome> {
        self.as_mut().finish_verification(id, proof)
    }
    fn media(&mut self, id: archive::MediaId) -> Result<archive::Media> {
        self.as_ref().read_media(id)
    }
    fn unmount(&mut self, content: ContentIdentity) {
        self.as_mut().unmount(content)
    }
    fn existing_map(&mut self, name: &str, directory: u32) -> Result<Option<MapId>> {
        self.as_mut().existing_map(name, directory)
    }
    fn map(&mut self, name: &str, directory: u32, gameplay: Option<Hash>) -> Result<MapId> {
        match gameplay {
            Some(digest) => self.as_mut().map_gameplay(name, directory, digest),
            None => self.as_mut().map(name, directory),
        }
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
    fn mount(&mut self, revision: Revision) -> Result<Option<Hash>> {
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
    fn review(
        &mut self,
        id: RecordId,
        actor: AccountId,
        status: authority::Eligibility,
        reason: &str,
    ) -> Result<()> {
        self.as_mut().review(id, actor, status, reason)
    }
    fn replay(&mut self, id: RecordId) -> Result<Vec<u8>> {
        self.as_ref().replay(id)
    }
    fn commit(
        &mut self,
        batch: &[Submission],
        gate: RecordGate<'_>,
        _retry: &mut dyn FnMut(&mut Self),
    ) -> Result<Vec<Outcome>> {
        self.as_mut().commit_checked(batch, gate)
    }
}
fn live(map: MapId, data: Arc<Projection>, name: &str, revision: u32) -> Live {
    Live {
        saved_splits: Default::default(),
        reviews: Default::default(),
        name: name.to_owned(),
        revision,
        worker: None,
        data,
        map,
        port: None,
        names: Default::default(),
        zone_edit: None,
        next_edit: 0,
        directory: Default::default(),
        history: vec![],
        dirty: Revisions::default(),
    }
}
fn start(
    mut db: Box<dyn Store>,
    name: &str,
    directory: u32,
    gameplay: Option<Hash>,
    lag: std::time::Duration,
) -> Result<Box<dyn Store>> {
    let backend = db.durability();
    if backend == Durability::Volatile && lag.is_zero() {
        let map = Engine::map(&mut db, name, directory, gameplay)?;
        let mut live = live(map, Arc::new(db.project(map)?), name, directory);
        live.history = live
            .data
            .boards
            .values()
            .flat_map(|t| t.rows.iter().cloned())
            .collect();
        live.saved_splits.clone_from(&live.data.splits);
        live.history.sort_unstable_by_key(|r| r.id);
        return Ok(Box::new(live));
    }
    StorageService::launch(backend, lag, Limits::default(), None, move || Ok(db))?
        .subscribe(name, directory, gameplay, false)
}

#[cfg(feature = "test-support")]
pub fn delayed(
    db: Box<dyn Store>,
    name: &str,
    directory: u32,
    latency: std::time::Duration,
) -> Result<Box<dyn Store>> {
    start(db, name, directory, None, latency)
}

#[derive(Default)]
pub struct Counters {
    pub alive: AtomicBool,
    pub queue_depth: AtomicU64,
    pub errors: AtomicU64,
    pub retries: AtomicU64,
    pub publications: AtomicU64,
    pub in_flight: AtomicU64,
    pub queued: AtomicU64,
    pub pending_backfill: AtomicU64,
    pub pending_since: AtomicU64,
    pub commands: AtomicU64,
    pub live_ns: AtomicU64,
    pub backfill_ns: AtomicU64,
    pub candidates_wr: AtomicU64,
    pub candidates_top_n: AtomicU64,
    pub candidates_pb: AtomicU64,
    pub deferred: AtomicU64,
    pub verified: AtomicU64,
    pub rejected: AtomicU64,
    #[cfg(feature = "test-support")]
    pub verifier_delay_ns: std::sync::atomic::AtomicU64,
    #[cfg(feature = "test-support")]
    pub verifications: std::sync::atomic::AtomicU64,
    #[cfg(feature = "test-support")]
    pub score_queries: std::sync::atomic::AtomicU64,
    #[cfg(feature = "test-support")]
    pub full_loads: std::sync::atomic::AtomicU64,
    #[cfg(feature = "test-support")]
    pub policy_reads: std::sync::atomic::AtomicU64,
    #[cfg(feature = "test-support")]
    pub published: std::sync::atomic::AtomicI64,
    #[cfg(feature = "test-support")]
    pub fail_next_policy_read: std::sync::atomic::AtomicBool,
    #[cfg(feature = "test-support")]
    pub fail_score_reads: std::sync::atomic::AtomicBool,
    #[cfg(feature = "test-support")]
    pub injected: std::sync::atomic::AtomicU64,
}
