//! One FIFO and one mutable backend per Hub. Map loaders subscribe off
//! tick. Readers exchange only strong references to immutable views.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct StorageService {
    catalog: Arc<[MapRow]>,
    queue: Arc<Queue>,
    backend: Durability,
}

impl StorageService {
    /// Immutable startup snapshot for building channel map pools. The
    /// loader checks the currently mounted revision again at admission.
    pub fn catalog_tier(&self, name: &str) -> Option<u8> {
        let key = name.to_ascii_lowercase();
        let i = self
            .catalog
            .binary_search_by(|row| {
                row.folded
                    .cmp(&key)
                    .then_with(|| row.name.as_str().cmp(name))
            })
            .ok()?;
        self.catalog[i].tier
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
        Self::sqlite_with_key(path, catalog, None)
    }
    pub fn sqlite_with_key(
        path: &std::path::Path,
        catalog: &[String],
        key: Option<authority::SanctionKey>,
    ) -> Result<Self> {
        let path = path.to_owned();
        let names = catalog.to_vec();
        Self::launch(Durability::SqliteWal, Duration::ZERO, move || {
            let mut store = Sqlite::open(path)?.with_sanction_key(key);
            store.install_catalog(&names)?;
            Ok(Box::new(store) as Box<dyn Store>)
        })
    }
    #[cfg(feature = "postgres")]
    pub fn postgres(dsn: &str, blobs: FileBlobStore, catalog: &[String]) -> Result<Self> {
        Self::postgres_with_key(dsn, blobs, catalog, None)
    }
    #[cfg(feature = "postgres")]
    pub fn postgres_with_key(
        dsn: &str,
        blobs: FileBlobStore,
        catalog: &[String],
        key: Option<authority::SanctionKey>,
    ) -> Result<Self> {
        let (dsn, catalog) = (dsn.to_owned(), catalog.to_vec());
        Self::launch(Durability::Postgres, Duration::ZERO, move || {
            pg::PgStore::open(dsn, blobs, catalog, key)
        })
    }
    /// Offline observation only. Record receipts can precede unrelated
    /// moderation and account writes. Observe after the entire FIFO, before any
    /// periodic refresh. Dropping the release sender also covers errors.
    #[cfg(feature = "test-support")]
    pub fn observe_drained(&self, sample: impl FnOnce() -> Result<()>) -> Result<()> {
        let (ready, wait) = mpsc::sync_channel(0);
        let (resume, release) = mpsc::sync_channel(0);
        self.queue.wait(Message::Drain { ready, release })?;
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
    pub(super) fn launch<D: Engine>(
        backend: Durability,
        lag: Duration,
        init: impl FnOnce() -> Result<D> + Send + 'static,
    ) -> Result<Self> {
        let (ready, boot) = mpsc::sync_channel(1);
        let mail = Mailbox::default();
        let tasks = ReceiverGuard(mail.clone());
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
                    view.epoch = cursor;
                    for part in [
                        Refresh::Policy,
                        Refresh::Directory,
                        Refresh::Catalog,
                        Refresh::Completed(None),
                    ] {
                        db.refresh(&mut view, part)?;
                    }
                    Ok(Worker {
                        lane: verify::Lane::start(
                            tasks.0.clone(),
                            #[cfg(feature = "test-support")]
                            metrics.clone(),
                        )?,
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
                        if ready.send(Ok(w.view.catalog.clone())).is_ok() {
                            w.run(&tasks.0, lag)
                        }
                    }
                }
            })?;
        let catalog = boot.recv().context("storage failed to initialize")??;
        Ok(Self {
            catalog,
            backend,
            queue: Arc::new(Queue {
                mail,
                thread: Some(thread),
                charged: Arc::default(),
                #[cfg(feature = "test-support")]
                counters,
            }),
        })
    }

    /// Synchronous loader boundary. A fresh token separates simultaneous
    /// active and retiring instances of the same map.
    pub fn world(&self, name: &str, directory: u32) -> Result<Box<dyn Store>> {
        self.subscribe(name, directory, None, false)
    }
    pub fn world_gameplay(
        &self,
        name: &str,
        directory: u32,
        gameplay: Hash,
    ) -> Result<Box<dyn Store>> {
        self.subscribe(name, directory, Some(gameplay), false)
    }
    pub fn world_scratch(&self, name: &str, directory: u32) -> Result<Box<dyn Store>> {
        self.subscribe(name, directory, None, true)
    }
    pub(super) fn subscribe(
        &self,
        name: &str,
        directory: u32,
        gameplay: Option<Hash>,
        scratch: bool,
    ) -> Result<Box<dyn Store>> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let (results, rx) = mpsc::channel();
        let (ready, boot) = mpsc::sync_channel(1);
        let output = Arc::new(Mutex::new(Updates::default()));
        drop(output.try_lock());
        self.queue.wait(Message::Open {
            id,
            scratch,
            name: name.into(),
            directory,
            gameplay,
            results,
            ready,
            output: output.clone(),
        })?;
        let (map, view) = boot.recv().context("storage worker stopped")??;
        let endpoint = Arc::new(Endpoint {
            id,
            scratch,
            queue: self.queue.clone(),
        });
        let mut world = live(map, view, name, directory);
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
    name: String,
    directory: u32,
    gameplay: Option<Hash>,
    closing: bool,
    verifying: usize,
    output: Delivery,
    results: Replies,
    mounted: Option<ContentIdentity>,
    packed: Option<Hash>,
    release: bool,
}

struct Worker<D> {
    lane: verify::Lane,
    db: D,
    cursor: i64,
    view: Arc<Projection>,
    worlds: BTreeMap<u64, World>,
    #[cfg(feature = "test-support")]
    counters: Arc<Counters>,
}

impl<D: Engine> Worker<D> {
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
    fn open(
        &mut self,
        name: &str,
        directory: u32,
        gameplay: Option<Hash>,
        scratch: bool,
    ) -> Result<BootView> {
        let map = if scratch {
            self.db.existing_map(name, directory)?.unwrap_or(MapId(0))
        } else {
            self.db.map(name, directory, gameplay)?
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
    fn unmount(&mut self, id: u64, content: ContentIdentity) {
        let Some(world) = self.worlds.get_mut(&id) else {
            return;
        };
        if world.mounted != Some(content) {
            return;
        }
        if world.verifying > 0 {
            world.release = true;
            return;
        }
        world.mounted = None;
        world.packed = None;
        if !self.worlds.values().any(|w| w.mounted == Some(content)) {
            self.db.unmount(content);
        }
    }
    fn close(&mut self, id: u64) {
        if let Some(w) = self.worlds.get_mut(&id)
            && w.verifying > 0
        {
            // Keep the map revision mounted until the final transaction.
            w.closing = true;
            return;
        }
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
        next.epoch = high;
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
    fn handle(&mut self, mail: &Mailbox, id: u64, job: Work) -> Result<()> {
        let world = self.worlds.get_mut(&id).context("inactive map instance")?;
        let map = world.map;
        match job {
            Work::Media(r) => {
                (r.done)(self.db.media(r.id));
                return Ok(());
            }
            Work::Unmount(content) => {
                self.unmount(id, content);
                return Ok(());
            }
            Work::Mount(revision) => {
                let c = revision.content();
                ensure!(
                    world.mounted.is_none_or(|old| old == c),
                    "different revision already mounted"
                );
                world.packed = None;
                // Older administrative callers opened by directory alone.
                // Establish the missing digest on their first real mount.
                if let Some(digest) = world.gameplay {
                    ensure!(
                        digest == c.map_sha256,
                        "mounted gameplay differs from package"
                    );
                } else {
                    ensure!(
                        self.db
                            .map(&world.name, world.directory, Some(c.map_sha256))?
                            == map,
                        "map lineage changed"
                    );
                    world.gameplay = Some(c.map_sha256);
                }
                world.packed = self.db.mount(revision)?;
                world.release = false;
                world.mounted = Some(c);
                return Ok(());
            }
            Work::Account(id, provider, name) => return self.db.account(id, &provider, &name),
            Work::Zones(zones) => self.db.replace_zones(map, &zones)?,
            Work::Tier(tier) => self.db.set_tier(map, tier)?,
            Work::Review(id, actor, status, reason) => {
                self.db.review(id, actor, status, &reason)?
            }
            Work::Moderate(d) => {
                let affects = !matches!(d.action, Action::Kick { .. } | Action::Report { .. });
                self.db.moderate(d)?;
                if !affects {
                    return Ok(());
                }
            }
            Work::Batch(batch) => {
                let results = world.results.clone();
                return self.batch(mail, id, map, &results, batch);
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
    fn batch(
        &mut self,
        mail: &Mailbox,
        id: u64,
        map: MapId,
        results: &Replies,
        batch: Staged,
    ) -> Result<()> {
        let world = self.worlds.get(&id).context("inactive map instance")?;
        let mounted = world.mounted.zip(world.packed);
        let quantum = if batch.atomic {
            batch.rows.len()
        } else {
            D::TRANSACTION_ROWS
        };
        let mut update = false;
        let mut checkpoint = Instant::now();
        let mut publication = Ok(());
        let mut answers = Vec::new();
        let mut rows = batch.rows.into_iter();
        let mut credits = batch.credits.into_iter();
        while !rows.as_slice().is_empty() {
            let mut chunk: Vec<_> = rows.by_ref().take(quantum).collect();
            let mut permits: Vec<_> = credits.by_ref().take(chunk.len()).collect();
            while !chunk.is_empty() {
                // A release can span hundreds of transactions. Respect
                // completion priority here and on each rolled-back retry.
                // A tie on a new board may already have become an ordinary PB.
                while self.lane.in_flight != 0
                    && let Some(done) = Inbox::completed(mail)
                {
                    self.complete(done);
                }
                let answer = RecordGate::candidates(&chunk, map)
                    .and_then(|gate| self.db.commit(&chunk, gate.mounted(mounted)));
                if let Err(e) = &answer
                    && let Some(&gate::Replay(i)) = e.downcast_ref()
                    && let Some(verifier) = chunk.get(i).and_then(|r| r.verifier.clone())
                {
                    // The transaction has rolled back. Hand off this row
                    // without blocking and retry only the remaining rows
                    // in original order. Keep the original credit and ticket.
                    let job = verify::VerifyJob {
                        world_id: id,
                        mounted,
                        submission: chunk.remove(i),
                        credit: permits.remove(i),
                        verifier,
                    };
                    let world = self.worlds.get_mut(&id).context("inactive map instance")?;
                    if self.lane.submit(job, results) {
                        world.verifying += 1;
                    }
                    continue;
                }
                update |= answer
                    .as_ref()
                    .is_ok_and(|v| v.iter().any(|r| r.saved.is_some()));
                answers.push((permits, answer));
                break;
            }
            // A long burst must still publish remote moderation.
            if checkpoint.elapsed() >= Duration::from_millis(200) {
                match self.reconcile(true) {
                    Ok(()) => update = false,
                    Err(e) => publication = Err(e),
                }
                checkpoint = Instant::now();
            }
        }
        if update && let Err(e) = self.reconcile(true) {
            publication = Err(e);
        }
        // Never let a transient read error discard commit receipts.
        for (permits, result) in answers {
            deliver(results, permits, result);
        }
        publication
    }
    fn complete(&mut self, done: verify::VerifyDone) {
        let verify::VerifyJob {
            world_id: id,
            mounted,
            submission,
            credit,
            ..
        } = *done.job;
        self.lane.completed(&credit);
        let Some(world) = self.worlds.get_mut(&id) else {
            return;
        };
        world.verifying -= 1;
        let close = world.closing && world.verifying == 0;
        let release = world
            .mounted
            .filter(|_| world.release && world.verifying == 0);
        let results = world.results.clone();
        let result = done.verdict.and_then(|()| {
            self.db.commit(
                std::slice::from_ref(&submission),
                RecordGate::verified(&submission).mounted(mounted),
            )
        });
        if result
            .as_ref()
            .is_ok_and(|v| v.iter().any(|r| r.saved.is_some()))
            && let Err(e) = self.reconcile(true)
            && let Some(w) = self.worlds.get(&id)
        {
            failed(&w.output, format!("{e:#}"));
        }
        deliver(&results, vec![credit], result);
        if close {
            self.close(id);
        } else if let Some(content) = release {
            self.unmount(id, content);
        }
    }
    fn fence(&mut self, mail: &Mailbox) {
        while self.lane.in_flight != 0 {
            if let Next::Verified(done) = Inbox::next(mail, None) {
                self.complete(done);
            }
        }
    }
    fn run(&mut self, mail: &Mailbox, lag: Duration) {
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
            let job = match Inbox::next(mail, Some(due)) {
                Next::Closed => {
                    self.lane.close();
                    self.fence(mail);
                    break;
                }
                Next::Timeout => continue,
                Next::Verified(done) => {
                    self.complete(done);
                    continue;
                }
                Next::Task(job) => job,
            };
            match job {
                #[cfg(feature = "test-support")]
                Message::Drain { ready, release } => {
                    self.fence(mail);
                    if ready.send(()).is_ok() {
                        let _ = release.recv();
                    }
                }
                Message::Open {
                    id,
                    scratch,
                    name,
                    directory,
                    gameplay,
                    results,
                    ready,
                    output,
                } => {
                    let answer = self.open(&name, directory, gameplay, scratch);
                    if let Ok((map, _)) = &answer {
                        self.worlds.insert(
                            id,
                            World {
                                map: *map,
                                name,
                                directory,
                                gameplay,
                                closing: false,
                                verifying: 0,
                                results,
                                output,
                                mounted: None,
                                packed: None,
                                release: false,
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
                    if let Err(e) = self.handle(mail, id, job)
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
