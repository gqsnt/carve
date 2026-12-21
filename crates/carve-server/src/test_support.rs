//! Deterministic clock and failure injection for runtime integration tests.
//! No scheduler internals or mutable network routes escape this interface.
use super::*;
use crate::runtime::{Lifecycle, WorldId};
use carve_net::{ServerInfo, latency::Histogram};
use std::time::Instant;

pub struct RuntimeHarness(pub(crate) ServerRuntime);

impl std::ops::Deref for RuntimeHarness {
    type Target = ServerRuntime;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for RuntimeHarness {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

pub struct Snapshot {
    pub worlds: usize,
    pub next_generation: u32,
    pub loading: bool,
    pub queued: usize,
    pub retiring: usize,
    pub reservations: usize,
    pub directory_encodes: u64,
    pub arena_loads: u64,
    pub verifications: u64,
}
pub struct WorldStatus<'a> {
    pub id: WorldId,
    pub state: Lifecycle,
    pub info: ServerInfo,
    pub next: Instant,
    pub traffic: Traffic,
    pub timings: &'a Histogram,
    pub evacuating: bool,
    pub quarantined: bool,
    pub probes: usize,
}
pub struct ChannelStatus {
    pub lease: Option<Instant>,
    pub candidate_builds: u64,
    pub election: Option<u32>,
    pub voters: Option<usize>,
    pub due: Option<Instant>,
    pub ready: Option<u32>,
    pub pending: usize,
    pub activation: Option<(i64, bool)>,
    pub acknowledge: Option<(i64, bool)>,
    pub finished_seq: i64,
    pub cursor: usize,
    pub waiters: usize,
}

impl Session {
    pub fn next_line(&self) -> u32 {
        self.line_ack.wrapping_add(1)
    }
}
impl World {
    pub fn refresh_storage(&mut self) -> Result<()> {
        self.poll_storage()
    }
}
#[cfg(feature = "postgres")]
impl Rotation {
    pub fn monitor_blobs(&mut self, probe: Arc<carve_db::blob::Probe>) {
        self.probe = Some(probe);
    }
}
