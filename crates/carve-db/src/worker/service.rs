//! Priority admissions, ordered writes and one mutable backend per Hub. Map loaders subscribe off
//! tick. Readers exchange only strong references to immutable views.
use super::*;
use std::collections::BTreeMap;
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
        Self::sqlite_configured(path, catalog, key, Limits::default(), None)
    }
    pub fn sqlite_configured(
        path: &std::path::Path,
        catalog: &[String],
        key: Option<authority::SanctionKey>,
        limits: Limits,
        recheck: Option<Recheck>,
    ) -> Result<Self> {
        let path = path.to_owned();
        let names = catalog.to_vec();
        Self::launch(
            Durability::SqliteWal,
            Duration::ZERO,
            limits,
            recheck,
            move || {
                let mut store = Sqlite::open(path)?.with_sanction_key(key);
                store.verify_scope = limits.scope;
                store.install_catalog(&names)?;
                Ok(Box::new(store) as Box<dyn Store>)
            },
        )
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
        Self::postgres_configured(dsn, blobs, catalog, key, Limits::default(), None)
    }
    #[cfg(feature = "postgres")]
    pub fn postgres_configured(
        dsn: &str,
        blobs: FileBlobStore,
        catalog: &[String],
        key: Option<authority::SanctionKey>,
        limits: Limits,
        recheck: Option<Recheck>,
    ) -> Result<Self> {
        let (dsn, catalog) = (dsn.to_owned(), catalog.to_vec());
        Self::launch(
            Durability::Postgres,
            Duration::ZERO,
            limits,
            recheck,
            move || {
                let mut store = pg::PgStore::open(dsn, Some(blobs), catalog, key)?;
                store.verify_scope = limits.scope;
                Ok(store)
            },
        )
    }
    /// Metadata-only operator access. Open the same administrative port
    /// without a replay directory. Migrations requiring media fail closed.
    #[cfg(feature = "postgres")]
    pub fn postgres_catalog(dsn: &str) -> Result<Self> {
        let dsn = dsn.to_owned();
        Self::launch(
            Durability::Postgres,
            Duration::ZERO,
            Limits::default(),
            None,
            move || pg::PgStore::open(dsn, None, Vec::new(), None),
        )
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

    pub fn is_alive(&self) -> bool {
        self.queue.counters.alive.load(Ordering::Acquire)
    }
    pub fn bytes_charged(&self) -> usize {
        self.queue.charged.load(Ordering::Relaxed)
    }
    #[cfg(feature = "test-support")]
    pub fn stop_worker(&self) {
        Inbox::close(&self.queue.mail);
    }
    pub fn counters(&self) -> Arc<Counters> {
        self.queue.counters.clone()
    }
    pub(super) fn launch<D: Engine>(
        backend: Durability,
        lag: Duration,
        limits: Limits,
        recheck: Option<Recheck>,
        init: impl FnOnce() -> Result<D> + Send + 'static,
    ) -> Result<Self> {
        let (ready, boot) = mpsc::sync_channel(1);
        let mail = Mailbox::default();
        let tasks = ReceiverGuard::new(mail.clone());
        let counters = tasks.1.clone();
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
                            metrics.clone(),
                            limits,
                            recheck,
                        )?,
                        db,
                        cursor,
                        view: Arc::new(view),
                        worlds: BTreeMap::new(),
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
        let catalog = wait_ready(boot, WAIT, "initialization")?;
        Ok(Self {
            catalog,
            backend,
            queue: Arc::new(Queue {
                mail,
                thread: Some(thread),
                charged: Arc::default(),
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
        let (map, view) = wait_ready(boot, WAIT, "open")?;
        let endpoint = Arc::new(Endpoint {
            id,
            scratch,
            queue: self.queue.clone(),
        });
        let mut world = live(map, view, name, directory);
        world.worker = Some(Client {
            backend: self.backend,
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
                ensure!(
                    !self.counters.fail_score_reads.load(Ordering::Acquire),
                    "injected score read failure"
                );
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
        self.lane.forget(id);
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
        self.reconcile_ack(force, None)
    }
    fn reconcile_ack(&mut self, force: bool, ack: Option<(u64, u64)>) -> Result<()> {
        use publication::*;
        let changes = self.db.changes(self.cursor, force)?;
        if changes.is_empty() {
            if let Some((world_id, seq)) = ack
                && let Some(w) = self.worlds.get(&world_id)
            {
                ack_edit(&w.output, seq);
            }
            return Ok(());
        }
        let mut high = self.cursor;
        let policy = changes.iter().any(|&(scope, _, _)| scope == POLICY);
        let mut global = Revisions::access(policy);
        let mut scoped = BTreeMap::<MapId, Revisions>::new();
        let mut next = (*self.view).clone();
        if policy {
            self.load(&mut next, Refresh::Policy)?;
        }
        // Never expose partial scores or course edits. An independent
        // committed sanction must still take effect if a read below fails.
        let result = (|| -> Result<()> {
            let mut scores = BTreeMap::<MapId, bool>::new();
            for (scope, key, epoch) in changes {
                high = high.max(epoch);
                let map = MapId(key);
                match scope {
                    SCORES | RESET => {
                        *scores.entry(map).or_default() |= scope == RESET;
                        self.lane.scan |= scope == RESET;
                    }
                    RULES if self.active(map) => {
                        self.load(&mut next, Refresh::Rules(map))?;
                        let r = scoped.entry(map).or_default();
                        r.course = next.zones.get(&map) != self.view.zones.get(&map);
                        r.tier = next.tier.get(&map) != self.view.tier.get(&map);
                    }
                    RENAME => {
                        let id = AccountId(key);
                        self.load(&mut next, Refresh::Name(id))?;
                        global.rename(id);
                    }
                    CATALOG => self.load(&mut next, Refresh::Catalog)?,
                    POLICY | RULES => {}
                    _ => bail!("unknown publication scope"),
                }
            }
            for (map, reset) in scores {
                if !self.active(map) {
                    self.load(&mut next, Refresh::Completed(Some(map)))?;
                    continue;
                }
                if reset {
                    scoped.entry(map).or_default().reset = true;
                    next.clear_scores(map);
                    next.clear_completed(Some(map));
                }
                let after = next.through.get(&map).copied().unwrap_or_default();
                self.load(&mut next, Refresh::Scores(map, after))?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            if policy && next.access != self.view.access {
                Arc::make_mut(&mut self.view).access = next.access;
                for w in self.worlds.values() {
                    publish(&w.output, &self.view, true);
                }
            }
            // Leave the cursor behind for a complete retry.
            return Err(e);
        }
        for b in next.pending_boards() {
            scoped.entry(b.map).or_default().score(b);
        }
        next.epoch = high;
        next.indexed();
        self.view = Arc::new(next);
        for (&wid, w) in &self.worlds {
            let done = ack
                .filter(|&(target, _)| target == wid)
                .map_or(0, |(_, s)| s);
            publish_ack(&w.output, &self.view, &global, scoped.get(&w.map), done);
        }
        // Advance only after every subscription has a usable snapshot.
        self.cursor = high;
        self.counters.publications.fetch_add(1, Ordering::Relaxed);
        #[cfg(feature = "test-support")]
        self.counters.published.store(high, Ordering::Release);
        Ok(())
    }
    fn handle(&mut self, mail: &Mailbox, id: u64, job: Work) -> Result<()> {
        let world = self.worlds.get_mut(&id).context("inactive map instance")?;
        let map = world.map;
        let mut edit_seq = 0;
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
            Work::Zones(seq, zones) => {
                self.db.replace_zones(map, &zones)?;
                edit_seq = seq;
            }
            Work::Tier(tier) => self.db.set_tier(map, tier)?,
            Work::Review(id, actor, status, reason) => {
                self.db.review(id, actor, status, &reason)?
            }
            Work::Moderate(seq, d) => {
                let affects = !matches!(d.action, Action::Kick { .. } | Action::Report { .. });
                self.db.moderate(d)?;
                if !affects {
                    return Ok(());
                }
                edit_seq = seq;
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
        self.reconcile_ack(true, (edit_seq != 0).then_some((id, edit_seq)))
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
                    self.complete(done, mail);
                }
                for _ in 0..8 {
                    let Some(msg) = Inbox::admission(mail, false) else {
                        break;
                    };
                    self.admit(msg, Duration::ZERO);
                }
                if let Some((i, err)) = chunk
                    .iter()
                    .enumerate()
                    .find_map(|(i, r)| self.lane.limits.check(r).err().map(|e| (i, e)))
                {
                    self.counters.rejected.fetch_add(1, Ordering::Relaxed);
                    chunk.remove(i);
                    reply(
                        results,
                        permits.remove(i),
                        Err(RecordFailure::Rejected(err.to_string().into())),
                    );
                    continue;
                }
                let answer = RecordGate::candidates(&chunk, map)
                    .and_then(|gate| self.commit(&chunk, gate.mounted(mounted), mail));
                // A server tick batches independent finishes. A rejected
                // row rolled back its neighbours too. Retry just those.
                if !batch.atomic
                    && let Err(e) = &answer
                    && let Some(&gate::Rejected(i)) = e.downcast_ref()
                    && i < chunk.len()
                {
                    chunk.remove(i);
                    reply(
                        results,
                        permits.remove(i),
                        Err(RecordFailure::Rejected(format!("{e:#}").into())),
                    );
                    continue;
                }
                if let Err(e) = &answer
                    && let Some(&gate::Replay(i, kind)) = e.downcast_ref()
                    && let Some(verifier) = chunk.get(i).and_then(|r| r.verifier.clone())
                {
                    // The transaction has rolled back. Hand off this row
                    // without blocking and retry only the remaining rows
                    // in original order. Keep the original credit and ticket.
                    let count = match kind {
                        gate::Candidate::Wr => &self.counters.candidates_wr,
                        gate::Candidate::TopN => &self.counters.candidates_top_n,
                        gate::Candidate::Pb => &self.counters.candidates_pb,
                    };
                    count.fetch_add(1, Ordering::Relaxed);
                    let job = verify::VerifyJob {
                        world_id: id,
                        mounted,
                        submission: chunk.remove(i),
                        credit: permits.remove(i),
                        verifier,
                    };
                    if let Some(job) = self.lane.submit(job) {
                        self.counters.deferred.fetch_add(1, Ordering::Relaxed);
                        let row = &job.submission;
                        let result = self.pending(row, mounted, mail);
                        update |= result
                            .as_ref()
                            .is_ok_and(|rows| rows.iter().any(|r| r.saved.is_some()));
                        deliver(results, vec![job.credit], result);
                    } else {
                        self.worlds
                            .get_mut(&id)
                            .context("inactive map instance")?
                            .verifying += 1;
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
    fn commit(
        &mut self,
        rows: &[Submission],
        gate: RecordGate<'_>,
        mail: &Mailbox,
    ) -> Result<Vec<Outcome>> {
        let gate = gate.scoped(self.lane.limits.scope);
        let result = self.db.commit(rows, gate, &mut |db| {
            self.counters.retries.fetch_add(1, Ordering::Relaxed);
            for _ in 0..8 {
                let Some(Message::Resolve(p, tx)) = Inbox::admission(mail, true) else {
                    break;
                };
                Self::resolve(db, &mut self.view, &self.worlds, p, tx);
            }
        });
        if let Err(e) = &result
            && !e.is::<gate::Replay>()
            && !e.is::<gate::Rejected>()
        {
            self.counters.errors.fetch_add(1, Ordering::Relaxed);
        }
        result
    }
    fn pending(
        &mut self,
        row: &Submission,
        mounted: Option<(ContentIdentity, Hash)>,
        mail: &Mailbox,
    ) -> Result<Vec<Outcome>> {
        let rows = self.commit(
            std::slice::from_ref(row),
            RecordGate::pending(row).mounted(mounted),
            mail,
        )?;
        if rows.iter().any(|r| r.pending_review) {
            if self
                .counters
                .pending_backfill
                .fetch_add(1, Ordering::Relaxed)
                == 0
            {
                let now = std::time::UNIX_EPOCH.elapsed().map_or(0, |v| v.as_secs());
                self.counters.pending_since.store(now, Ordering::Relaxed);
            }
            self.lane.scan = true;
        }
        Ok(rows)
    }
    fn count_proof(&self, valid: bool) {
        let counter = if valid {
            &self.counters.verified
        } else {
            &self.counters.rejected
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
    fn complete(&mut self, done: verify::VerifyDone, mail: &Mailbox) {
        self.lane.completed(&done.job);
        let verdict = match done.verdict {
            verify::Verdict::Proof(proof) => Some(proof),
            verify::Verdict::Infrastructure(message) => {
                self.counters.deferred.fetch_add(1, Ordering::Relaxed);
                self.counters.errors.fetch_add(1, Ordering::Relaxed);
                eprintln!("verification deferred: {message}");
                None
            }
        };
        let job = match done.job {
            verify::Job::Live(job) => job,
            verify::Job::Backfill(id, ..) => {
                let Some(proof) = verdict else {
                    self.lane.defer_scan();
                    return;
                };
                let result = proof.map_err(|e| format!("{e:#}"));
                if let Err(e) = self
                    .db
                    .finish_verification(id, result.as_ref().copied().map_err(String::as_str))
                    .inspect(|outcome| match outcome {
                        authority::VerificationOutcome::Verified => self.count_proof(true),
                        authority::VerificationOutcome::Invalidated => self.count_proof(false),
                        authority::VerificationOutcome::Unchanged => {}
                    })
                    .and_then(|_| self.reconcile(true))
                {
                    self.lane.defer_scan();
                    self.counters.errors.fetch_add(1, Ordering::Relaxed);
                    self.counters.deferred.fetch_add(1, Ordering::Relaxed);
                    eprintln!("pending verification publication {e:#}");
                }
                return;
            }
        };
        let verify::VerifyJob {
            world_id: id,
            mounted,
            submission,
            credit,
            ..
        } = *job;
        let Some(world) = self.worlds.get_mut(&id) else {
            return;
        };
        world.verifying -= 1;
        let close = world.closing && world.verifying == 0;
        let release = world
            .mounted
            .filter(|_| world.release && world.verifying == 0);
        let results = world.results.clone();
        let result = if let Some(proof) = verdict {
            self.count_proof(proof.is_ok());
            proof.context(gate::Rejected(0)).and_then(|report| {
                self.commit(
                    std::slice::from_ref(&submission),
                    RecordGate::verified(&submission, report).mounted(mounted),
                    mail,
                )
            })
        } else {
            self.pending(&submission, mounted, mail)
        };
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
            let Next::Verified(done) = Inbox::next(mail, None) else {
                eprintln!("verification fence timeout");
                break;
            };
            self.complete(done, mail);
        }
    }
    fn resolve(
        db: &mut D,
        view: &mut Arc<Projection>,
        worlds: &BTreeMap<u64, World>,
        p: Principal,
        tx: SyncSender<Result<Admission>>,
    ) {
        let answer = db.resolve(&p).map(|(id, access)| {
            // Admission checks the freshly resolved access snapshot
            // and the live view. Publish both before signaling readiness.
            if *view.access != access {
                Arc::make_mut(view).access = Arc::new(access);
                for w in worlds.values() {
                    publish(&w.output, view, true);
                }
            }
            Admission {
                id,
                access: view.access.clone(),
            }
        });
        let _ = tx.try_send(answer);
    }
    fn admit(&mut self, job: Message, lag: Duration) {
        match job {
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
                Self::resolve(&mut self.db, &mut self.view, &self.worlds, p, tx);
            }
            _ => {}
        }
    }
    fn run(&mut self, mail: &Mailbox, lag: Duration) {
        let mut due = Instant::now();
        let mut warn = due;
        let mut pending_cursor = 0;
        loop {
            if Instant::now() >= due {
                if let Some(check) = self.lane.recheck
                    && self.lane.in_flight == 0
                    && self.lane.scan
                    && Inbox::quiet(mail)
                    && Instant::now() >= self.lane.rescan
                {
                    match self.db.pending_proof(&mut pending_cursor) {
                        Ok(Some(p)) => {
                            self.counters
                                .pending_backfill
                                .store(p.count, Ordering::Relaxed);
                            self.counters
                                .pending_since
                                .store(p.oldest, Ordering::Relaxed);
                            self.lane.backfill(p.id, p.pin, p.recording, check);
                        }
                        Ok(None) => {
                            self.lane.scan = false;
                            self.counters.pending_backfill.store(0, Ordering::Relaxed);
                            self.counters.pending_since.store(0, Ordering::Relaxed);
                        }
                        Err(e) => {
                            self.counters.errors.fetch_add(1, Ordering::Relaxed);
                            self.lane.defer_scan();
                            self.counters.deferred.fetch_add(1, Ordering::Relaxed);
                            eprintln!("pending verification read {e:#}");
                        }
                    }
                }
                if let Err(e) = self.reconcile(false).inspect_err(|_| {
                    self.counters.errors.fetch_add(1, Ordering::Relaxed);
                }) && Instant::now() >= warn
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
                    self.fence(mail);
                    break;
                }
                Next::Timeout => continue,
                Next::Verified(done) => {
                    self.complete(done, mail);
                    continue;
                }
                Next::Task(job) => job,
            };
            match job {
                #[cfg(feature = "test-support")]
                Message::Drain { ready, release } => {
                    self.fence(mail);
                    if ready.send(()).is_ok() {
                        let _ = release.recv_timeout(WAIT);
                    }
                }
                m @ (Message::Open { .. } | Message::Resolve(..)) => self.admit(m, lag),
                Message::Close(id) => self.close(id),
                Message::Job(id, job) => {
                    if !lag.is_zero() {
                        thread::sleep(lag)
                    }
                    let edit_seq = match &job {
                        Work::Zones(seq, _) | Work::Moderate(seq, _) => *seq,
                        _ => 0,
                    };
                    if let Err(e) = self.handle(mail, id, job).inspect_err(|_| {
                        self.counters.errors.fetch_add(1, Ordering::Relaxed);
                    }) && let Some(w) = self.worlds.get(&id)
                    {
                        failed_ack(&w.output, format!("{e:#}"), edit_seq);
                    }
                }
            }
        }
    }
}
type BootView = (MapId, Arc<Projection>);

fn wait_ready<T>(rx: Receiver<Result<T>>, timeout: Duration, operation: &str) -> Result<T> {
    rx.recv_timeout(timeout)
        .with_context(|| format!("storage {operation} timeout or worker stopped"))?
}

#[test]
fn stalled_boot_and_open_are_bounded() {
    for op in ["initialization", "open"] {
        let (_tx, rx) = mpsc::sync_channel::<Result<()>>(1);
        let error = wait_ready(rx, Duration::from_millis(2), op).unwrap_err();
        assert!(error.to_string().contains(op) && error.to_string().contains("timeout"));
    }
}

#[test]
fn superseded_zone_edit_converges_after_remote_overwrite() -> Result<()> {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/tests")
        .join(format!(
            "zone-seq-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("zones.db");

    let hub_a = StorageService::sqlite(&path, &[])?;
    let hub_b = StorageService::sqlite(&path, &[])?;
    let mut world_a = hub_a.world("bhop_seq", 7)?;
    let mut world_b = hub_b.world("bhop_seq", 7)?;
    let map = AdminPort::map(world_a.as_mut(), "bhop_seq", 7)?;
    world_a.account(AccountId(1), "test", "editor_a")?;
    world_b.account(AccountId(2), "test", "editor_b")?;

    let make_zone = |x: f32| Zone {
        kind: ZoneKind::Start,
        number: 0,
        branch: 0,
        track: 0,
        brush: 0,
        meta: Default::default(),
        spawn: None,
        speed_limit: 350.,
        bounds: carve_sim::Bounds::new(
            carve_sim::Vec3::new(x, -64., 0.),
            carve_sim::Vec3::new(x + 128., 64., 128.),
        ),
    };
    let layout_a = vec![make_zone(0.)];
    let layout_b = vec![make_zone(512.)];

    // Hub A commits edit A optimistically, without polling yet.
    world_a.moderate(Decision {
        actor: AccountId(1),
        reason: "edit a".into(),
        action: Action::Edit {
            map,
            zones: layout_a.clone(),
        },
    })?;
    assert_eq!(world_a.zones(map)?, layout_a);

    // Wait for Hub A's edit A to hit disk before Hub B overwrites it.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if Sqlite::open(&path)?.zones(map)? == layout_a {
            break;
        }
        ensure!(Instant::now() < deadline, "edit A did not reach disk");
        thread::sleep(Duration::from_millis(5));
    }

    // Hub B supersedes Hub A's edit with layout B before Hub A ever polls.
    world_b.moderate(Decision {
        actor: AccountId(2),
        reason: "edit b".into(),
        action: Action::Edit {
            map,
            zones: layout_b.clone(),
        },
    })?;
    loop {
        if Sqlite::open(&path)?.zones(map)? == layout_b {
            break;
        }
        ensure!(Instant::now() < deadline, "edit B did not reach disk");
        thread::sleep(Duration::from_millis(5));
    }

    // Hub A must drop its superseded optimistic zone_edit and converge to layout B.
    let mut converged = false;
    while Instant::now() < deadline {
        let _ = world_a.poll()?;
        if world_a.zones(map)? == layout_b {
            converged = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        converged,
        "Hub A remained stuck on superseded layout: {:?}",
        world_a.zones(map)?
    );

    drop((world_a, world_b, hub_a, hub_b));
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn older_failed_edit_preserves_newer_optimistic_zone_edit() -> Result<()> {
    let updates = Arc::new(Mutex::new(Updates::default()));
    let queue = Arc::new(Queue {
        mail: Mailbox::default(),
        thread: None,
        charged: Arc::new(AtomicUsize::new(0)),
        counters: Arc::new(Counters::default()),
    });
    let mut client = Client {
        endpoint: Arc::new(Endpoint {
            id: 0,
            scratch: false,
            queue,
        }),
        updates: updates.clone(),
        backend: Durability::Volatile,
    };
    let mut data = Arc::new(Projection::default());
    let newer = vec![Zone {
        kind: ZoneKind::Start,
        number: 0,
        branch: 0,
        track: 0,
        brush: 0,
        meta: Default::default(),
        spawn: None,
        speed_limit: 350.,
        bounds: carve_sim::Bounds::new(
            carve_sim::Vec3::new(0., -64., 0.),
            carve_sim::Vec3::new(128., 64., 128.),
        ),
    }];
    let mut edited = Some((2, newer.clone()));

    // Older edit seq=1 failed while seq=2 is still in flight -> surface error, keep seq=2.
    failed_ack(&updates, "stale failure".into(), 1);
    let err = client.poll(&mut data, &mut edited).unwrap_err();
    assert!(err.to_string().contains("stale failure"));
    assert_eq!(edited, Some((2, newer.clone())));

    // Non-edit failure (seq=0) also must not clear seq=2.
    failed_ack(&updates, "unrelated failure".into(), 0);
    assert!(client.poll(&mut data, &mut edited).is_err());
    assert_eq!(edited, Some((2, newer)));

    // Once seq=2 fails or completes, done_edit >= 2 clears edited cleanly.
    failed_ack(&updates, "edit 2 failed".into(), 2);
    assert!(client.poll(&mut data, &mut edited).is_err());
    assert_eq!(edited, None);
    Ok(())
}
