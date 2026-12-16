//! Compact, immutable read model for the active map. The worker publishes
//! snapshots, never a connection or a mutex guard into an SQL transaction.
use super::*;
use anyhow::{Context, bail};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

#[derive(Default, Clone)]
pub struct Projection {
    pub(crate) access: Access,
    pub(crate) identities: BTreeMap<AccountId, (String, String)>,
    pub(crate) catalog: Vec<(String, Option<MapId>)>,
    pub(crate) completed: BTreeSet<(AccountId, u8, MapId)>,
    pub(crate) boards: HashMap<Board, Vec<Record>>,
    pub(crate) splits: BTreeMap<RecordId, Arc<[Split]>>,
    pub(crate) captures: VecDeque<(RecordId, Arc<[u8]>)>,
    pub(crate) ghosts: VecDeque<(RecordId, Arc<[u8]>)>,
    pub(crate) tier: Option<MapTier>,
    pub(crate) zones: Vec<Zone>,
    pub(crate) newest: i64,
}

impl Projection {
    pub(crate) fn add(&mut self, record: Record, splits: Vec<Split>) {
        self.newest = self.newest.max(record.id.0);
        let b = record.run.board;
        if b.stage == 0 && b.track == 0 {
            self.completed
                .insert((record.run.player, b.style as u8, b.map));
        }
        if !splits.is_empty() {
            self.splits.insert(record.id, splits.into());
        }
        let board = self.boards.entry(b).or_default();
        let k = (record.run.elapsed_ns, record.id);
        let at = board.partition_point(|r| (r.run.elapsed_ns, r.id) < k);
        board.insert(at, record);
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
    fn board(&self, b: Board) -> &[Record] {
        self.boards.get(&b).map_or(&[], Vec::as_slice)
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
    fn request_media(&self, job: archive::Request) -> Result<()> {
        self.worker
            .as_ref()
            .context("no archive worker")?
            .send(worker::Work::Media(job))
    }
    fn mount(&mut self, revision: Revision) -> Result<()> {
        if let Some(w) = &self.worker {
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
            view.access.apply(&d.action);
            match d.action {
                Action::Tier { tier, .. } => view.tier = Some(tier),
                Action::Edit { zones, .. } => view.zones = zones,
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
            w.send(worker::Work::Resolve(p, tx))?;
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
                access: Arc::new(self.data.access.clone()),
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
        if let Some(w) = &self.worker {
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
        for (name, id) in &self.data.catalog {
            if !name
                .get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
            {
                continue;
            }
            out.total += 1;
            if id.is_none_or(|m| !self.data.completed.contains(&(p, style as u8, m))) {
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
        Ok(self.zone_edit.as_ref().unwrap_or(&self.data.zones).clone())
    }
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()> {
        self.verify_map(map)?;
        validate_zones(zones)?;
        if let Some(w) = &self.worker {
            w.send(worker::Work::Zones(zones.to_vec()))?;
            self.zone_edit = Some(zones.to_vec());
        } else {
            Arc::make_mut(&mut self.data).zones = zones.to_vec();
        }
        Ok(())
    }
    fn tier(&self, map: MapId) -> Result<Option<MapTier>> {
        self.verify_map(map)?;
        Ok(self.data.tier.clone())
    }
    fn set_tier(&mut self, map: MapId, tier: MapTier) -> Result<()> {
        self.verify_map(map)?;
        tier.validate()?;
        if let Some(w) = &self.worker {
            w.send(worker::Work::Tier(tier))?
        } else {
            Arc::make_mut(&mut self.data).tier = Some(tier);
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
            rows.retain(|r| r.run.player != p);
        }
        if let Some(next) = self
            .history
            .iter()
            .filter(|r| r.run.board == b && r.run.player == p)
            .min_by_key(|r| (r.run.elapsed_ns, r.id))
        {
            data.add(next.clone(), vec![]);
        } else if b.stage == 0 && b.track == 0 {
            data.completed.remove(&(p, b.style as u8, b.map));
        }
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
            if let Some(rows) = data.boards.get_mut(&run.board) {
                rows.retain(|r| r.run.player != p);
            }
            data.add(record, splits.to_vec());
        }
        Ok(v)
    }
    fn best(&self, b: Board, p: Option<AccountId>) -> Result<Option<Record>> {
        Ok(self
            .data
            .board(b)
            .iter()
            .find(|r| p.is_none_or(|p| r.run.player == p))
            .cloned())
    }
    fn top(&self, b: Board, offset: usize, count: usize) -> Result<Vec<Record>> {
        ensure!((1..=100).contains(&count), "invalid page size");
        Ok(self
            .data
            .board(b)
            .iter()
            .skip(offset)
            .take(count)
            .cloned()
            .collect())
    }
    fn rank(&self, b: Board, p: AccountId) -> Result<Ranking> {
        let rows = self.data.board(b);
        Ok(Ranking {
            total: rows.len(),
            personal: rows
                .iter()
                .enumerate()
                .find(|(_, r)| r.run.player == p)
                .map(|(i, r)| (i + 1, r.clone())),
        })
    }
    fn splits(&self, id: RecordId) -> Result<Vec<Split>> {
        Ok(self
            .data
            .splits
            .get(&id)
            .map_or_else(Vec::new, |v| v.to_vec()))
    }
    fn timeline(&self, id: RecordId, request: bool) -> Option<Arc<[u8]>> {
        if let Some((_, b)) = self.data.captures.iter().find(|(i, _)| *i == id) {
            return Some(b.clone());
        }
        if request && let Some(w) = &self.worker {
            let _ = w.send(worker::Work::Timeline(id));
        }
        None
    }
    fn ghost_ready(&self, id: RecordId, request: bool) -> Result<Option<bool>> {
        if let Some((_, b)) = self.data.ghosts.iter().find(|(i, _)| *i == id) {
            return Ok(Some(!b.is_empty()));
        }
        let Some(w) = &self.worker else {
            return Ok(Some(false));
        };
        if request {
            w.send(worker::Work::Ghost(id))?;
        }
        Ok(None)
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
