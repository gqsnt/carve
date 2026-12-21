//! Storage capabilities. Worlds own a Store, while readers need only a
//! projection and replay preparation needs only permission to fetch media.
use super::*;
use std::{borrow::Cow, collections::HashSet, sync::Arc};

/// The union of changes since the subscriber last consumed a projection.
/// Each board or account is included at most once, even when the worker
/// replaces several unread projections. Scope is local to the mounted map.
#[derive(Default, Debug)]
pub struct Revisions {
    pub(crate) through: i64,
    pub(crate) policy: bool,
    pub(crate) course: bool,
    pub(crate) tier: bool,
    pub(crate) reset: bool,
    full: bool,
    boards: HashSet<Board>,
    accounts: HashSet<AccountId>,
}
impl Revisions {
    pub(crate) fn access(policy: bool) -> Self {
        Self {
            policy,
            ..Default::default()
        }
    }
    pub fn all() -> Self {
        Self {
            full: true,
            ..Default::default()
        }
    }
    pub fn through(&self) -> i64 {
        self.through
    }
    pub fn changed(&self) -> bool {
        self.policy() || self.course() || self.ranks()
    }
    pub fn policy(&self) -> bool {
        self.full || self.policy
    }
    pub fn course(&self) -> bool {
        self.full || self.course
    }
    pub fn tier(&self) -> bool {
        self.full || self.tier
    }
    pub fn ranks(&self) -> bool {
        self.tier() || self.reset || !self.boards.is_empty() || !self.accounts.is_empty()
    }
    pub fn board(&self, board: Board) -> bool {
        self.full || self.reset || self.boards.contains(&board)
    }
    pub fn account(&self, id: AccountId) -> bool {
        self.full || self.accounts.contains(&id)
    }
    // A disconnected or slow consumer cannot accumulate an unbounded
    // history. A complete refresh at the new cursor is always safe.
    fn bound(&mut self) {
        if self.boards.len() + self.accounts.len() > 512 {
            self.full = true;
            self.boards.clear();
            self.accounts.clear();
        }
    }
    pub(crate) fn score(&mut self, board: Board) {
        if !self.full && !self.reset {
            self.boards.insert(board);
            self.bound();
        }
    }
    pub(crate) fn rename(&mut self, id: AccountId) {
        if !self.full {
            self.accounts.insert(id);
            self.bound();
        }
    }
    pub(crate) fn merge(&mut self, other: &Self) {
        self.full |= other.full;
        self.policy |= other.policy;
        self.course |= other.course;
        self.tier |= other.tier;
        self.reset |= other.reset;
        for &b in &other.boards {
            self.score(b);
        }
        for &id in &other.accounts {
            self.rename(id);
        }
    }
}

/// A live projection borrows the holder's display name. SQL-backed
/// offline callers can provide the same facts from owned rows.
pub struct Leader<'a> {
    pub id: RecordId,
    pub player: AccountId,
    pub ns: u64,
    pub name: Cow<'a, str>,
    pub provenance: Provenance,
}
pub struct Standing<'a> {
    pub world: Option<Leader<'a>>,
    pub total: usize,
    pub personal: Option<(usize, RecordId, u64)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Durability {
    Volatile,
    SqliteWal,
    Postgres,
}
impl std::fmt::Display for Durability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Volatile => "volatile",
            Self::SqliteWal => "sqlite-wal",
            Self::Postgres => "postgres",
        })
    }
}

/// Names and their search keys are allocated once at publication.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapRow {
    pub name: String,
    pub folded: String,
    pub id: Option<MapId>,
    pub tier: Option<u8>,
}
impl MapRow {
    pub fn new(name: String, id: Option<MapId>, tier: Option<u8>) -> Result<Self> {
        ensure!(
            valid_text(&name, 256) && tier.is_none_or(|t| (1..=8).contains(&t)),
            "invalid map row"
        );
        Ok(Self {
            folded: name.to_ascii_lowercase(),
            name,
            id,
            tier,
        })
    }

    pub(crate) fn index(mut rows: Vec<Self>) -> Arc<[Self]> {
        rows.sort_unstable_by(|a, b| a.folded.cmp(&b.folded).then_with(|| a.name.cmp(&b.name)));
        rows.into()
    }
}

/// All operations on a live projection are SQL-free. Lookup returns a
/// ticket so the caller can poll for a resolved identity on another tick.
pub trait BoardReader: Send {
    /// Is an already loaded run still eligible, independently of its rank?
    fn retains_replay(&self, record: &Record) -> Result<bool>;
    fn best(&self, board: Board, player: Option<PlayerId>) -> Result<Option<Record>>;
    fn top(&self, board: Board, offset: usize, count: usize) -> Result<Vec<Record>>;
    /// First matching player in board order. Rank is one-based.
    fn player_rank(&self, board: Board, query: &str) -> Result<Option<usize>>;
    fn rank(&self, board: Board, player: PlayerId) -> Result<Ranking>;
    fn splits(&self, record: RecordId) -> Result<Vec<Split>>;
    fn shared_splits(&self, id: RecordId) -> Result<Option<Arc<[Split]>>> {
        let line = self.splits(id)?;
        Ok((!line.is_empty()).then(|| Arc::from(line)))
    }
    fn board_standing(&self, board: Board, player: PlayerId) -> Result<Standing<'_>> {
        let world = self.best(board, None)?.map(|r| Leader {
            id: r.id,
            player: r.run.player,
            ns: r.run.elapsed_ns,
            name: Cow::Owned(r.name),
            provenance: r.provenance,
        });
        let r = self.rank(board, player)?;
        Ok(Standing {
            world,
            total: r.total,
            personal: r.personal.map(|(i, r)| (i, r.id, r.run.elapsed_ns)),
        })
    }
    fn tier_value(&self, map: MapId) -> Result<Option<u8>> {
        Ok(self.tier(map)?.and_then(|v| v.tier))
    }
    fn stage_times(&self, board: Board, player: PlayerId) -> Result<(Option<u64>, Option<u64>)> {
        Ok((
            self.best(board, None)?.map(|r| r.run.elapsed_ns),
            self.best(board, Some(player))?.map(|r| r.run.elapsed_ns),
        ))
    }
    fn tier(&self, map: MapId) -> Result<Option<MapTier>>;
    fn catalog_index(&self) -> Result<Arc<[MapRow]>>;
    fn catalog(&self) -> Result<Vec<String>> {
        Ok(self
            .catalog_index()?
            .iter()
            .map(|r| r.name.clone())
            .collect())
    }
    fn map_progress(
        &self,
        player: PlayerId,
        style: Style,
        visit: &mut dyn FnMut(&str, Option<u8>, bool),
    ) -> Result<()>;
    fn completed(&self, map: MapId, player: PlayerId, style: Style) -> Result<bool>;
    fn zones(&self, map: MapId) -> Result<Vec<Zone>>;
    /// Main-course completions in normal style, descending. Stable
    /// account IDs break ties. Zero completions have no rank.
    fn standing(&self, player: AccountId) -> Option<u32>;
    fn access(&self) -> Option<&Access>;
    fn lookup(&self, principal: Principal) -> Result<Lookup>;
    fn existing_map(&self, name: &str, directory: u32) -> Result<Option<MapId>>;
    fn maps_left(&self, player: PlayerId, style: Style, prefix: &str) -> Result<Remaining> {
        ensure!(
            prefix.len() <= 128 && !prefix.chars().any(char::is_control),
            "bad prefix"
        );
        let mut out = Remaining {
            count: 0,
            total: 0,
            preview: vec![],
        };
        self.map_progress(player, style, &mut |name, _, finished| {
            if !name
                .get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
            {
                return;
            }
            out.total += 1;
            if !finished {
                out.count += 1;
                if out.preview.len() < 5 {
                    out.preview.push(name.to_owned());
                }
            }
        })?;
        Ok(out)
    }
}

/// Only used to inject a slow or failing transaction into an isolated port.
pub trait BatchWriter: Send {
    fn commit(&mut self, batch: &[Submission]) -> Result<Vec<Outcome>>;
}

/// An accepted run and its split line become visible together.
pub trait RecordSink: Send {
    fn submit(&mut self, run: Run, splits: &[Split], replay: Option<&[u8]>) -> Result<Outcome>;
    fn submit_capture(
        &mut self,
        run: Run,
        splits: &[Split],
        replay: Option<&[u8]>,
        inputs: Option<&[u8]>,
    ) -> Result<Outcome>;
    fn writer(&mut self) -> Option<BatchPort>;
    fn commit(&mut self, batch: &[Submission]) -> Result<Vec<Outcome>>;
    #[doc(hidden)]
    fn commit_checked(
        &mut self,
        batch: &[Submission],
        gate: RecordGate<'_>,
    ) -> Result<Vec<Outcome>>;
}

pub trait AdminPort: Send {
    fn account(&mut self, id: AccountId, provider: &str, display_name: &str) -> Result<()>;
    fn player(&mut self, name: &str) -> Result<PlayerId> {
        let id = AccountId::fixture(name);
        self.account(id, "fixture", name)?;
        Ok(id)
    }
    fn resolve(&mut self, principal: &Principal) -> Result<(AccountId, Access)>;
    fn provisioned(&self, id: AccountId) -> bool;
    fn moderate(&mut self, decision: Decision) -> Result<()>;
    fn set_tier(&mut self, map: MapId, tier: MapTier) -> Result<()>;
    fn invalidate(&mut self, id: RecordId, actor: AccountId, reason: &str) -> Result<()> {
        self.review(id, actor, authority::Eligibility::Invalidated, reason)
    }
    fn review(
        &mut self,
        id: RecordId,
        actor: AccountId,
        status: authority::Eligibility,
        reason: &str,
    ) -> Result<()>;
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()>;
    fn map(&mut self, name: &str, revision: u32) -> Result<MapId>;
    /// Open using a decoded gameplay digest. Directory-only callers may
    /// address an existing package before a level is available.
    fn map_gameplay(&mut self, name: &str, revision: u32, gameplay: Hash) -> Result<MapId>;
    fn mount(&mut self, revision: Revision) -> Result<Option<Hash>>;
    fn unmount(&mut self, content: ContentIdentity);
}

pub trait MediaReader: Send {
    fn read_media(&self, id: archive::MediaId) -> Result<archive::Media>;
    fn request_media(&self, job: archive::Request) -> Result<()>;
    fn replay(&self, record: RecordId) -> Result<Vec<u8>>;
}

pub trait Backend: Send {
    fn durability(&self) -> Durability;
    fn scratch(&self) -> bool;
    #[doc(hidden)]
    fn pending_proof(&mut self, _cursor: &mut i64) -> Result<Option<archive::PendingProof>> {
        Ok(None)
    }
    #[doc(hidden)]
    fn finish_verification(
        &mut self,
        _id: RecordId,
        _proof: Result<ProofReport, &str>,
    ) -> Result<authority::VerificationOutcome> {
        anyhow::bail!("no verification backend")
    }
    fn live(&self) -> bool;
    fn is_alive(&self) -> bool {
        true
    }
    fn poll(&mut self) -> Result<bool>;
    /// Backends without precise scope information must never silently
    /// lose an update. The default positive response refreshes everything.
    fn poll_revisions(&mut self) -> Result<Revisions> {
        Ok(if self.poll()? {
            Revisions::all()
        } else {
            Revisions::default()
        })
    }
    fn project(&mut self, map: MapId) -> Result<Projection> {
        let mut p = Projection::default();
        p.epoch = self.cursor()?;
        for r in [
            Refresh::Policy,
            Refresh::Directory,
            Refresh::Catalog,
            Refresh::Completed(None),
            Refresh::Rules(map),
            Refresh::Scores(map, 0),
        ] {
            self.refresh(&mut p, r)?;
        }
        p.indexed();
        Ok(p)
    }
    fn cursor(&self) -> Result<i64>;
    fn changes(&mut self, after: i64) -> Result<Vec<(i32, i64, i64)>>;
    fn refresh(&mut self, data: &mut Projection, scope: Refresh) -> Result<()>;
}

pub trait Store: BoardReader + RecordSink + AdminPort + MediaReader + Backend {}
impl<T: BoardReader + RecordSink + AdminPort + MediaReader + Backend> Store for T {}

#[test]
fn unread_scope_union_falls_back_to_full_invalidation_at_the_bound() {
    let mut changes = Revisions::default();
    let mut fresh = Revisions::default();
    for i in 0..512 {
        fresh.rename(AccountId(i));
    }
    changes.merge(&fresh);
    assert!(!changes.policy() && !changes.account(AccountId(513)));
    changes.rename(AccountId(512));
    assert!(
        changes.policy() && changes.course() && changes.tier() && changes.account(AccountId(513))
    );
}
