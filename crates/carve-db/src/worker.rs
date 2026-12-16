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
const DEPTH: usize = 256;
pub type Reply = Result<Outcome, Arc<str>>;

pub(super) enum Work {
    Account(AccountId, String, String),
    Tier(MapTier),
    Zones(Vec<Zone>),
    Batch(Vec<Submission>),
    Invalidate(RecordId, AccountId, String),
    Ghost(RecordId),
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
pub(super) struct Client {
    queue: Arc<Queue>,
    updates: Arc<Mutex<Updates>>,
    pub backend: &'static str,
}

impl Client {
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

/// At most 128 accepted but undelivered submissions are held by the host.
/// A worker can always publish every outstanding receipt on shutdown.
pub struct BatchPort {
    queue: Arc<Queue>,
    rx: Receiver<Reply>,
}
impl BatchPort {
    pub fn dispatch(&self, batch: Vec<Submission>) -> Result<()> {
        ensure!(
            !batch.is_empty() && batch.len() <= 128,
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

pub fn serve(db: Box<dyn Storage>, name: &str, directory: u32) -> Result<Box<dyn Storage>> {
    if db.live() {
        return Ok(db);
    }
    start(db, name, directory, std::time::Duration::ZERO)
}
fn start(
    mut db: Box<dyn Storage>,
    name: &str,
    directory: u32,
    lag: std::time::Duration,
) -> Result<Box<dyn Storage>> {
    let backend = db.backend();
    let map = db.map(name, directory)?;
    let data = Arc::new(db.project(map)?);
    let mut live = Live {
        worker: None,
        data: data.clone(),
        map,
        port: None,
        names: Default::default(),
        zone_edit: None,
        history: vec![],
        dirty: false,
    };
    if backend == "volatile" && lag.is_zero() {
        live.history = data.boards.values().flatten().cloned().collect();
        return Ok(Box::new(live));
    }
    let (tx, work) = mpsc::sync_channel(DEPTH);
    let (results, rx) = mpsc::sync_channel(DEPTH);
    let updates = Arc::new(Mutex::new(Updates::default()));
    let output = updates.clone();
    let thread = thread::Builder::new()
        .name("carve-storage".into())
        .spawn(move || {
            let mut view = data;
            for job in work {
                if !lag.is_zero() {
                    thread::sleep(lag);
                }
                let result = (|| -> Result<()> {
                    match job {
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
                        Work::Invalidate(id, actor, reason) => {
                            db.invalidate(id, actor, &reason)?;
                            view = Arc::new(db.project(map)?);
                            if let Ok(mut u) = output.lock() {
                                u.refresh = true;
                                u.next = Some(view.clone())
                            }
                            return Ok(());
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
                                        publish(&output, Some(view.clone()), None);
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
    let queue = Arc::new(Queue {
        tx: Some(tx),
        thread: Some(thread),
    });
    live.port = Some(BatchPort {
        queue: queue.clone(),
        rx,
    });
    live.worker = Some(Client {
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
