//! Typed persistence for time trials. Only the storage implementation knows SQL.
//! Nothing here runs from the per-command movement path.
pub mod admin;
pub mod archive;
pub mod authority;
pub use authority::{Admission, Lookup, Principal};
pub mod hub;
pub mod incident;
pub use admin::{Access, Action, Decision};
pub mod blob;
mod projection;
mod publication;
pub use blob::{Blob, BlobStore, FileBlobStore, Kind};
pub use publication::Refresh;
mod sqlite;
mod worker;
pub use projection::Projection;
pub use worker::{
    BatchPort, RecordGate, RecordReply, Reply, Staged, StorageService, Ticket, Verifier, serve,
};
#[cfg(feature = "test-support")]
pub use worker::{Counters, delayed};

use anyhow::{Result, ensure};
pub use carve_sim::game::{MAX_ZONES, Zone, ZoneKind};
pub use carve_sim::{ContentIdentity, Hash, SimVersion};
use carve_sim::{Style, TickRate, game::Revision};
use sha2::{Digest, Sha256};
pub use sqlite::Sqlite;

pub const MAX_REPLAY: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub struct AccountId(pub i64);
pub use AccountId as PlayerId;
impl AccountId {
    /// A single offline installation owns the local practice identity.
    pub const LOCAL: Self = Self(-1);
    pub fn guest(token: u64) -> Self {
        Self(((token as i64) | i64::MIN | 1) & !2)
    }
    pub fn unranked(self) -> bool {
        self.0 < -1 && self.0 & 1 == 1
    }
    /// Offline tools address their synthetic profiles by label. The scope
    /// is disjoint from both signed positive IDs and migrated legacy rows.
    pub fn fixture(label: &str) -> Self {
        let mut h = Sha256::new();
        h.update(b"carve/fixture/v1");
        h.update(label.to_ascii_lowercase());
        let hash = h.finalize();
        let key = i64::from_le_bytes(std::array::from_fn(|i| hash[i]));
        Self((key | i64::MIN) & !1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapTier {
    pub tier: Option<u8>,
    pub provenance: String,
}
impl MapTier {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.tier.is_none_or(|t| (1..=8).contains(&t)) && valid_text(&self.provenance, 256),
            "invalid map tier or provenance"
        );
        Ok(())
    }
}
pub(crate) fn valid_text(s: &str, n: usize) -> bool {
    !s.is_empty() && s.trim() == s && s.len() <= n && !s.chars().any(char::is_control)
}
#[cfg(test)]
fn legacy_rules(v: u64) -> Hash {
    let mut sha = Sha256::new();
    sha.update(b"carve/pre-v5/");
    sha.update(v.to_le_bytes());
    sha.finalize().into()
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub struct MapId(pub i64);
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
pub struct RecordId(pub i64);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Board {
    pub sim_version: SimVersion,
    pub map: MapId,
    pub content: ContentIdentity,
    /// Full versioned SHA-256 of movement, style and course policies.
    pub rules: Hash,
    pub track: u16,
    /// Zero is the full course. Positive numbers are individual stages.
    pub stage: u16,
    pub style: Style,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Run {
    pub board: Board,
    pub player: PlayerId,
    pub rate: TickRate,
    pub ticks: u32,
    /// Start and finish crossings can be fractions of a tick apart.
    pub elapsed_ns: u64,
    pub jumps: u32,
    pub strafes: u32,
    /// Hundredths of a percent, in 0..=10_000.
    pub sync: u16,
    /// Hundredths of a horizontal unit per second. Absent for legacy runs.
    pub finish_speed: Option<u32>,
}

impl Run {
    pub fn validate(self) -> Result<()> {
        let dt = self.rate.interval().as_nanos() as u64;
        ensure!(
            (1..=4_000_000).contains(&self.ticks)
                && self.elapsed_ns > 0
                && (u64::from(self.ticks) * dt).abs_diff(self.elapsed_ns) <= dt
                && self.sync <= 10_000,
            "inconsistent run metrics"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Split {
    pub kind: ZoneKind,
    pub number: u16,
    pub tick: u32,
    pub elapsed_ns: u64,
    pub speed: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub id: RecordId,
    pub name: String,
    pub run: Run,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub saved: Option<RecordId>,
    pub previous_personal_ns: Option<u64>,
    pub previous_world_ns: Option<u64>,
    pub previous_personal_speed: Option<u32>,
    pub previous_world_speed: Option<u32>,
    pub world_record: bool,
    pub pending_review: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Remaining {
    pub count: usize,
    pub total: usize,
    pub preview: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Ranking {
    /// One-based order. Earlier records win ties, as in the WR query.
    pub personal: Option<(usize, Record)>,
    pub total: usize,
}

/// Retention is set by the world's proof policy. Raw archival imports
/// may omit proof material without changing the rules for live players.
#[derive(Clone, Copy, Debug, Default)]
pub struct Retention {
    pub require_cin: bool,
    pub require_revision: bool,
    pub require_cgh: bool,
}

/// Owned contents of a completed attempt for a separate database writer.
pub struct Submission {
    pub ticket: Ticket,
    pub expected_course: Hash,
    pub retention: Retention,
    pub verifier: Option<Verifier>,
    pub run: Run,
    pub splits: std::sync::Arc<[Split]>,
    pub replay: Option<Vec<u8>>,
    pub inputs: Option<Vec<u8>>,
}

/// A batch is one transaction. Return outcomes in submission order, only
/// after commit. This interface is also used to test slow and failed stores.
pub trait BatchWriter: Send {
    fn commit(&mut self, batch: &[Submission]) -> Result<Vec<Outcome>>;
    #[doc(hidden)]
    fn commit_checked(
        &mut self,
        batch: &[Submission],
        gate: RecordGate<'_>,
    ) -> Result<Vec<Outcome>> {
        ensure!(!gate.ranked(), "certified uploads unavailable");
        self.commit(batch)
    }
}

/// New records, their splits and optional ghost frames must commit atomically.
/// In-memory implementations can use synchronous submissions exclusively.
pub trait Storage: BatchWriter {
    fn scratch(&self) -> bool {
        false
    }
    #[doc(hidden)]
    fn existing_map(&mut self, _name: &str, _directory: u32) -> Result<Option<MapId>> {
        anyhow::bail!("read-only map lookup unavailable")
    }
    fn read_media(&self, _id: archive::MediaId) -> Result<archive::Media> {
        anyhow::bail!("no archive")
    }
    fn request_media(&self, _job: archive::Request) -> Result<()> {
        anyhow::bail!("no archive worker")
    }
    #[doc(hidden)]
    fn cursor(&self) -> Result<i64> {
        Ok(0)
    }
    #[doc(hidden)]
    fn changes(&mut self, _after: i64) -> Result<Vec<(i32, i64, i64)>> {
        Ok(vec![])
    }
    #[doc(hidden)]
    fn refresh(&mut self, _data: &mut Projection, _scope: Refresh) -> Result<()> {
        anyhow::bail!("projection unavailable")
    }
    #[doc(hidden)]
    fn unmount(&mut self, _content: ContentIdentity) {}
    fn mount(&mut self, _revision: Revision) -> Result<()> {
        Ok(())
    }
    fn writer(&mut self) -> Option<BatchPort> {
        None
    }
    fn backend(&self) -> &'static str;
    fn flag(
        &mut self,
        _actor: AccountId,
        _kind: &'static str,
        _tick: u32,
        _data: incident::Clip<'_>,
    ) -> bool {
        false
    }
    fn provisioned(&self, _id: AccountId) -> bool {
        false
    }
    /// Fleet main-course completions in normal style, descending. Ties
    /// are ordered by stable account ID. Zero completions have no rank.
    fn standing(&self, _player: AccountId) -> Option<u32> {
        None
    }
    fn access(&self) -> Option<&Access> {
        None
    }
    fn moderate(&mut self, _: Decision) -> Result<()> {
        anyhow::bail!("administration unavailable")
    }
    fn live(&self) -> bool {
        false
    }
    fn poll(&mut self) -> Result<bool> {
        Ok(false)
    }
    fn project(&mut self, map: MapId) -> Result<Projection> {
        let mut p = Projection::default();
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
    /// Only the storage worker resolves a persistent identity. Game code
    /// uses lookup and polls the ticket without blocking.
    fn resolve(&mut self, _: &Principal) -> Result<(AccountId, Access)> {
        anyhow::bail!("identity store unavailable")
    }
    fn lookup(&mut self, _: Principal) -> Result<Lookup> {
        anyhow::bail!("identity worker unavailable")
    }
    fn account(&mut self, id: AccountId, provider: &str, display_name: &str) -> Result<()>;
    fn player(&mut self, name: &str) -> Result<PlayerId> {
        let id = AccountId::fixture(name);
        self.account(id, "fixture", name)?;
        Ok(id)
    }
    fn tier(&self, map: MapId) -> Result<Option<MapTier>>;
    fn set_tier(&mut self, map: MapId, tier: MapTier) -> Result<()>;
    fn invalidate(&mut self, id: RecordId, actor: AccountId, reason: &str) -> Result<()>;
    fn map(&mut self, name: &str, revision: u32) -> Result<MapId>;
    fn catalog(&mut self, names: &[String]) -> Result<()>;
    /// Visit the same catalogue used for !mapsleft, including tier when published.
    fn map_progress(
        &self,
        player: PlayerId,
        style: Style,
        visit: &mut dyn FnMut(&str, Option<u8>, bool),
    ) -> Result<()>;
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
    fn zones(&self, map: MapId) -> Result<Vec<Zone>>;
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()>;
    fn submit(&mut self, run: Run, splits: &[Split], replay: Option<&[u8]>) -> Result<Outcome>;
    fn submit_capture(
        &mut self,
        run: Run,
        splits: &[Split],
        replay: Option<&[u8]>,
        _inputs: Option<&[u8]>,
    ) -> Result<Outcome> {
        self.submit(run, splits, replay)
    }
    fn best(&self, board: Board, player: Option<PlayerId>) -> Result<Option<Record>>;
    /// Stage transitions need just the clocks, without cloning holder names.
    fn stage_times(&self, board: Board, player: PlayerId) -> Result<(Option<u64>, Option<u64>)> {
        Ok((
            self.best(board, None)?.map(|r| r.run.elapsed_ns),
            self.best(board, Some(player))?.map(|r| r.run.elapsed_ns),
        ))
    }
    fn top(&self, board: Board, offset: usize, count: usize) -> Result<Vec<Record>>;
    fn rank(&self, board: Board, player: PlayerId) -> Result<Ranking>;
    fn splits(&self, record: RecordId) -> Result<Vec<Split>>;
    fn replay(&self, record: RecordId) -> Result<Vec<u8>>;
}

fn validate_account(id: AccountId, provider: &str, name: &str) -> Result<()> {
    ensure!(
        valid_text(name, 48) && valid_text(provider, 32),
        "invalid account label"
    );
    ensure!(
        match provider {
            "legacy" => false,
            "fixture" => id == AccountId::fixture(name),
            "local" => id == AccountId::LOCAL,
            "guest" => id.0 < -1 && id.0 & 1 == 1,
            _ => id.0 > 0,
        },
        "invalid account namespace"
    );
    Ok(())
}

fn validate_zones(zones: &[Zone]) -> Result<()> {
    ensure!(zones.len() <= MAX_ZONES, "too many zones");
    let mut keys = std::collections::BTreeSet::new();
    for z in zones {
        z.validate()?;
        ensure!(keys.insert(z.volume()), "duplicate zone")
    }
    Ok(())
}
pub fn validate_attempt(run: &Run, splits: &[Split], replay: Option<&[u8]>) -> Result<()> {
    run.validate()?;
    ensure!(
        replay.is_none_or(|r| !r.is_empty() && r.len() <= MAX_REPLAY),
        "invalid replay length"
    );
    ensure!(splits.len() <= MAX_ZONES, "too many splits");
    let mut last = (0, 0);
    for s in splits {
        ensure!(
            (last.0..=run.ticks).contains(&s.tick)
                && (last.1..=run.elapsed_ns).contains(&s.elapsed_ns),
            "unordered splits"
        );
        last = (s.tick, s.elapsed_ns);
    }
    Ok(())
}
fn outcome(run: Run, id: RecordId, old: Option<&Record>, wr: Option<&Record>) -> Outcome {
    Outcome {
        saved: old
            .is_none_or(|r| run.elapsed_ns < r.run.elapsed_ns)
            .then_some(id),
        previous_personal_ns: old.map(|r| r.run.elapsed_ns),
        previous_world_ns: wr.map(|r| r.run.elapsed_ns),
        previous_personal_speed: old.and_then(|r| r.run.finish_speed),
        previous_world_speed: wr.and_then(|r| r.run.finish_speed),
        pending_review: false,
        world_record: wr.is_none_or(|r| run.elapsed_ns < r.run.elapsed_ns),
    }
}

#[cfg(feature = "postgres")]
mod pg;

/// All connections, including boot and LISTEN, live in the storage worker.
/// Plain local socket or private tunnel. No libpq or ambient TLS provider.
#[cfg(feature = "postgres")]
pub fn serve_postgres(
    dsn: &str,
    blobs: FileBlobStore,
    name: &str,
    directory: u32,
    catalog: &[String],
) -> Result<Box<dyn Storage>> {
    StorageService::postgres(dsn, blobs, catalog)?.world(name, directory)
}

#[cfg(not(feature = "postgres"))]
pub fn serve_postgres(
    _: &str,
    _: FileBlobStore,
    _: &str,
    _: u32,
    _: &[String],
) -> Result<Box<dyn Storage>> {
    anyhow::bail!("enable carve-db/postgres for PostgreSQL storage")
}
