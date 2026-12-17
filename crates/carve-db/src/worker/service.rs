//! One FIFO and one mutable backend per Hub. Map loaders subscribe off
//! tick. Readers exchange only strong references to immutable views.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct StorageService {
    tiers: Arc<BTreeMap<String, u8>>,
    queue: Arc<Queue>,
    backend: &'static str,
}

impl StorageService {
    /// Immutable startup snapshot for building channel map pools. The
    /// loader checks the currently mounted revision again at admission.
    pub fn catalog_tier(&self, name: &str) -> Option<u8> {
        self.tiers.get(name).copied()
    }

    /// Identity belongs to the Fleet. In particular a Staff reconnect
    /// does not grant its Scratch world a database writer.
    pub fn lookup(&self, principal: Principal) -> Result<Lookup> {
        principal.validate()?;
        let (tx, rx) = mpsc::sync_channel(1);
        self.queue.send(Message::Resolve(principal, tx))?;
        Ok(Lookup(rx))
    }
    pub fn sqlite(path: &std::path::Path, catalog: &[String]) -> Result<Self> {
        let path = path.to_owned();
        let names = catalog.to_vec();
        Self::launch("sqlite-wal", Duration::ZERO, move || {
            let mut store = Sqlite::open(path)?;
            store.catalog(&names)?;
            Ok(Box::new(store) as Box<dyn Storage>)
        })
    }
    #[cfg(feature = "postgres")]
    pub fn postgres(dsn: &str, blobs: FileBlobStore, catalog: &[String]) -> Result<Self> {
        let (dsn, catalog) = (dsn.to_owned(), catalog.to_vec());
        Self::launch("postgres", Duration::ZERO, move || {
            pg::Store::open(dsn, blobs, catalog)
        })
    }
    /// Offline observation only. Record receipts can precede unrelated
    /// flag and account writes. Observe after the entire FIFO, before any
    /// periodic refresh. Dropping the release sender also covers errors.
    #[cfg(feature = "test-support")]
    pub fn observe_drained(&self, sample: impl FnOnce() -> Result<()>) -> Result<()> {
        let (ready, wait) = mpsc::sync_channel(0);
        let (resume, release) = mpsc::sync_channel(0);
        self.queue
            .tx
            .as_ref()
            .context("storage stopped")?
            .send(Message::Drain { ready, release })
            .map_err(|_| anyhow::anyhow!("storage worker stopped"))?;
        wait.recv_timeout(Duration::from_secs(30))
            .context("storage drain")?;
        let result = sample();
        drop(resume);
        result
    }

    #[cfg(feature = "test-support")]
    pub fn counters(&self) -> Arc<Counters> {
        self.queue.counters.clone()
    }
    pub(super) fn launch<D: Backend>(
        backend: &'static str,
        lag: Duration,
        init: impl FnOnce() -> Result<D> + Send + 'static,
    ) -> Result<Self> {
        let (ready, boot) = mpsc::sync_channel(1);
        let (tx, tasks) = mpsc::sync_channel(DEPTH);
        #[cfg(feature = "test-support")]
        let counters = Arc::<Counters>::default();
        #[cfg(feature = "test-support")]
        let metrics = counters.clone();
        let thread = thread::Builder::new()
            .name("carve-storage".into())
            .spawn(move || {
                let start = init().and_then(|mut db| {
                    let cursor = db.cursor()?;
                    let mut view = Projection::default();
                    for part in [
                        Refresh::Policy,
                        Refresh::Directory,
                        Refresh::Catalog,
                        Refresh::Completed(None),
                    ] {
                        db.refresh(&mut view, part)?;
                    }
                    Ok(Worker {
                        db,
                        cursor,
                        view: Arc::new(view),
                        worlds: BTreeMap::new(),
                        #[cfg(feature = "test-support")]
                        counters: metrics,
                    })
                });
                match start {
                    Err(e) => {
                        let _ = ready.send(Err(e));
                    }
                    Ok(mut w) => {
                        if ready.send(Ok(w.view.catalog_tiers.clone())).is_ok() {
                            w.run(tasks, lag)
                        }
                    }
                }
            })?;
        let tiers = boot.recv().context("storage failed to initialize")??;
        let buffers = Mutex::new([
            // The 500-player rotation can flag 97 short histories on
            // the same tick. Keep those bursts off the larger leases.
            Pool::new(128, 4096),
            Pool::new(32, 256 * 1024),
            Pool::new(2, 8 * 1024 * 1024 + 12),
        ]);
        drop(buffers.try_lock());
        Ok(Self {
            tiers,
            backend,
            queue: Arc::new(Queue {
                tx: Some(tx),
                thread: Some(thread),
                charged: Arc::default(),
                buffers,
                #[cfg(feature = "test-support")]
                counters,
            }),
        })
    }

    /// Synchronous loader boundary. A fresh token separates simultaneous
    /// active and retiring instances of the same map.
    pub fn world(&self, name: &str, directory: u32) -> Result<Box<dyn Storage>> {
        self.subscribe(name, directory, Ledger::Standard)
    }
    pub fn world_scratch(&self, name: &str, directory: u32) -> Result<Box<dyn Storage>> {
        self.subscribe(name, directory, Ledger::Scratch)
    }
    pub fn world_ranked(
        &self,
        name: &str,
        directory: u32,
        wr: WorldRecords,
    ) -> Result<Box<dyn Storage>> {
        self.subscribe(name, directory, Ledger::Ranked(wr))
    }
    fn subscribe(&self, name: &str, directory: u32, ledger: Ledger) -> Result<Box<dyn Storage>> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let (results, rx) = mpsc::channel();
        let (ready, boot) = mpsc::sync_channel(1);
        let output = Arc::new(Mutex::new(Updates::default()));
        drop(output.try_lock());
        self.queue
            .tx
            .as_ref()
            .context("storage closed")?
            .send(Message::Open {
                id,
                ledger: ledger.clone(),
                name: name.into(),
                directory,
                results,
                ready,
                output: output.clone(),
            })
            .map_err(|_| anyhow::anyhow!("storage closed"))?;
        let (map, view) = boot.recv().context("storage worker stopped")??;
        let scratch = ledger.scratch();
        let endpoint = Arc::new(Endpoint {
            id,
            ledger,
            queue: self.queue.clone(),
        });
        let mut world = live(map, view);
        world.worker = Some(Client {
            backend: self.backend,
            map,
            updates: output,
            endpoint: endpoint.clone(),
        });
        if !scratch {
            world.port = Some(BatchPort { endpoint, rx });
        }
        Ok(Box::new(world))
    }
}

struct World {
    map: MapId,
    ledger: Ledger,
    output: Delivery,
    results: Replies,
    mounted: Option<ContentIdentity>,
}

struct Worker<D> {
    db: D,
    cursor: i64,
    view: Arc<Projection>,
    worlds: BTreeMap<u64, World>,
    #[cfg(feature = "test-support")]
    counters: Arc<Counters>,
}

impl<D: Backend> Worker<D> {
    fn load(&mut self, view: &mut Projection, part: Refresh) -> Result<()> {
        #[cfg(feature = "test-support")]
        match part {
            Refresh::Policy => {
                self.counters.policy_reads.fetch_add(1, Ordering::Relaxed);
                if self
                    .counters
                    .fail_next_policy_read
                    .swap(false, Ordering::AcqRel)
                {
                    self.counters.injected.fetch_add(1, Ordering::Release);
                    bail!("injected policy read failure")
                }
            }
            Refresh::Scores(_, after) => {
                self.counters.score_queries.fetch_add(1, Ordering::Relaxed);
                if after == 0 {
                    self.counters.full_loads.fetch_add(1, Ordering::Relaxed);
                }
            }
            _ => {}
        }
        self.db.refresh(view, part)
    }
    fn active(&self, map: MapId) -> bool {
        self.worlds.values().any(|w| w.map == map)
    }
    fn open(&mut self, name: &str, directory: u32, scratch: bool) -> Result<BootView> {
        let map = if scratch {
            self.db.existing_map(name, directory)?.unwrap_or(MapId(0))
        } else {
            self.db.map(name, directory)?
        };
        self.reconcile(true)?;
        if !self.active(map) {
            let mut next = (*self.view).clone();
            self.load(&mut next, Refresh::Rules(map))?;
            self.load(&mut next, Refresh::Scores(map, 0))?;
            next.indexed();
            self.view = Arc::new(next);
        }
        Ok((map, self.view.clone()))
    }
    fn close(&mut self, id: u64) {
        let Some(world) = self.worlds.remove(&id) else {
            return;
        };
        if let Some(content) = world.mounted
            && !self.worlds.values().any(|w| w.mounted == Some(content))
        {
            self.db.unmount(content);
        }
        if !self.active(world.map) {
            let p = Arc::make_mut(&mut self.view);
            p.clear_scores(world.map);
            p.zones.remove(&world.map);
            p.tier.remove(&world.map);
            for w in self.worlds.values() {
                publish(&w.output, &self.view, false);
            }
        }
    }

    fn reconcile(&mut self, force: bool) -> Result<()> {
        use publication::*;
        let changes = self.db.changes(self.cursor, force)?;
        if changes.is_empty() {
            return Ok(());
        }
        let mut high = self.cursor;
        let mut policy = false;
        let mut dirty = BTreeSet::new();
        let mut scores = BTreeMap::<MapId, bool>::new();
        // Keep the published view intact on a partial/transient read.
        let mut next = (*self.view).clone();
        for (scope, key, epoch) in changes {
            high = high.max(epoch);
            let map = MapId(key);
            match scope {
                SCORES | RESET => *scores.entry(map).or_default() |= scope == RESET,
                RULES => {
                    if self.active(map) {
                        self.load(&mut next, Refresh::Rules(map))?;
                        dirty.insert(map);
                    }
                }
                RENAME => self.load(&mut next, Refresh::Name(AccountId(key)))?,
                CATALOG => self.load(&mut next, Refresh::Catalog)?,
                POLICY => {
                    self.load(&mut next, Refresh::Policy)?;
                    policy = true;
                }
                _ => bail!("unknown publication scope"),
            }
        }
        for (map, reset) in scores {
            if !self.active(map) {
                self.load(&mut next, Refresh::Completed(Some(map)))?;
                continue;
            }
            if reset {
                next.clear_scores(map);
                next.clear_completed(Some(map));
            }
            let after = next.through.get(&map).copied().unwrap_or_default();
            self.load(&mut next, Refresh::Scores(map, after))?;
            dirty.insert(map);
        }
        next.indexed();
        self.view = Arc::new(next);
        for w in self.worlds.values() {
            publish(&w.output, &self.view, policy || dirty.contains(&w.map));
        }
        // Advance only after every subscription has a usable snapshot.
        self.cursor = high;
        #[cfg(feature = "test-support")]
        self.counters.published.store(high, Ordering::Release);
        Ok(())
    }
    fn handle(&mut self, id: u64, job: Work) -> Result<()> {
        let world = self.worlds.get_mut(&id).context("inactive map instance")?;
        let map = world.map;
        world.ledger.allow(&job)?;
        match job {
            Work::Media(r) => {
                (r.done)(self.db.media(r.id));
                return Ok(());
            }
            Work::Mount(revision) => {
                let c = revision.content();
                self.db.mount(revision)?;
                world.mounted = Some(c);
                return Ok(());
            }
            Work::Account(id, provider, name) => return self.db.account(id, &provider, &name),
            Work::Zones(zones) => self.db.replace_zones(map, &zones)?,
            Work::Tier(tier) => self.db.set_tier(map, tier)?,
            Work::Invalidate(id, actor, reason) => self.db.invalidate(id, actor, &reason)?,
            Work::Moderate(d) => {
                let affects = !matches!(
                    d.action,
                    Action::Flag { .. } | Action::Kick { .. } | Action::Report { .. }
                );
                self.db.moderate(d)?;
                if !affects {
                    return Ok(());
                }
            }
            Work::Batch(batch) => {
                let results = world.results.clone();
                let ledger = world.ledger.clone();
                let quantum = if batch.atomic {
                    batch.rows.len()
                } else {
                    D::TRANSACTION_ROWS
                };
                let mut update = false;
                let mut checkpoint = Instant::now();
                let mut publication = Ok(());
                let mut answers = Vec::new();
                for chunk in batch.rows.chunks(quantum) {
                    let answer = ledger.commit(&mut self.db, map, chunk);
                    update |= answer
                        .as_ref()
                        .is_ok_and(|v| v.iter().any(|r| r.saved.is_some()));
                    answers.push((chunk.len(), answer));
                    // A long burst must still publish remote moderation.
                    // Never let a transient read error discard commit receipts.
                    if checkpoint.elapsed() >= Duration::from_millis(200) {
                        match self.reconcile(true) {
                            Ok(()) => update = false,
                            Err(e) => publication = Err(e),
                        }
                        checkpoint = Instant::now();
                    }
                }
                drop(batch.rows);
                if update && let Err(e) = self.reconcile(true) {
                    publication = Err(e)
                }
                let mut credits = batch.credits.into_iter();
                for (n, result) in answers {
                    deliver(&results, credits.by_ref().take(n).collect(), result);
                }
                return publication;
            }
            Work::Ghost(id) => {
                // Multiple worlds can request the same replay before any
                // of them observes the first response. Reuse its shared Arc.
                if !self.view.ghosts.iter().any(|(record, _)| *record == id) {
                    Arc::make_mut(&mut self.view)
                        .remember(id, self.db.replay(id).unwrap_or_default());
                }
                publish(&world.output, &self.view, false);
                return Ok(());
            }
        }
        self.reconcile(true)
    }
    fn run(&mut self, tasks: Receiver<Message>, lag: Duration) {
        let mut due = Instant::now();
        let mut warn = due;
        loop {
            if Instant::now() >= due {
                if let Err(e) = self.reconcile(false)
                    && Instant::now() >= warn
                {
                    for w in self.worlds.values() {
                        failed(&w.output, format!("{e:#}"));
                    }
                    warn = Instant::now() + Duration::from_secs(5);
                }
                due = Instant::now() + self.db.interval();
            }
            let job = match tasks.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Ok(job) => job,
            };
            match job {
                #[cfg(feature = "test-support")]
                Message::Drain { ready, release } => {
                    if ready.send(()).is_ok() {
                        let _ = release.recv();
                    }
                }
                Message::Open {
                    id,
                    ledger,
                    name,
                    directory,
                    results,
                    ready,
                    output,
                } => {
                    let answer = self.open(&name, directory, ledger.scratch());
                    if let Ok((map, _)) = &answer {
                        self.worlds.insert(
                            id,
                            World {
                                map: *map,
                                ledger,
                                results,
                                output,
                                mounted: None,
                            },
                        );
                    }
                    if ready.send(answer).is_err() {
                        self.close(id)
                    }
                }
                Message::Resolve(p, tx) => {
                    if !lag.is_zero() {
                        thread::sleep(lag)
                    }
                    let answer = self.db.resolve(&p).map(|(id, access)| {
                        // Admission checks the freshly resolved access snapshot
                        // and the live view. Publish both before signaling readiness.
                        if *self.view.access != access {
                            Arc::make_mut(&mut self.view).access = Arc::new(access);
                            for w in self.worlds.values() {
                                publish(&w.output, &self.view, true);
                            }
                        }
                        Admission {
                            id,
                            access: self.view.access.clone(),
                        }
                    });
                    let _ = tx.try_send(answer);
                }
                Message::Close(id) => self.close(id),
                Message::Job(id, job) => {
                    if !lag.is_zero() {
                        thread::sleep(lag)
                    }
                    if let Err(e) = self.handle(id, job)
                        && let Some(w) = self.worlds.get(&id)
                    {
                        failed(&w.output, format!("{e:#}"));
                    }
                }
            }
        }
    }
}
type BootView = (MapId, Arc<Projection>);
