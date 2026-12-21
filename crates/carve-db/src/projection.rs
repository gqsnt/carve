//! Compact, immutable read model for the active map. The worker publishes
//! snapshots, never a connection or a mutex guard into an SQL transaction.
use super::*;
use anyhow::{Context, bail};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

/// Live projection reads on the calling thread, for isolated refresh measurements.
#[cfg(feature = "test-support")]
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub struct RankReads {
    pub ranks: usize,
    pub splits: usize,
    pub shared: usize,
}
#[cfg(feature = "test-support")]
thread_local! {
    static READS: std::cell::Cell<RankReads> = std::cell::Cell::default();
}
#[cfg(feature = "test-support")]
pub fn take_rank_reads() -> RankReads {
    READS.take()
}

#[derive(Clone, Default)]
pub(crate) struct Scores {
    pub rows: Vec<Record>,
    by_player: HashMap<AccountId, usize>,
    dirty: bool,
}
impl Scores {
    fn index(&mut self) {
        if !self.dirty {
            return;
        }
        self.rows.sort_unstable_by_key(|r| (r.run.elapsed_ns, r.id));
        self.by_player.clear();
        self.by_player
            .extend(self.rows.iter().enumerate().map(|(i, r)| (r.run.player, i)));
        self.dirty = false;
    }
}
type Completed = HashMap<MapId, Arc<BTreeSet<(AccountId, Style)>>>;
type Users = BTreeMap<AccountId, (String, String)>;
#[derive(Default, Clone)]
pub struct Projection {
    pub(crate) access: Arc<Access>,
    pub(crate) identities: Arc<Users>,
    pub(crate) renamed: Arc<HashMap<AccountId, String>>,
    pub(crate) catalog: Arc<[MapRow]>,
    pub(crate) epoch: i64,
    completed: Completed,
    // (distinct map completions, rank). Reindex only when the set
    // changes, never during admission or a policy-only refresh.
    standings: Arc<HashMap<AccountId, (u32, u32)>>,
    standings_dirty: bool,
    pub(crate) boards: HashMap<Board, Arc<Scores>>,
    pub(crate) splits: Arc<BTreeMap<RecordId, Arc<[Split]>>>,

    // Runs are append-only. A review publishes a full score reset, so only
    // exceptions to eligibility need to be retained for pinned viewers.
    pub(crate) unavailable: HashMap<MapId, Arc<BTreeSet<RecordId>>>,

    // Sparse: only current imported PBs need the immediate no-proof response.
    imported: Arc<BTreeSet<RecordId>>,
    pub(crate) ghosts: VecDeque<(RecordId, Arc<[u8]>)>,
    pub(crate) tier: HashMap<MapId, MapTier>,
    pub(crate) zones: HashMap<MapId, Arc<Vec<Zone>>>,
    pub(crate) newest: i64,
    pub(crate) through: HashMap<MapId, i64>,
}
impl Projection {
    fn set_tier(&mut self, map: MapId, tier: MapTier) {
        for row in Arc::make_mut(&mut self.catalog)
            .iter_mut()
            .filter(|r| r.id == Some(map))
        {
            row.tier = tier.tier;
        }
        self.tier.insert(map, tier);
    }
    fn completed(&self, map: MapId, player: PlayerId, style: Style) -> bool {
        self.completed
            .get(&map)
            .is_some_and(|s| s.contains(&(player, style)))
    }

    pub(crate) fn clear_scores(&mut self, map: MapId) {
        self.boards.retain(|b, rows| {
            if b.map != map {
                return true;
            }
            if !self.imported.is_empty() {
                let imported = Arc::make_mut(&mut self.imported);
                for r in &rows.rows {
                    imported.remove(&r.id);
                }
            }
            if !self.splits.is_empty() {
                let splits = Arc::make_mut(&mut self.splits);
                for r in &rows.rows {
                    splits.remove(&r.id);
                }
            }
            false
        });
        self.through.remove(&map);
        self.unavailable.remove(&map);
    }
    /// Called before indexing clears dirty flags. Only changed boards
    /// require rank work, even if the SQL signal names the whole map.
    pub(crate) fn pending_boards(&self) -> impl Iterator<Item = Board> + '_ {
        self.boards
            .iter()
            .filter_map(|(&b, t)| t.dirty.then_some(b))
    }
    pub(crate) fn indexed(&mut self) {
        if self.standings_dirty {
            let table = Arc::make_mut(&mut self.standings);
            let mut rows: Vec<_> = table
                .iter_mut()
                .map(|(&id, (count, rank))| (std::cmp::Reverse(*count), id, rank))
                .collect();
            rows.sort_unstable_by_key(|r| (r.0, r.1));
            for (i, (_, _, rank)) in rows.into_iter().enumerate() {
                *rank = (i + 1) as u32;
            }
            self.standings_dirty = false;
        }
        for rows in self.boards.values_mut() {
            if rows.dirty {
                Arc::make_mut(rows).index()
            }
        }
    }
    pub(crate) fn complete(&mut self, map: MapId, id: AccountId, style: Style) {
        let set = self.completed.entry(map).or_default();
        if !set.contains(&(id, style)) {
            Arc::make_mut(set).insert((id, style));
            if id.0 > 0 && style == Style::Normal {
                Arc::make_mut(&mut self.standings).entry(id).or_default().0 += 1;
                self.standings_dirty = true;
            }
        }
    }
    fn forget(&mut self, id: AccountId, style: Style) {
        if id.0 > 0 && style == Style::Normal {
            let table = Arc::make_mut(&mut self.standings);
            if let Some((count, _)) = table.get_mut(&id) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    table.remove(&id);
                }
                self.standings_dirty = true;
            }
        }
    }
    pub(crate) fn clear_completed(&mut self, filter: Option<MapId>) {
        if let Some(m) = filter {
            if let Some(rows) = self.completed.remove(&m) {
                for &(id, style) in rows.iter() {
                    self.forget(id, style);
                }
            }
        } else {
            self.completed.clear();
            self.standings = Arc::default();
        }
    }
    pub(crate) fn add(&mut self, record: Record, splits: Vec<Split>) {
        let id = record.id;
        if record.provenance == Provenance::LegacyImported {
            Arc::make_mut(&mut self.imported).insert(id);
        }
        self.newest = self.newest.max(id.0);
        let b = record.run.board;
        let through = self.through.entry(b.map).or_default();
        *through = (*through).max(id.0);
        let player = record.run.player;
        if b.stage == 0 && b.track == 0 {
            self.complete(b.map, player, b.style)
        }
        let table = Arc::make_mut(self.boards.entry(b).or_default());
        if let Some(&i) = table.by_player.get(&player) {
            let old = std::mem::replace(&mut table.rows[i], record);
            if old.provenance == Provenance::LegacyImported {
                Arc::make_mut(&mut self.imported).remove(&old.id);
            }
            if self.splits.contains_key(&old.id) {
                Arc::make_mut(&mut self.splits).remove(&old.id);
            }
        } else {
            table.by_player.insert(player, table.rows.len());
            table.rows.push(record);
        }
        table.dirty = true;
        if !splits.is_empty() {
            Arc::make_mut(&mut self.splits).insert(id, splits.into());
        }
    }
    fn named(&self, r: &Record) -> Record {
        let mut r = r.clone();
        if let Some(name) = self.renamed.get(&r.run.player) {
            r.name.clone_from(name);
        }
        r
    }
    fn at(&self, b: Board, id: AccountId) -> Option<(usize, Record)> {
        let t = self.boards.get(&b)?;
        let &i = t.by_player.get(&id)?;
        Some((i + 1, self.named(t.rows.get(i)?)))
    }
    pub(crate) fn remember(&mut self, id: RecordId, bytes: Vec<u8>) {
        self.ghosts.retain(|(old, _)| *old != id);
        let mut size = self.ghosts.iter().map(|(_, b)| b.len()).sum::<usize>() + bytes.len();
        while size > 4 * 1024 * 1024 || self.ghosts.len() >= 32 {
            let Some((_, b)) = self.ghosts.pop_front() else {
                break;
            };
            size -= b.len();
        }
        self.ghosts.push_back((id, bytes.into()));
    }
    pub(crate) fn board(&self, b: Board) -> &[Record] {
        self.boards.get(&b).map_or(&[], |t| t.rows.as_slice())
    }
}

/// SQL-free server-side facade. Volatile sessions use the exact same
/// projections and update them immediately without an SQL backend.
pub(crate) struct Live {
    pub(crate) worker: Option<worker::Client>,
    pub(crate) data: Arc<Projection>,
    pub(crate) map: MapId,
    pub(crate) port: Option<BatchPort>,
    pub(crate) names: BTreeMap<AccountId, (String, String)>,
    pub(crate) zone_edit: Option<(u64, Vec<Zone>)>,
    pub(crate) next_edit: u64,
    pub(crate) dirty: Revisions,
    pub(crate) directory: std::cell::RefCell<BTreeMap<Principal, AccountId>>,
    pub(crate) name: String,
    pub(crate) revision: u32,
    pub(crate) reviews: BTreeMap<RecordId, authority::Eligibility>,
    pub(crate) saved_splits: BTreeMap<RecordId, Arc<[Split]>>,
    pub(crate) history: Vec<Record>,
}
impl Live {
    fn volatile_record(&self, id: RecordId) -> Result<&Record> {
        use authority::Eligibility::{Invalidated, PendingReview};
        ensure!(
            !matches!(self.reviews.get(&id), Some(PendingReview | Invalidated)),
            "record unavailable"
        );
        let at = self
            .history
            .binary_search_by_key(&id.0, |row| row.id.0)
            .ok()
            .context("no volatile run")?;
        Ok(&self.history[at])
    }

    fn volatile_id(&self, p: Principal) -> Result<AccountId> {
        let mut directory = self
            .directory
            .try_borrow_mut()
            .context("identity directory in use")?;
        // Volatile test and practice worlds do not have a SQL worker.
        let next = self
            .names
            .keys()
            .chain(self.data.identities.keys())
            .chain(directory.values())
            .map(|i| i.0)
            .max()
            .unwrap_or_default()
            .max(0)
            .checked_add(1)
            .context("account space exhausted")?;
        let id = *directory.entry(p).or_insert(AccountId(next));

        Ok(id)
    }

    fn verify_map(&self, m: MapId) -> Result<()> {
        ensure!(m == self.map, "inactive map");
        Ok(())
    }
}
impl BoardReader for Live {
    fn retains_replay(&self, record: &Record) -> Result<bool> {
        let map = record.run.board.map;
        if self.worker.is_some() {
            return Ok(self
                .data
                .unavailable
                .get(&map)
                .is_some_and(|ids| !ids.contains(&record.id)));
        }
        Ok(self.map == map && self.volatile_record(record.id).is_ok())
    }

    fn best(&self, b: Board, p: Option<AccountId>) -> Result<Option<Record>> {
        Ok(match p {
            Some(id) => self.data.at(b, id).map(|(_, r)| r),
            None => self.data.board(b).first().map(|r| self.data.named(r)),
        })
    }
    fn top(&self, b: Board, offset: usize, count: usize) -> Result<Vec<Record>> {
        ensure!((1..=100).contains(&count), "invalid page size");
        Ok(self
            .data
            .board(b)
            .iter()
            .skip(offset)
            .take(count)
            .map(|r| self.data.named(r))
            .collect())
    }
    fn player_rank(&self, b: Board, query: &str) -> Result<Option<usize>> {
        ensure!(valid_text(query, 48), "invalid search");
        Ok(self
            .data
            .board(b)
            .iter()
            .position(|row| {
                let name = self.data.renamed.get(&row.run.player).unwrap_or(&row.name);
                name.as_bytes()
                    .windows(query.len())
                    .any(|s| s.eq_ignore_ascii_case(query.as_bytes()))
            })
            .map(|i| i + 1))
    }
    fn rank(&self, b: Board, p: AccountId) -> Result<Ranking> {
        #[cfg(feature = "test-support")]
        READS.with(|cell| {
            let mut r = cell.get();
            r.ranks += 1;
            cell.set(r);
        });
        Ok(Ranking {
            total: self.data.board(b).len(),
            personal: self.data.at(b, p),
        })
    }
    fn board_standing(&self, board: Board, player: PlayerId) -> Result<Standing<'_>> {
        #[cfg(feature = "test-support")]
        READS.with(|cell| {
            let mut r = cell.get();
            r.ranks += 1;
            cell.set(r);
        });
        let table = self.data.boards.get(&board);
        let rows = table.map_or(&[][..], |t| t.rows.as_slice());
        let world = rows.first().map(|r| Leader {
            id: r.id,
            player: r.run.player,
            ns: r.run.elapsed_ns,
            name: self
                .data
                .renamed
                .get(&r.run.player)
                .unwrap_or(&r.name)
                .as_str()
                .into(),
            provenance: r.provenance,
        });
        let personal = table.and_then(|t| {
            let &i = t.by_player.get(&player)?;
            let r = rows.get(i)?;
            Some((i + 1, r.id, r.run.elapsed_ns))
        });
        Ok(Standing {
            world,
            total: rows.len(),
            personal,
        })
    }
    fn tier_value(&self, map: MapId) -> Result<Option<u8>> {
        self.verify_map(map)?;
        Ok(self.data.tier.get(&map).and_then(|v| v.tier))
    }
    fn shared_splits(&self, id: RecordId) -> Result<Option<Arc<[Split]>>> {
        #[cfg(feature = "test-support")]
        READS.with(|cell| {
            let mut r = cell.get();
            r.shared += 1;
            cell.set(r);
        });
        Ok(self.data.splits.get(&id).cloned())
    }
    fn splits(&self, id: RecordId) -> Result<Vec<Split>> {
        #[cfg(feature = "test-support")]
        READS.with(|cell| {
            let mut r = cell.get();
            r.splits += 1;
            cell.set(r);
        });
        Ok(self
            .data
            .splits
            .get(&id)
            .map_or_else(Vec::new, |v| v.to_vec()))
    }
    fn stage_times(&self, board: Board, player: PlayerId) -> Result<(Option<u64>, Option<u64>)> {
        let Some(t) = self.data.boards.get(&board) else {
            return Ok((None, None));
        };
        let time = |r: &Record| r.run.elapsed_ns;
        Ok((
            t.rows.first().map(time),
            t.by_player
                .get(&player)
                .and_then(|&i| t.rows.get(i))
                .map(time),
        ))
    }
    fn tier(&self, map: MapId) -> Result<Option<MapTier>> {
        self.verify_map(map)?;
        Ok(self.data.tier.get(&map).cloned())
    }
    fn map_progress(
        &self,
        player: AccountId,
        style: Style,
        visit: &mut dyn FnMut(&str, Option<u8>, bool),
    ) -> Result<()> {
        for row in self.data.catalog.iter() {
            let finished = row
                .id
                .is_some_and(|m| self.data.completed(m, player, style));
            visit(&row.name, row.tier, finished);
        }
        Ok(())
    }
    fn zones(&self, map: MapId) -> Result<Vec<Zone>> {
        self.verify_map(map)?;
        Ok(self
            .zone_edit
            .as_ref()
            .map(|(_, zones)| zones)
            .or_else(|| self.data.zones.get(&map).map(Arc::as_ref))
            .cloned()
            .unwrap_or_default())
    }
    fn standing(&self, id: AccountId) -> Option<u32> {
        self.data.standings.get(&id).map(|(_, rank)| *rank)
    }
    fn access(&self) -> Option<&Access> {
        Some(&self.data.access)
    }
    fn lookup(&self, p: Principal) -> Result<Lookup> {
        p.validate()?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if let Some(w) = &self.worker {
            w.resolve(p, tx)?;
        } else {
            let id = self.volatile_id(p)?;
            let _ = tx.try_send(Ok(Admission {
                id,
                access: self.data.access.clone(),
            }));
        }
        Ok(Lookup(rx))
    }

    fn catalog_index(&self) -> Result<Arc<[MapRow]>> {
        Ok(self.data.catalog.clone())
    }
    fn completed(&self, map: MapId, player: PlayerId, style: Style) -> Result<bool> {
        Ok(self.data.completed(map, player, style))
    }
    fn existing_map(&self, name: &str, directory: u32) -> Result<Option<MapId>> {
        Ok((self.name == name && self.revision == directory).then_some(self.map))
    }
}

impl RecordSink for Live {
    fn submit(&mut self, run: Run, splits: &[Split], replay: Option<&[u8]>) -> Result<Outcome> {
        ensure!(
            self.worker.is_none(),
            "persistent submissions require the record queue"
        );
        self.verify_map(run.board.map)?;
        validate_attempt(&run, splits, replay)?;
        let p = run.player;
        let name = self
            .names
            .get(&p)
            .or_else(|| self.data.identities.get(&p))
            .context("unknown player")?
            .1
            .clone();
        let previous = self.best(run.board, Some(p))?;
        let world = self.best(run.board, None)?;
        let data = Arc::make_mut(&mut self.data);
        let id = RecordId(data.newest.checked_add(1).context("run ID overflow")?);
        data.newest = id.0;
        let v = outcome(run, id, previous.as_ref(), world.as_ref());
        let record = Record {
            run,
            id,
            name,
            provenance: Provenance::VerifiedCarve,
        };
        self.history.push(record.clone());
        if !splits.is_empty() {
            self.saved_splits.insert(id, splits.into());
        }
        if let Some(bytes) = replay {
            data.remember(id, bytes.to_vec())
        }
        if v.saved.is_some() {
            // Publish volatile board updates through the same change signal
            // as durable writes, including PB rank changes for other runners.
            self.dirty.score(run.board);
            data.add(record, splits.to_vec());
            data.indexed();
        }
        Ok(v)
    }
    fn writer(&mut self) -> Option<BatchPort> {
        self.port.take()
    }
    fn commit(&mut self, batch: &[Submission]) -> Result<Vec<Outcome>> {
        self.commit_checked(batch, RecordGate::candidates(batch, self.map)?)
    }

    fn submit_capture(
        &mut self,
        run: Run,
        splits: &[Split],
        replay: Option<&[u8]>,
        _inputs: Option<&[u8]>,
    ) -> Result<Outcome> {
        // Volatile practice keeps only playback. Ranked writes go through
        // commit_checked on a durable worker with explicit retention.
        self.submit(run, splits, replay)
    }
    fn commit_checked(
        &mut self,
        batch: &[Submission],
        gate: RecordGate<'_>,
    ) -> Result<Vec<Outcome>> {
        gate.check_batch(batch)?;
        ensure!(
            self.worker.is_none() && !gate.ranked(),
            "use asynchronous record port"
        );
        // Validate the entire volatile batch before exposing any row.
        self.data
            .newest
            .checked_add(i64::try_from(batch.len())?)
            .context("run ID overflow")?;
        for s in batch {
            self.verify_map(s.run.board.map)?;
            validate_attempt(&s.run, &s.splits, s.replay.as_deref())?;
            ensure!(
                s.inputs.is_none() && !s.retention.require_cgh && !s.retention.require_revision,
                "durable media required"
            );
            ensure!(
                self.names.contains_key(&s.run.player)
                    || self.data.identities.contains_key(&s.run.player),
                "unknown player"
            );
        }
        batch
            .iter()
            .map(|s| self.submit(s.run, &s.splits, s.replay.as_deref()))
            .collect()
    }
}

impl AdminPort for Live {
    fn account(&mut self, id: AccountId, provider: &str, name: &str) -> Result<()> {
        validate_account(id, provider, name)?;
        if let Some((bound, prev)) = self
            .names
            .get(&id)
            .or_else(|| self.data.identities.get(&id))
        {
            ensure!(
                bound == provider,
                "account already bound to another provider"
            );
            if prev == name {
                return Ok(());
            }
        }
        if let Some(w) = &self.worker
            && !w.scratch()
        {
            w.send(worker::Work::Account(id, provider.into(), name.into()))?;
        }
        self.names.insert(id, (provider.into(), name.into()));
        Ok(())
    }
    fn provisioned(&self, id: AccountId) -> bool {
        self.data
            .identities
            .get(&id)
            .is_some_and(|(provider, _)| provider != "legacy")
    }
    fn moderate(&mut self, d: Decision) -> Result<()> {
        d.validate()?;
        if let Action::Ban { target, .. } | Action::Mute { target, .. } = d.action {
            ensure!(!self.data.access.erased(target), "account erased");
        }
        if let Action::Edit { map, .. } | Action::Tier { map, .. } = &d.action {
            self.verify_map(*map)?;
        }
        if let Some(w) = &self.worker {
            let zones = if let Action::Edit { zones, .. } = &d.action {
                Some(zones.clone())
            } else {
                None
            };
            let seq = if zones.is_some() {
                self.next_edit + 1
            } else {
                0
            };
            w.send(worker::Work::Moderate(seq, d))?;
            if let Some(zones) = zones {
                self.next_edit = seq;
                self.zone_edit = Some((seq, zones));
            }
        } else {
            let view = Arc::make_mut(&mut self.data);
            Arc::make_mut(&mut view.access).apply(&d.action);
            match d.action {
                Action::Tier { tier, map } => {
                    view.set_tier(map, tier);
                    self.dirty.tier = true;
                }
                Action::Edit { zones, map } => {
                    view.zones.insert(map, Arc::new(zones));
                    self.dirty.course = true;
                }
                Action::Report { .. } => {
                    bail!("moderation notes require persistent storage")
                }
                _ => self.dirty.policy = true,
            }
        }
        Ok(())
    }
    fn set_tier(&mut self, map: MapId, tier: MapTier) -> Result<()> {
        self.verify_map(map)?;
        tier.validate()?;
        if let Some(w) = &self.worker {
            w.send(worker::Work::Tier(tier))?
        } else {
            Arc::make_mut(&mut self.data).set_tier(map, tier);
            self.dirty.tier = true;
        }
        Ok(())
    }
    fn review(
        &mut self,
        id: RecordId,
        actor: AccountId,
        status: authority::Eligibility,
        reason: &str,
    ) -> Result<()> {
        ensure!(valid_text(reason, 512), "provide a reason");
        if let Some(w) = &self.worker {
            return w.send(worker::Work::Review(id, actor, status, reason.into()));
        }
        let gone = self
            .history
            .iter()
            .find(|r| r.id == id)
            .context("unknown volatile run")?;
        use authority::Eligibility::{Active, Invalidated, PendingReview, Restored};
        let current = self.reviews.get(&id).copied().unwrap_or(Active);
        // Keep volatile reviews consistent with the v9 invalidation trigger.
        ensure!(
            matches!(
                (current, status),
                (Active | Restored, PendingReview | Invalidated)
                    | (PendingReview, Active | Invalidated)
                    | (Invalidated, Active | Restored)
                    | (Restored, Active)
            ),
            "invalid eligibility transition"
        );
        self.reviews.insert(id, status);
        let b = gone.run.board;
        self.dirty.score(b);
        let p = gone.run.player;
        let data = Arc::make_mut(&mut self.data);
        if let Some(rows) = data.boards.get_mut(&b) {
            let rows = Arc::make_mut(rows);
            if let Some(&i) = rows.by_player.get(&p) {
                Arc::make_mut(&mut data.splits).remove(&rows.rows[i].id);
            }
            rows.rows.retain(|r| r.run.player != p);
            rows.dirty = true;
            rows.index();
        }
        if let Some(next) = self
            .history
            .iter()
            .filter(|r| {
                r.run.board == b
                    && r.run.player == p
                    && !matches!(self.reviews.get(&r.id), Some(PendingReview | Invalidated))
            })
            .min_by_key(|r| (r.run.elapsed_ns, r.id))
        {
            data.add(
                next.clone(),
                self.saved_splits
                    .get(&next.id)
                    .map_or_else(Vec::new, |v| v.to_vec()),
            );
        } else if b.stage == 0
            && b.track == 0
            && let Some(done) = data.completed.get_mut(&b.map)
            && Arc::make_mut(done).remove(&(p, b.style))
        {
            data.forget(p, b.style);
        }
        data.indexed();
        Ok(())
    }
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()> {
        self.verify_map(map)?;
        validate_zones(zones)?;
        if let Some(w) = &self.worker {
            let seq = self.next_edit + 1;
            w.send(worker::Work::Zones(seq, zones.to_vec()))?;
            self.next_edit = seq;
            self.zone_edit = Some((seq, zones.to_vec()));
        } else {
            Arc::make_mut(&mut self.data)
                .zones
                .insert(map, Arc::new(zones.to_vec()));
            self.dirty.course = true;
        }
        Ok(())
    }
    fn map(&mut self, name: &str, directory: u32) -> Result<MapId> {
        self.existing_map(name, directory)?.context("inactive map")
    }
    fn map_gameplay(&mut self, name: &str, directory: u32, _: Hash) -> Result<MapId> {
        self.map(name, directory)
    }
    fn mount(&mut self, revision: Revision) -> Result<Option<Hash>> {
        if let Some(w) = &self.worker
            && !w.scratch()
        {
            w.send(worker::Work::Mount(revision))?;
        }
        Ok(None)
    }

    fn unmount(&mut self, content: ContentIdentity) {
        if let Some(w) = &self.worker
            && !w.scratch()
        {
            // The final endpoint close releases any pin when the queue is full.
            let _ = w.send(worker::Work::Unmount(content));
        }
    }
    fn resolve(&mut self, p: &Principal) -> Result<(AccountId, Access)> {
        p.validate()?;
        ensure!(self.worker.is_none(), "use asynchronous identity lookup");
        Ok((self.volatile_id(p.clone())?, (*self.data.access).clone()))
    }
}

impl MediaReader for Live {
    fn read_media(&self, media: archive::MediaId) -> Result<archive::Media> {
        ensure!(self.worker.is_none(), "use asynchronous media request");
        let archive::MediaId::Record(id) = media else {
            bail!("no incident archive")
        };
        let record = self.volatile_record(id)?;
        let (_, frames) = self
            .data
            .ghosts
            .iter()
            .find(|(k, _)| *k == id)
            .context("no volatile ghost")?;
        let media = archive::Media::Record {
            record: record.clone(),
            splits: self
                .saved_splits
                .get(&id)
                .map_or_else(Vec::new, |v| v.to_vec()),
            ghost: frames.clone(),
            inputs: None,
        };
        Ok(media)
    }
    fn request_media(&self, job: archive::Request) -> Result<()> {
        if let Some(worker) = &self.worker {
            return worker.send(worker::Work::Media(job));
        }
        (job.done)(self.read_media(job.id));
        Ok(())
    }
    fn replay(&self, id: RecordId) -> Result<Vec<u8>> {
        if self.data.imported.contains(&id) {
            Provenance::LegacyImported.check_media()?;
        }
        if let Some((_, frames)) = self.data.ghosts.iter().find(|(k, _)| *k == id) {
            ensure!(!frames.is_empty(), "ghost unavailable");
            return Ok(frames.to_vec());
        }
        if let Some(w) = &self.worker {
            w.send(worker::Work::Ghost(id))?;
            bail!("ghost requested from storage, retry shortly")
        }
        bail!("ghost unavailable")
    }
}

impl Backend for Live {
    fn durability(&self) -> Durability {
        self.worker
            .as_ref()
            .map_or(Durability::Volatile, |w| w.backend)
    }
    fn scratch(&self) -> bool {
        self.worker.as_ref().is_some_and(worker::Client::scratch)
    }
    fn is_alive(&self) -> bool {
        self.worker.as_ref().is_none_or(worker::Client::is_alive)
    }
    fn live(&self) -> bool {
        true
    }
    fn poll(&mut self) -> Result<bool> {
        Ok(self.poll_revisions()?.changed())
    }
    fn poll_revisions(&mut self) -> Result<Revisions> {
        let Some(w) = &mut self.worker else {
            let mut dirty = std::mem::take(&mut self.dirty);
            if dirty.changed() {
                let v = Arc::make_mut(&mut self.data);
                v.epoch = v.epoch.checked_add(1).context("epoch exhausted")?;
            }
            dirty.through = self.data.epoch;
            return Ok(dirty);
        };
        w.poll(&mut self.data, &mut self.zone_edit)
    }

    fn cursor(&self) -> Result<i64> {
        Ok(self.data.epoch)
    }
    fn changes(&mut self, after: i64) -> Result<Vec<(i32, i64, i64)>> {
        let epoch = self.data.epoch;
        Ok(if epoch > after {
            vec![(publication::RESET, self.map.0, epoch)]
        } else {
            vec![]
        })
    }
    fn project(&mut self, map: MapId) -> Result<Projection> {
        self.verify_map(map)?;
        Ok((*self.data).clone())
    }
    fn refresh(&mut self, data: &mut Projection, _scope: Refresh) -> Result<()> {
        // A live view is already coherent across all scopes.
        data.clone_from(&self.data);
        Ok(())
    }
}
