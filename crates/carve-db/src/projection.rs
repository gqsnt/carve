//! Compact, immutable read model for the active map. The worker publishes
//! snapshots, never a connection or a mutex guard into an SQL transaction.
use super::*;
use anyhow::{Context, bail};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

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
type Completed = HashMap<MapId, Arc<BTreeSet<(AccountId, u8)>>>;
type Users = BTreeMap<AccountId, (String, String)>;
#[derive(Default, Clone)]
pub struct Projection {
    pub(crate) access: Arc<Access>,
    pub(crate) identities: Arc<Users>,
    pub(crate) renamed: Arc<HashMap<AccountId, String>>,
    pub(crate) catalog: Arc<Vec<(String, Option<MapId>)>>,
    pub(crate) catalog_tiers: Arc<BTreeMap<String, u8>>,
    completed: Completed,
    // (distinct map completions, rank). Reindex only when the set
    // changes, never during admission or a policy-only refresh.
    standings: Arc<HashMap<AccountId, (u32, u32)>>,
    standings_dirty: bool,
    pub(crate) boards: HashMap<Board, Arc<Scores>>,
    pub(crate) splits: Arc<BTreeMap<RecordId, Arc<[Split]>>>,

    pub(crate) ghosts: VecDeque<(RecordId, Arc<[u8]>)>,
    pub(crate) tier: HashMap<MapId, MapTier>,
    pub(crate) zones: HashMap<MapId, Arc<Vec<Zone>>>,
    pub(crate) newest: i64,
    pub(crate) through: HashMap<MapId, i64>,
}
impl Projection {
    pub(crate) fn clear_scores(&mut self, map: MapId) {
        self.boards.retain(|b, rows| {
            if b.map != map {
                return true;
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
    pub(crate) fn complete(&mut self, map: MapId, id: AccountId, style: u8) {
        let set = self.completed.entry(map).or_default();
        if !set.contains(&(id, style)) {
            Arc::make_mut(set).insert((id, style));
            if id.0 > 0 && style == Style::Normal as u8 {
                Arc::make_mut(&mut self.standings).entry(id).or_default().0 += 1;
                self.standings_dirty = true;
            }
        }
    }
    fn forget(&mut self, id: AccountId, style: u8) {
        if id.0 > 0 && style == Style::Normal as u8 {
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
        self.newest = self.newest.max(id.0);
        let b = record.run.board;
        let through = self.through.entry(b.map).or_default();
        *through = (*through).max(id.0);
        let player = record.run.player;
        if b.stage == 0 && b.track == 0 {
            self.complete(b.map, player, b.style as u8)
        }
        let table = Arc::make_mut(self.boards.entry(b).or_default());
        if let Some(&i) = table.by_player.get(&player) {
            let old = std::mem::replace(&mut table.rows[i], record);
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
    pub(crate) zone_edit: Option<Vec<Zone>>,
    pub(crate) dirty: bool,
    pub(crate) directory: BTreeMap<Principal, AccountId>,
    pub(crate) history: Vec<Record>,
}
impl Live {
    fn verify_map(&self, m: MapId) -> Result<()> {
        ensure!(m == self.map, "inactive map");
        Ok(())
    }
}
impl BatchWriter for Live {
    fn commit(&mut self, _: &[Submission]) -> Result<Vec<Outcome>> {
        bail!("use asynchronous record port")
    }
}
impl Storage for Live {
    fn scratch(&self) -> bool {
        self.worker.as_ref().is_some_and(worker::Client::scratch)
    }
    fn request_media(&self, job: archive::Request) -> Result<()> {
        if let Some(worker) = &self.worker {
            return worker.send(worker::Work::Media(job));
        }
        let archive::MediaId::Record(id) = job.id else {
            bail!("no incident archive")
        };
        let at = self
            .history
            .binary_search_by_key(&id.0, |row| row.id.0)
            .ok()
            .context("no volatile run")?;
        let (_, frames) = self
            .data
            .ghosts
            .iter()
            .find(|(k, _)| *k == id)
            .context("no volatile ghost")?;
        let media = archive::Media::Record {
            record: self.history[at].clone(),
            splits: self.splits(id)?,
            ghost: frames.clone(),
            inputs: None,
        };
        (job.done)(Ok(media));
        Ok(())
    }
    fn mount(&mut self, revision: Revision) -> Result<()> {
        if let Some(w) = &self.worker
            && !w.scratch()
        {
            w.send(worker::Work::Mount(revision))?;
        }
        Ok(())
    }
    fn flag(
        &mut self,
        actor: AccountId,
        kind: &'static str,
        tick: u32,
        data: incident::Clip<'_>,
    ) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|w| w.flag(actor, kind, tick, data))
    }
    fn provisioned(&self, id: AccountId) -> bool {
        self.data
            .identities
            .get(&id)
            .is_some_and(|(provider, _)| provider != "legacy")
    }
    fn standing(&self, id: AccountId) -> Option<u32> {
        self.data.standings.get(&id).map(|(_, rank)| *rank)
    }
    fn access(&self) -> Option<&Access> {
        Some(&self.data.access)
    }
    fn moderate(&mut self, d: Decision) -> Result<()> {
        d.validate()?;
        if let Action::Edit { map, .. } | Action::Tier { map, .. } = &d.action {
            self.verify_map(*map)?;
        }
        if let Some(w) = &self.worker {
            let zones = if let Action::Edit { zones, .. } = &d.action {
                Some(zones.clone())
            } else {
                None
            };
            w.send(worker::Work::Moderate(d))?;
            if let Some(zones) = zones {
                self.zone_edit = Some(zones);
            }
        } else {
            let view = Arc::make_mut(&mut self.data);
            Arc::make_mut(&mut view.access).apply(&d.action);
            match d.action {
                Action::Tier { tier, map } => {
                    view.tier.insert(map, tier);
                }
                Action::Edit { zones, map } => {
                    view.zones.insert(map, Arc::new(zones));
                }
                Action::Report { .. } | Action::Flag { .. } => {
                    bail!("evidence requires persistent storage")
                }
                _ => {}
            }
            self.dirty = true;
        }
        Ok(())
    }
    fn live(&self) -> bool {
        true
    }
    fn writer(&mut self) -> Option<BatchPort> {
        self.port.take()
    }
    fn poll(&mut self) -> Result<bool> {
        let Some(w) = &mut self.worker else {
            return Ok(std::mem::take(&mut self.dirty));
        };
        w.poll(&mut self.data, &mut self.zone_edit)
    }
    fn backend(&self) -> &'static str {
        self.worker.as_ref().map_or("volatile", |w| w.backend)
    }
    fn map(&mut self, _: &str, _: u32) -> Result<MapId> {
        Ok(self.map)
    }
    fn lookup(&mut self, p: Principal) -> Result<Lookup> {
        p.validate()?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if let Some(w) = &self.worker {
            w.resolve(p, tx)?;
        } else {
            // Volatile test and practice worlds do not have a SQL worker.
            let next = self
                .names
                .keys()
                .chain(self.data.identities.keys())
                .chain(self.directory.values())
                .map(|i| i.0)
                .max()
                .unwrap_or_default()
                .max(0)
                .checked_add(1)
                .context("account space exhausted")?;
            let id = *self.directory.entry(p).or_insert(AccountId(next));
            let _ = tx.try_send(Ok(Admission {
                id,
                access: self.data.access.clone(),
            }));
        }
        Ok(Lookup(rx))
    }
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
    fn catalog(&mut self, _: &[String]) -> Result<()> {
        bail!("catalog is fixed for the active map")
    }
    fn maps_left(&self, p: AccountId, style: Style, prefix: &str) -> Result<Remaining> {
        ensure!(
            prefix.len() <= 128 && !prefix.chars().any(char::is_control),
            "bad prefix"
        );
        let mut out = Remaining {
            count: 0,
            total: 0,
            preview: vec![],
        };
        for (name, id) in self.data.catalog.iter() {
            if !name
                .get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
            {
                continue;
            }
            out.total += 1;
            if id.is_none_or(|m| {
                self.data
                    .completed
                    .get(&m)
                    .is_none_or(|s| !s.contains(&(p, style as u8)))
            }) {
                out.count += 1;
                if out.preview.len() < 5 {
                    out.preview.push(name.clone())
                }
            }
        }
        Ok(out)
    }
    fn zones(&self, map: MapId) -> Result<Vec<Zone>> {
        self.verify_map(map)?;
        Ok(self
            .zone_edit
            .as_ref()
            .or_else(|| self.data.zones.get(&map).map(Arc::as_ref))
            .cloned()
            .unwrap_or_default())
    }
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()> {
        self.verify_map(map)?;
        validate_zones(zones)?;
        if let Some(w) = &self.worker {
            w.send(worker::Work::Zones(zones.to_vec()))?;
            self.zone_edit = Some(zones.to_vec());
        } else {
            Arc::make_mut(&mut self.data)
                .zones
                .insert(map, Arc::new(zones.to_vec()));
        }
        Ok(())
    }
    fn tier(&self, map: MapId) -> Result<Option<MapTier>> {
        self.verify_map(map)?;
        Ok(self.data.tier.get(&map).cloned())
    }
    fn set_tier(&mut self, map: MapId, tier: MapTier) -> Result<()> {
        self.verify_map(map)?;
        tier.validate()?;
        if let Some(w) = &self.worker {
            w.send(worker::Work::Tier(tier))?
        } else {
            Arc::make_mut(&mut self.data).tier.insert(map, tier);
        }
        Ok(())
    }
    fn invalidate(&mut self, id: RecordId, actor: AccountId, reason: &str) -> Result<()> {
        ensure!(valid_text(reason, 512), "provide a reason");
        if let Some(w) = &self.worker {
            return w.send(worker::Work::Invalidate(id, actor, reason.into()));
        }
        let at = self
            .history
            .iter()
            .position(|r| r.id == id)
            .context("unknown volatile run")?;
        let gone = self.history.remove(at);
        self.dirty = true;
        let b = gone.run.board;
        let p = gone.run.player;
        let data = Arc::make_mut(&mut self.data);
        if let Some(rows) = data.boards.get_mut(&b) {
            let rows = Arc::make_mut(rows);
            rows.rows.retain(|r| r.run.player != p);
            rows.dirty = true;
            rows.index();
        }
        if let Some(next) = self
            .history
            .iter()
            .filter(|r| r.run.board == b && r.run.player == p)
            .min_by_key(|r| (r.run.elapsed_ns, r.id))
        {
            data.add(next.clone(), vec![]);
        } else if b.stage == 0
            && b.track == 0
            && let Some(done) = data.completed.get_mut(&b.map)
            && Arc::make_mut(done).remove(&(p, b.style as u8))
        {
            data.forget(p, b.style as u8);
        }
        data.indexed();
        Ok(())
    }
    fn submit(&mut self, run: Run, splits: &[Split], replay: Option<&[u8]>) -> Result<Outcome> {
        ensure!(
            self.worker.is_none(),
            "persistent submissions require the record queue"
        );
        self.verify_map(run.board.map)?;
        validate_attempt(run, splits, replay)?;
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
        let record = Record { run, id, name };
        self.history.push(record.clone());
        if let Some(bytes) = replay {
            data.remember(id, bytes.to_vec())
        }
        if v.saved.is_some() {
            // Publish volatile board updates through the same change signal
            // as durable writes, including PB rank changes for other runners.
            self.dirty = true;
            data.add(record, splits.to_vec());
            data.indexed();
        }
        Ok(v)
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
    fn rank(&self, b: Board, p: AccountId) -> Result<Ranking> {
        Ok(Ranking {
            total: self.data.board(b).len(),
            personal: self.data.at(b, p),
        })
    }
    fn splits(&self, id: RecordId) -> Result<Vec<Split>> {
        Ok(self
            .data
            .splits
            .get(&id)
            .map_or_else(Vec::new, |v| v.to_vec()))
    }
    fn replay(&self, id: RecordId) -> Result<Vec<u8>> {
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
