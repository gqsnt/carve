//! Small, owned domain observations. Encoding, delivery and display
//! conventions belong to the server and its transports.
use arrayvec::ArrayString;
use carve_sim::{
    Style,
    game::{Comparison, Phase},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerEdge {
    Start,
    Split,
    Finish,
    PersonalBest,
    WorldRecord,
    SplitFaster,
    SplitSlower,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Tone {
    #[default]
    Plain,
    Reply,
    Error,
    Split,
    Finish,
    PB,
    WR,
    Vote,
    MapChange,
    Critical,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceTag {
    pub channel: u8,
    pub author: u32,
    pub name_len: u8,
}

/// What this participant is doing, independent of the displayed timer
/// and camera. Spectators can be looking at a ranked runner.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Stance {
    #[default]
    Run,
    Practice,
    Spectate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CourseSummary {
    pub map: ArrayString<192>,
    pub tier: Option<u8>,
    pub track: u16,
    pub style: Style,
    pub interval_ns: u32,
    pub max_velocity: f32,
    pub wr_ns: Option<u64>,
    pub historical: bool,
    pub holder: Option<ArrayString<48>>,
    pub pb_ns: Option<u64>,
    pub rank: Option<(u32, u32)>,
    pub stage: u16,
    pub stage_wr_ns: Option<u64>,
    pub stage_pb_ns: Option<u64>,
    pub prespeed_limit: Option<f32>,
    pub finish: Option<TimerEdge>,
    pub rank_gain: Option<i32>,
    pub invalid_prespeed: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HudFacts {
    pub phase: Phase,
    pub track: u16,
    pub stage: u16,
    pub stages: u16,
    /// Number of completed intermediate gates on a linear course, independent
    /// of the mapper's IDs, branch count and remote overlay subscription.
    pub checkpoint: u16,
    pub checkpoints: u16,
    pub single_stage: bool,
    pub elapsed_ns: u64,
    pub split_ns: u64,
    pub jumps: u32,
    pub strafes: u32,
    pub sync: u16,
    pub saved: u16,
    pub selection: u16,
    pub wr_ns: Option<u64>,
    pub pr_ns: Option<u64>,
    pub comparison: Option<Comparison>,
    pub watching: Option<GhostStatus>,
    pub hidden: bool,
    pub noclip_ignore_triggers: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PlaybackStatus {
    pub tick: u32,
    pub last: u32,
    /// Quarter ticks of playback per simulation tick. Zero holds the camera.
    pub quarters: u8,
    pub cin: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GhostStatus {
    pub world: bool,
    pub weapon: carve_sim::Weapon,
    pub speed: u32,
    pub buttons: u32,
    /// Recorded first-person eye offset, in 64ths of a unit. Legacy
    /// recordings use zero to request a view trace on the client.
    pub eye: u16,
}

/// A private, unranked replay copy. The trial never lends the optional
/// viewer its recorder, storage ticket or the proof destined for the writer.
pub(super) struct FinishTape {
    pub run: carve_db::Run,
    pub splits: Vec<carve_db::Split>,
    pub ghost: std::sync::Arc<[u8]>,
}
