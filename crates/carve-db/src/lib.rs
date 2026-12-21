//! Typed persistence for time trials. Only the storage implementation knows SQL.
//! Nothing here runs from the per-command movement path.
pub mod admin;
pub mod archive;
pub mod authority;
pub mod browse;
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
#[cfg(feature = "test-support")]
pub use projection::{RankReads, take_rank_reads};
#[cfg(feature = "test-support")]
pub use worker::delayed;
pub use worker::{
    BatchPort, Counters, Limits as VerifierLimits, MAX_RANKED_TICKS, ProofPin, ProofReport,
    Recheck, RecordFailure, RecordGate, RecordReply, Reply, Staged, StorageService, Ticket,
    UnsupportedProof, Verifier, VerifyScope, serve, serve_gameplay,
};

use anyhow::{Result, ensure};
pub use carve_sim::game::{MAX_ZONES, Zone, ZoneKind};
pub use carve_sim::{ContentIdentity, Hash, SimVersion};
use carve_sim::{Style, TickRate, game::Revision};
use sha2::{Digest, Sha256};
pub use sqlite::{LocalMap, Sqlite, local_library};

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
    pub fn signed(self) -> bool {
        self.0 > 0
    }
    pub fn local_runner(self) -> bool {
        self == Self::LOCAL || (self.0 < -1 && !self.unranked())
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provenance {
    VerifiedCarve,
    LegacyImported,
    UnknownLegacy,
}
impl Provenance {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VerifiedCarve => "verified_carve",
            Self::LegacyImported => "legacy_imported",
            Self::UnknownLegacy => "unknown_legacy",
        }
    }
    pub fn parse(label: &str) -> Result<Self> {
        match label {
            "verified_carve" => Ok(Self::VerifiedCarve),
            "legacy_imported" => Ok(Self::LegacyImported),
            "unknown_legacy" => Ok(Self::UnknownLegacy),
            _ => anyhow::bail!("unknown run provenance"),
        }
    }
    /// Short suffix for existing text and leaderboard fields.
    pub const fn badge(self) -> &'static str {
        match self {
            Self::VerifiedCarve => "",
            Self::LegacyImported => " [historical]",
            Self::UnknownLegacy => " [unresolved]",
        }
    }
    fn for_attempt(pin: Option<Hash>) -> Self {
        // Raw unmounted archive/fixture writes have no certified object.
        if pin.is_some() {
            Self::VerifiedCarve
        } else {
            Self::UnknownLegacy
        }
    }
    fn check_media(self) -> Result<()> {
        ensure!(
            self != Self::LegacyImported,
            "legacy imported record has no Carve proof"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub id: RecordId,
    pub provenance: Provenance,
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

mod ports;
/// The frozen launch fixture imports the original name for map setup.
#[doc(hidden)]
pub use AdminPort as Storage;
pub use ports::*;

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
            "guest" => id.unranked(),
            _ => id.signed(),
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
) -> Result<Box<dyn Store>> {
    StorageService::postgres(dsn, blobs, catalog)?.world(name, directory)
}

#[cfg(not(feature = "postgres"))]
pub fn serve_postgres(
    _: &str,
    _: FileBlobStore,
    _: &str,
    _: u32,
    _: &[String],
) -> Result<Box<dyn Store>> {
    anyhow::bail!("enable carve-db/postgres for PostgreSQL storage")
}
