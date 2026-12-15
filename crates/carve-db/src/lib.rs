//! Typed persistence for time trials. Only the storage implementation knows SQL.
//! Nothing here runs from the per-command movement path.
mod sqlite;

use anyhow::{Result, ensure};
pub use carve_sim::game::{MAX_ZONES, Zone, ZoneKind};
use carve_sim::{Style, TickRate};
pub use sqlite::Sqlite;

pub const MAX_REPLAY: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PlayerId(pub i64);
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MapId(pub i64);
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RecordId(pub i64);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Board {
    pub map: MapId,
    /// Fingerprint of the physical rules, geometry supplement and course.
    pub rules: u64,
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

#[derive(Debug, PartialEq, Eq)]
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

/// Owned contents of a completed attempt for a separate database writer.
pub struct Submission {
    pub run: Run,
    pub splits: std::sync::Arc<[Split]>,
    pub replay: Option<Vec<u8>>,
}

/// A batch is one transaction. Return outcomes in submission order, only
/// after commit. This interface is also used to test slow and failed stores.
pub trait BatchWriter: Send {
    fn commit(&mut self, batch: &[Submission]) -> Result<Vec<Outcome>>;
}

/// New records, their splits and optional ghost frames must commit atomically.
/// In-memory implementations can use synchronous submissions exclusively.
pub trait Storage: Send {
    fn writer(&self) -> Result<Option<Box<dyn BatchWriter>>> {
        Ok(None)
    }
    fn player(&mut self, name: &str) -> Result<PlayerId>;
    fn map(&mut self, name: &str, revision: u32) -> Result<MapId>;
    fn catalog(&mut self, names: &[String]) -> Result<()>;
    fn maps_left(&self, player: PlayerId, style: Style, prefix: &str) -> Result<Remaining>;
    fn zones(&self, map: MapId) -> Result<Vec<Zone>>;
    fn replace_zones(&mut self, map: MapId, zones: &[Zone]) -> Result<()>;
    fn submit(&mut self, run: Run, splits: &[Split], replay: Option<&[u8]>) -> Result<Outcome>;
    fn best(&self, board: Board, player: Option<PlayerId>) -> Result<Option<Record>>;
    fn top(&self, board: Board, offset: usize, count: usize) -> Result<Vec<Record>>;
    fn rank(&self, board: Board, player: PlayerId) -> Result<Ranking>;
    fn splits(&self, record: RecordId) -> Result<Vec<Split>>;
    fn replay(&self, record: RecordId) -> Result<Vec<u8>>;
}
