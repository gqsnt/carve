//! Typed, compiled-in time trial plugins. The host owns shared services.
//! All mutable runner state is slot-local, including map I/O and ghosts.
pub mod cin;
pub mod command;
use command::{Action, Handler};
pub use command::{Command, CommandTable, bindable, runner_commands};
mod completion;
pub use completion::Completion;
mod competition;
pub use competition::*;
pub mod courses;
pub mod detect;
#[cfg(feature = "experimental-extensions")]
mod extensions;

pub mod ghost;
pub mod mapvote;
mod modes;
mod observer;
pub use detect::{Monitor, SignalCounts, observe};
pub use observer::{Effects, Hook, ObserverFacts, ObserverFailures, Plugin};
mod pages;
mod playback;
mod practice;
mod setup;
pub use setup::{Announcement, Extensions, Features, NETWORK_STYLES, Setup, Topic};
mod records;
mod replays;
pub use replays::{COMPARISONS, ReplayLoad, ReplayTarget};
mod timer;
mod transition;
pub mod trial;
pub use timer::Observation;
mod writer;
pub use writer::Receipt;

use anyhow::{Context, Result, bail, ensure};
use arrayvec::{ArrayString, ArrayVec};
use carve_db::{Board, BoardReader, MapId, Outcome, PlayerId, Record, Run, Split, Store, ZoneKind};
mod facts;
pub use carve_sim::game::Phase;
use carve_sim::{
    Mode, Physics, Player, UserCmd,
    game::{Map, MapState, Step},
};
use courses::{Course, Courses};
pub use facts::*;
use ghost::{Frame, Ghost};
pub use records::{Time, WorldRecord};
use std::collections::VecDeque;
use std::fmt::{self, Write};
use std::sync::Arc;
pub use trial::Stats;

#[derive(Clone, Copy, Debug)]
pub struct Movement {
    pub before: Player,
    pub input: UserCmd,
    pub result: Step,
}

#[derive(Clone, Copy, Debug)]
pub enum Event {
    Teleport,
    Zone {
        kind: ZoneKind,
        number: u16,
        entered: bool,
    },
    Start,
    Split(Split),
    Complete(Run, Outcome),
    Unranked(Run),
}

/// Optional consumers can map these edges to sounds. No resources are
/// looked up or allocated by the simulation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AudioCue {
    Jump,
    Land,
    RampTouch,
    Zone(ZoneKind, u16, bool),
    Start,
    Split,
    SplitFaster,
    SplitSlower,
    Finish,
    PersonalBest,
    WorldRecord,
}
impl AudioCue {
    fn priority(self) -> u8 {
        match self {
            Self::WorldRecord => 6,
            Self::PersonalBest => 4,
            Self::Finish => 3,
            Self::Split | Self::SplitFaster | Self::SplitSlower => 2,
            Self::Start => 1,
            _ => 0,
        }
    }
    fn prefer(self, selected: &mut Option<Self>) {
        if selected.is_none_or(|old| old.priority() <= self.priority()) {
            *selected = Some(self);
        }
    }
    fn timer(self) -> Option<TimerEdge> {
        Some(match self {
            Self::Start => TimerEdge::Start,
            Self::Split => TimerEdge::Split,
            Self::SplitFaster => TimerEdge::SplitFaster,
            Self::SplitSlower => TimerEdge::SplitSlower,
            Self::Finish => TimerEdge::Finish,
            Self::PersonalBest => TimerEdge::PersonalBest,
            Self::WorldRecord => TimerEdge::WorldRecord,
            _ => return None,
        })
    }
}
#[test]
fn single_timer_celebration_is_independent_of_event_order() {
    use AudioCue::*;
    let cues = [Start, SplitFaster, Finish, PersonalBest, WorldRecord];
    for (i, &a) in cues.iter().enumerate() {
        for (j, &b) in cues.iter().enumerate() {
            let mut selected = None;
            a.prefer(&mut selected);
            b.prefer(&mut selected);
            assert_eq!(selected, Some(cues[i.max(j)]));
        }
    }
}

impl Event {
    fn cue(self, runner: &Runner) -> Option<AudioCue> {
        Some(match self {
            Event::Teleport => return None,
            Event::Zone {
                kind,
                number,
                entered,
            } => AudioCue::Zone(kind, number, entered),
            Event::Start => AudioCue::Start,
            Event::Split(_) => match runner
                .core
                .timer
                .comparison
                .and_then(|c| c.personal)
                .map(|d| d.millis)
            {
                Some(v) if v < 0 => AudioCue::SplitFaster,
                Some(v) if v > 0 => AudioCue::SplitSlower,
                _ => AudioCue::Split,
            },
            Event::Complete(run, _) | Event::Unranked(run) if run.board != runner.core.board => {
                return None;
            }
            Event::Unranked(_) => AudioCue::Finish,
            Event::Complete(_, outcome) if outcome.world_record => AudioCue::WorldRecord,
            Event::Complete(_, outcome) if outcome.saved.is_some() => AudioCue::PersonalBest,
            Event::Complete(..) => AudioCue::Finish,
        })
    }
}

#[derive(Default)]
struct Events {
    eligible: u64,
    tape: Option<facts::FinishTape>,
    writer: Option<writer::Writer>,
    pending: ArrayVec<Event, { trial::MAX_CROSSINGS * 3 + 1 }>,
    worlds: ArrayVec<WorldRecord, { trial::MAX_TICK_FINISHES }>,
}

impl Events {
    pub fn emit(&mut self, event: Event) -> Result<()> {
        self.pending
            .try_push(event)
            .map_err(|_| anyhow::anyhow!("too many simultaneous trial events"))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Vote,
    Staff,
    Locked,
}

struct Shared {
    competition: Competition,
    network: Option<NetworkCompetition>,
    content: carve_db::ContentIdentity,
    prepared: Arc<std::sync::atomic::AtomicU64>,
    playback_map: Option<replays::SharedMap>,
    name: String,
    setup: Setup,
    announcement: Option<Announcement>,
    // These are world properties, independent of restartable runner state.
    scratch: bool,
    starts_closed: bool,
    db: Box<dyn Store>,
    world_lines: records::WorldLines,
    courses: Arc<Courses>,
    saved_digest: carve_sim::Hash,
    courses_compiled: u64,
    overtime: bool,
    map_id: MapId,
    directory: u32,
    supplement: u32,
    cfg: Physics,
    initial_io: MapState,
    epoch: u32,
}

impl Shared {
    fn catalog(&mut self) -> mapvote::Catalog<'_> {
        mapvote::Catalog {
            setup: &self.setup,
            name: &self.name,
            courses: &self.courses,
            physics: self.cfg,
            announcement: &mut self.announcement,
        }
    }
}

struct Services<'a> {
    pub map: &'a Map,
    shared: &'a mut Shared,
}

impl Services<'_> {
    pub fn courses(&self) -> &Courses {
        &self.shared.courses
    }
    pub fn db(&self) -> &dyn BoardReader {
        self.shared.db.as_ref()
    }
    fn save_local(&mut self, attempt: &carve_db::Submission) -> Result<Outcome> {
        // A direct offline Host has no writer. Preserve the certified retention
        // policy on disk. Volatile boards have no proof store or revision pins.
        let db = &mut self.shared.db;
        if db.durability() == carve_db::Durability::Volatile {
            return db.submit(attempt.run, &attempt.splits, attempt.replay.as_deref());
        }
        db.commit(std::slice::from_ref(attempt))?
            .pop()
            .context("missing local record receipt")
    }
    pub fn physics(&self) -> Physics {
        self.shared.cfg
    }
    pub(crate) fn initial_io(&self) -> MapState {
        self.shared.initial_io.clone()
    }
    pub fn map_id(&self) -> MapId {
        self.shared.map_id
    }

    fn change_zones(
        &mut self,
        actor: PlayerId,
        reason: &str,
        mut zones: Vec<carve_db::Zone>,
    ) -> Result<bool> {
        let digest = courses::CourseRules::saved_digest(&mut zones);
        if digest == self.shared.saved_digest {
            return Ok(false);
        }
        if self.shared.cfg.revision == carve_sim::SimRevision::V2
            && zones.iter().any(|z| !z.kind.movement())
        {
            ensure!(
                courses::coincident_gate(&zones).is_none(),
                "place checkpoint and stage gates in separate volumes"
            );
        }
        let courses = Courses::for_mode(
            self.map,
            self.shared.cfg,
            self.setup().mode,
            &self.shared.name,
            self.shared.directory,
            self.shared.supplement,
            zones.clone(),
        )?;
        self.shared.db.moderate(carve_db::Decision {
            actor,
            reason: reason.to_owned(),
            action: carve_db::Action::Edit {
                map: self.shared.map_id,
                zones,
            },
        })?;
        self.shared.saved_digest = digest;
        self.shared.courses_compiled += 1;
        self.shared.replace_courses(courses);
        self.shared.epoch = self.shared.epoch.wrapping_add(1);
        Ok(true)
    }

    fn course(&self, track: u16) -> Result<&Course> {
        self.courses().track(track).context("unknown course")
    }
}

/// Only the host holds storage, the timer and the record dispatch queue.
pub struct Host {
    ballot: mapvote::Ballot,
    shared: Shared,
    timing: Option<timer::Timing>,
    observers: observer::Observers,
    playback: replays::Resources,
    events: Events,
}

#[derive(Clone)]
pub struct GhostBot {
    source: Option<ReplayLoad>,
    pub record: Record,
    replay: Ghost,
    preview: Option<Box<MapState>>,
    playback: Option<Box<replays::Playback>>,
    target: ReplayTarget,
    brush_key: u32,
    // Keep this replay's original split line even if a faster WR arrives.
    timeline: Arc<[(u16, Split)]>,
    pub pose: Frame,
    pub world: bool,
    /// Persists across snapshots so loss of the exact teleport frame
    /// cannot produce an interpolated flight back through the map.
    pub cut: u8,
    /// Replay timeline changes only. Teleports still have continuous samples.
    pub seek_cut: u16,
    cursor: u32,
    speed: u32,
    started: u64,
}

pub const NOTICE_BYTES: usize = 192;
pub const NOTICE_HISTORY: usize = 32;

#[derive(Clone, Copy, Default, Debug)]
pub struct PluginNotice {
    pub tone: Tone,
    pub span: SourceTag,
    pub serial: u32,
    pub text: ArrayString<NOTICE_BYTES>,
}

impl Write for PluginNotice {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut n = (NOTICE_BYTES - self.text.len()).min(s.len());
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        self.text.try_push_str(&s[..n]).map_err(|_| fmt::Error)
    }
}

/// Authoritative per-slot body, map I/O and its competitive state. Only the
/// host steps the body. Features receive independent borrows of their facets.
pub struct Runner {
    pub id: PlayerId,
    pub name: String,
    pub player: Player,
    pub io: MapState,
    /// Explicit view resets invalidate stale look deltas.
    pub view_epoch: u32,
    core: Competitive,
    standing: Standings,
    grants: Authority,
    practice: practice::Practice,
    replays: ReplayBank,
    feedback: Feedback,
}

struct Competitive {
    selection: Option<carve_sim::Equip>,
    timer_tone: Option<(u64, TimerEdge)>,
    monitor: Monitor,
    previous: [f32; 2],
    air_tick: Option<detect::AirTick>,
    spectating: bool,
    attempt: u64,
    pending_finish: Option<u64>,
    timer: trial::TrialState,
    inputs: cin::Stream,
    clock: u64,
    track: u16,
    branch: u16,
    layout: u32,
    active: Arc<Courses>,
    competition: Competition,
    pinned: bool,
    board: Board,
}

struct Standings {
    lines: records::Lines,
    card: CourseSummary,
    launch_rank: Option<(u32, u32)>,
    results: completion::Results,
    pr_ns: Option<u64>,
}

struct Feedback {
    notice: PluginNotice,
    previous_notices: VecDeque<PluginNotice>,
    history_evicted: u64,
    undelivered: usize,
    notice_overflow: u64,
    hidden: bool,
    #[cfg(feature = "experimental-extensions")]
    ext: Option<Box<extensions::Runtime>>,
}

struct Authority {
    administrator: bool,
    editor: bool,
}

#[derive(Default)]
struct ReplayBank {
    // A replay borrows one physical CRV20 slot and parks its comparison in displaced.
    ghosts: [Option<GhostBot>; COMPARISONS],
    displaced: Option<GhostBot>,
    personal: replays::Personal,
    tools_epoch: u32,
    watching: Option<usize>,
    pending_replay: Option<Box<replays::Pending>>,
    replay_bookmark: Option<replays::ReplayBookmark>,
}

impl Feedback {
    /// Deliver only fresh lines. Local consumers can still read the bounded
    /// history after the transport has drained its share.
    pub fn drain_notices(&mut self, mut deliver: impl FnMut(&PluginNotice)) {
        let count = std::mem::take(&mut self.undelivered);
        if count == 0 {
            return;
        }
        let skip = self.previous_notices.len() + 1 - count;
        self.notices().skip(skip).for_each(&mut deliver);
    }
    pub fn notice(&mut self, message: fmt::Arguments<'_>) {
        self.notify(Tone::Reply, message)
    }
    pub fn notify(&mut self, tone: Tone, message: fmt::Arguments<'_>) {
        self.post(tone, Default::default(), message)
    }
    pub fn tagged(&mut self, span: SourceTag, message: fmt::Arguments<'_>) {
        self.post(Tone::Plain, span, message)
    }
    pub fn post(&mut self, tone: Tone, span: SourceTag, message: fmt::Arguments<'_>) {
        let mut next = PluginNotice {
            tone,
            span,
            serial: self.notice.serial.wrapping_add(1),
            ..PluginNotice::default()
        };
        let _ = next.write_fmt(message);
        if next.text.is_empty() {
            return;
        }
        if !self.notice.text.is_empty() {
            if self.previous_notices.len() == NOTICE_HISTORY - 1 {
                self.previous_notices.pop_front();
                self.history_evicted = self.history_evicted.saturating_add(1);
            }
            self.previous_notices.push_back(self.notice);
        }
        if self.undelivered == NOTICE_HISTORY {
            self.notice_overflow = self.notice_overflow.saturating_add(1);
        } else {
            self.undelivered += 1;
        }
        self.notice = next;
    }

    /// Oldest unseen line still in the ring. Several runners can finish
    /// or chat in the same tick. The last line stays available for views.
    pub fn notices(&self) -> impl DoubleEndedIterator<Item = &PluginNotice> {
        self.previous_notices
            .iter()
            .chain(std::iter::once(&self.notice).filter(|n| !n.text.is_empty()))
    }
    pub fn notice_after(&self, seen: Option<u32>) -> Option<&PluginNotice> {
        let prior = &self.previous_notices;
        if self.notice.text.is_empty() || seen == Some(self.notice.serial) {
            return None;
        }
        let pending = seen.map_or(prior.len(), |id| {
            self.notice.serial.wrapping_sub(id).saturating_sub(1) as usize
        });
        prior
            .get(prior.len().saturating_sub(pending))
            .or(Some(&self.notice))
    }
}

impl Runner {
    fn member(&mut self) -> mapvote::Member<'_> {
        mapvote::Member {
            id: self.id,
            name: &self.name,
            track: self.track(),
            feedback: &mut self.feedback,
            nomination_changed: false,
        }
    }

    fn emit_tone(&mut self, clock: u64, cue: AudioCue) {
        if let Some(tone) = cue.timer() {
            self.core.timer_tone = Some((clock, tone));
            if self.phase() == Phase::Finished {
                self.standing.card.finish = Some(tone);
            }
        }
    }
    pub fn set_authority(&mut self, grants: carve_db::admin::Grants) {
        self.grants.editor = grants.edit;
        self.grants.administrator = grants.admin;
    }
    pub fn signals(&self) -> Option<SignalCounts> {
        self.core
            .competition
            .ranked()
            .then_some(self.core.monitor.counts)
    }
    pub fn stage(&self) -> u16 {
        self.core.timer.stage
    }
    pub fn active_course(&self) -> Option<&Course> {
        self.core.active.track(self.core.track)
    }
    pub fn active_layout(&self) -> carve_sim::Hash {
        self.core.active.layout_digest()
    }
    pub fn track(&self) -> u16 {
        self.core.track
    }
    pub fn capture_bytes(&self) -> usize {
        self.core.inputs.len() + self.core.timer.recording_bytes()
    }

    pub fn split_count(&self) -> u16 {
        self.core.timer.main.splits.len() as u16
    }
    pub fn clock(&self) -> u64 {
        self.core.clock
    }
    pub fn board(&self) -> Board {
        self.core.board
    }
    pub fn drain_notices(&mut self, deliver: impl FnMut(&PluginNotice)) {
        self.feedback.drain_notices(deliver)
    }
    pub fn notice(&mut self, message: fmt::Arguments<'_>) {
        self.feedback.notice(message)
    }
    pub fn notify(&mut self, tone: Tone, message: fmt::Arguments<'_>) {
        self.feedback.notify(tone, message)
    }
    pub fn tagged(&mut self, span: SourceTag, message: fmt::Arguments<'_>) {
        self.feedback.tagged(span, message)
    }
    pub fn post(&mut self, tone: Tone, span: SourceTag, message: fmt::Arguments<'_>) {
        self.feedback.post(tone, span, message)
    }
    pub fn notices(&self) -> impl DoubleEndedIterator<Item = &PluginNotice> {
        self.feedback.notices()
    }
    pub fn notice_after(&self, seen: Option<u32>) -> Option<&PluginNotice> {
        self.feedback.notice_after(seen)
    }
    #[cfg(feature = "test-support")]
    pub fn seed_notice_serial(&mut self, serial: u32) {
        self.feedback.notice.serial = serial;
    }
    pub fn latest_notice(&self) -> &PluginNotice {
        &self.feedback.notice
    }
    pub fn notice_overflow(&self) -> u64 {
        self.feedback.notice_overflow
    }
    pub fn history_evicted(&self) -> u64 {
        self.feedback.history_evicted
    }
    pub fn timer_tone(&self) -> Option<(u64, TimerEdge)> {
        self.core.timer_tone
    }
    pub fn hidden(&self) -> bool {
        self.feedback.hidden
    }
    pub fn pr_ns(&self) -> Option<u64> {
        self.standing.pr_ns
    }
    pub fn ghosts(&self) -> &[Option<GhostBot>; COMPARISONS] {
        &self.replays.ghosts
    }
    pub fn noclip_triggers(&self) -> bool {
        self.practice.noclip_triggers
    }

    pub fn phase(&self) -> Phase {
        self.core.timer.main.phase
    }
    /// Practice is a trial phase. Spectating only parks the current body,
    /// so returning from a camera cannot invent a different play mode.
    pub fn stance(&self) -> Stance {
        if self.watching() {
            Stance::Spectate
        } else if self.phase() == Phase::Practice {
            Stance::Practice
        } else {
            Stance::Run
        }
    }
    pub fn attempt(&self) -> u64 {
        self.core.attempt
    }

    fn change_attempt(&mut self) {
        self.core.attempt = self.core.attempt.wrapping_add(1);
        // Follow jobs only add a ghost. A pending view change
        // belongs to the attempt that requested it.
        if self
            .replays
            .pending_replay
            .as_ref()
            .is_some_and(|p| p.watching)
        {
            self.replays.pending_replay = None;
        }
    }

    fn practice(&mut self) {
        self.change_attempt();
        self.core.spectating = false;
        self.core.inputs.clear();
        self.clear_result();
        self.core.timer_tone = None;
        self.core.timer.practice();
    }
    pub fn air_tick(&self) -> Option<detect::AirTick> {
        self.core.air_tick
    }

    pub fn watching(&self) -> bool {
        self.core.spectating
    }
    pub fn live(&self) -> bool {
        self.watching() && self.replays.watching.is_none()
    }
    pub fn watch_live(&mut self) {
        self.replays.leave_replay(self.core.board);
        self.park();
    }

    fn park(&mut self) {
        self.change_attempt();
        self.core.spectating = true;
        self.clear_result();
        self.core.inputs.clear();
        self.replays.pending_replay = None;
        self.practice.repeat = None;
        self.core.timer.park(&self.player);
        self.view_epoch = self.view_epoch.wrapping_add(1);
    }

    /// One parking slot, even when changing focus. Do not recover elapsed
    /// competitive time or teleport the body back to spawn on return.
    pub fn back(&mut self) {
        if !self.watching() {
            return;
        }
        self.change_attempt();
        self.replays.leave_replay(self.core.board);
        self.core.spectating = false;
        self.core.inputs.restart();
        self.view_epoch = self.view_epoch.wrapping_add(1);
    }

    /// First-person playback supplies an isolated display checkpoint,
    /// leaving all live collisions and delayed actions untouched.
    pub fn view_io(&self) -> &MapState {
        self.replays
            .watching
            .and_then(|i| self.replays.ghosts.get(i)?.as_ref()?.preview.as_deref())
            .unwrap_or(&self.io)
    }

    /// Compatibility for command-only launch fixtures.
    #[doc(hidden)]
    pub fn readout(&self) -> HudFacts {
        self.hud_facts()
    }

    pub fn hud_facts(&self) -> HudFacts {
        let bot = self
            .replays
            .watching
            .and_then(|slot| self.replays.ghosts.get(slot)?.as_ref());
        let t = &self.core.timer;
        let completed = bot.map(GhostBot::progress);
        let progress = completed.and_then(|rows| rows.last());
        let (selection, saved) = self.practice.counts();
        HudFacts {
            phase: t.main.phase,
            track: self.core.track,
            stage: bot.map_or(t.stage, |b| {
                progress.map_or(b.record.run.board.stage.max(1), |p| p.0)
            }),
            single_stage: self.core.board.stage > 0,
            stages: t.stages,
            checkpoints: t.checkpoints,
            checkpoint: completed
                .map_or(t.main.splits.len(), |rows| rows.len())
                .min(usize::from(t.checkpoints)) as u16,
            elapsed_ns: bot.map_or(t.main.elapsed, GhostBot::elapsed),
            split_ns: progress
                .map(|p| &p.1)
                .or_else(|| t.main.splits.last())
                .map_or(0, |s| s.elapsed_ns),
            jumps: bot.map_or(t.main.stats.jumps, |b| b.record.run.jumps),
            strafes: bot.map_or(t.main.stats.strafes, |b| b.record.run.strafes),
            sync: bot.map_or_else(|| t.main.stats.sync(), |b| b.record.run.sync),
            saved,
            selection,
            wr_ns: self.wr_ns(),
            pr_ns: self.standing.pr_ns,
            hidden: self.feedback.hidden,
            noclip_ignore_triggers: !self.practice.noclip_triggers,
            comparison: progress
                .map(|p| records::compare(p.1, &self.standing.lines))
                .or(t.comparison),
            watching: bot.map(|b| GhostStatus {
                world: b.world,
                weapon: carve_sim::Weapon::Empty,
                eye: b.replay.eye(),
                speed: b.speed,
                buttons: b.pose.buttons,
            }),
        }
    }

    fn restart(&mut self, services: &Services<'_>, track: u16) -> Result<()> {
        let track = if self.core.layout != services.shared.epoch
            && services.courses().track(track).is_none()
        {
            0
        } else {
            track
        };
        let stage = if self.core.track == track && self.core.layout == services.shared.epoch {
            self.core.board.stage
        } else {
            0
        };
        self.start(
            services,
            track,
            stage,
            if stage == 0 { 0 } else { self.core.branch },
        )
    }

    fn start(
        &mut self,
        services: &Services<'_>,
        track: u16,
        stage: u16,
        branch: u16,
    ) -> Result<()> {
        let course = services.course(track)?;
        let style = self.player.style;
        let mut player = course.stage_spawn(stage, branch)?.spawn();
        player.style = style;
        let io = services.initial_io();
        if stage > 0 {
            use carve_sim::TraceWorld;
            ensure!(
                !services
                    .map
                    .world(&io)
                    .trace(
                        player.position,
                        player.position,
                        services.physics().body.hull(false),
                        carve_sim::PLAYER_SOLID
                    )
                    .hit(),
                "Stage spawn obstructed"
            );
        }
        self.core
            .timer
            .reset(course, services.physics(), &player, stage)?;
        self.core.spectating = false;
        self.change_attempt();
        self.replays.pending_replay = None;
        self.core.selection = None;
        self.core.inputs.restart();
        self.practice.repeat = None;
        self.player = player;
        self.io = io;
        self.view_epoch = self.view_epoch.wrapping_add(1);
        let board = Board {
            map: services.map_id(),
            sim_version: services.physics().sim_version(),
            content: services.map.collision.content,
            rules: course.board_rules(services.setup().mode, stage, style),
            style,
            track,
            stage,
        };
        if self.replays.watching.is_some() {
            self.replays.leave_replay(self.core.board);
        }
        if self.core.board != board || self.core.layout != services.shared.epoch {
            self.replays.replay_bookmark = None;
            self.replays.clear_comparisons();
            self.replays.pending_replay = None;
            self.standing.pr_ns = None;
            self.standing.lines = Default::default();
            self.practice.clear();
        }
        self.core.active = services.shared.courses.clone();
        self.core.competition = services.shared.competition.clone();
        self.core.pinned = false;
        self.core.layout = services.shared.epoch;
        self.core.board = board;
        self.core.track = track;
        self.core.branch = branch;
        self.core.timer_tone = None;
        self.clear_result();
        self.standing.launch_rank = None;
        self.standing.card.finish = None;
        self.standing.card.rank_gain = None;
        self.standing.card.prespeed_limit = course.start_limit(stage, branch);
        if self.standing.card.stage != self.card_stage() {
            self.stage_ranks(services)?;
        }
        #[cfg(feature = "experimental-extensions")]
        self.feedback.reset_observers();
        self.core.previous = [0.; 2];
        self.core.monitor.reset();
        for bot in self.replays.ghosts.iter_mut().flatten() {
            bot.started = self.core.clock;
        }
        Ok(())
    }
}

impl Host {
    pub fn new(
        map: &Map,
        cfg: Physics,
        db: Box<dyn Store>,
        name: &str,
        directory: u32,
        supplement: u32,
    ) -> Result<Self> {
        Self::configured(
            map,
            cfg,
            db,
            name,
            directory,
            supplement,
            Setup::for_map(name),
        )
    }

    pub fn configured(
        map: &Map,
        cfg: Physics,
        mut db: Box<dyn Store>,
        name: &str,
        directory: u32,
        supplement: u32,
        setup: Setup,
    ) -> Result<Self> {
        setup.extensions.validate()?;
        pages::warmup();
        let id = db.map_gameplay(name, directory, map.collision.content.map_sha256)?;
        db.mount(map.revision(directory, supplement))?;
        let features = setup.features;
        let mut saved = if features.zones {
            db.zones(id)?
        } else {
            vec![]
        };
        let saved_digest = courses::CourseRules::saved_digest(&mut saved);
        let courses = if features.zones {
            Courses::for_mode(map, cfg, setup.mode, name, directory, supplement, saved)?
        } else {
            Courses::compile(
                map,
                cfg,
                setup.mode,
                supplement,
                courses::Source::Practice,
                vec![],
            )?
        };
        let mut host = Self {
            timing: features.zones.then(timer::Timing::default),
            ballot: mapvote::Ballot::new(Control::Vote),
            shared: Shared {
                competition: Competition::Practice,
                network: None,
                content: map.collision.content,
                prepared: Default::default(),
                playback_map: None,
                scratch: db.scratch(),
                starts_closed: false,
                db,
                world_lines: Default::default(),
                courses: Arc::new(courses),
                saved_digest,
                courses_compiled: 0,
                overtime: false,
                map_id: id,
                directory,
                supplement,
                cfg,
                initial_io: map.initial_spawn_io(cfg),
                epoch: 1,
                name: name.into(),
                setup,
                announcement: None,
            },
            observers: Default::default(),
            playback: Default::default(),
            events: Events::default(),
        };
        host.shared.certify_local();
        Ok(host)
    }
    /// Count before sealing or enqueueing, independent of successful writes.
    pub fn eligible_finishes(&self) -> u64 {
        self.events.eligible
    }
    pub fn setup(&self) -> &Setup {
        &self.shared.setup
    }
    /// Records committed by the most recent movement, including stages
    /// inside a full run. Share them before advancing the next player.
    pub fn world_records(&self) -> &[WorldRecord] {
        &self.events.worlds
    }
    pub fn take_announcement(&mut self) -> Option<Announcement> {
        self.shared.announcement.take()
    }
    pub fn scratch(&self) -> bool {
        self.shared.scratch
    }
    pub fn access(&self) -> Option<&carve_db::Access> {
        self.shared.db.access()
    }
    pub fn standing(&self, id: PlayerId) -> Option<u32> {
        self.shared.db.standing(id)
    }
    pub fn close_starts(&mut self, closed: bool) {
        self.shared.starts_closed = closed;
    }
    /// Changing channel control also retires any partially filled ballot.
    pub fn set_control(&mut self, control: Control) {
        self.ballot.control(control);
    }
    pub fn ballot(&mut self) -> &mut mapvote::Ballot {
        &mut self.ballot
    }
    pub fn nomination_epoch(&self) -> u32 {
        self.ballot.nomination_epoch()
    }
    pub fn ballot_revision(&self, viewer: PlayerId) -> mapvote::VoteRevision {
        self.ballot.revision(viewer)
    }
    pub fn nomination(&self, player: PlayerId) -> Option<&str> {
        self.setup()
            .rotation
            .get(self.ballot.nomination(player)?)
            .map(String::as_str)
    }
    pub fn vote_prompt(&self, viewer: PlayerId) -> Option<mapvote::VotePrompt<'_>> {
        self.ballot.prompt(viewer)
    }
    pub fn start_extend_vote(
        &mut self,
        _map: &Map,
        available: &[usize],
        reset_mins: u16,
        remaining_secs: u64,
    ) -> bool {
        self.ballot.start_extend_vote(
            &mut self.shared.catalog(),
            available,
            reset_mins,
            remaining_secs,
        )
    }
    /// The runtime supplies the same monotonic clock as the channel lease.
    pub fn advance_ballot(&mut self, _map: &Map, now: std::time::Instant) {
        if self.shared.setup.features.mapvote {
            self.ballot.advance(&mut self.shared.catalog(), now);
        }
    }
    pub fn take_extension(&mut self) -> Option<std::time::Duration> {
        let mapvote::BallotDecision::Extend = self.ballot.pending()? else {
            return None;
        };
        self.ballot.take();
        Some(mapvote::EXTENSION)
    }
    pub fn requested_change(&self) -> Option<&str> {
        let mapvote::BallotDecision::Select {
            map: i,
            rtv: Some(_),
            ..
        } = self.ballot.pending()?
        else {
            return None;
        };
        self.setup().rotation.get(*i).map(String::as_str)
    }
    pub fn take_change(&mut self) -> Option<String> {
        let map = self.requested_change()?.to_owned();
        self.ballot.take();
        Some(map)
    }
    pub fn courses(&self) -> &Courses {
        &self.shared.courses
    }
    pub fn physics(&self) -> Physics {
        self.shared.cfg
    }
    pub fn map_id(&self) -> MapId {
        self.shared.map_id
    }
    pub fn map_tier(&self) -> Option<u8> {
        self.shared.db.tier(self.shared.map_id).ok().flatten()?.tier
    }
    pub fn boards(&self) -> &dyn BoardReader {
        self.shared.db.as_ref()
    }
    pub fn admin(&mut self) -> &mut dyn carve_db::AdminPort {
        self.shared.db.as_mut()
    }
    pub fn backend(&mut self) -> &mut dyn carve_db::Backend {
        self.shared.db.as_mut()
    }
    #[doc(hidden)]
    pub fn storage(&mut self) -> &mut dyn Store {
        self.shared.db.as_mut()
    }

    pub fn join(&mut self, map: &Map, name: &str, editor: bool) -> Result<Runner> {
        self.join_as(map, PlayerId::fixture(name), "fixture", name, editor)
    }

    pub fn join_as(
        &mut self,
        map: &Map,
        id: PlayerId,
        provider: &str,
        name: &str,
        editor: bool,
    ) -> Result<Runner> {
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        if !id.unranked() {
            services.shared.db.account(id, provider, name)?;
        } else {
            ensure!(provider == "guest", "invalid guest namespace");
        }
        let mut runner = Runner {
            id,
            name: name.into(),
            player: Player::default(),
            io: MapState::default(),
            view_epoch: 0,
            core: Competitive {
                selection: None,
                timer_tone: None,
                monitor: Monitor::default(),
                previous: [0.; 2],
                air_tick: None,
                spectating: false,
                attempt: 0,
                pending_finish: None,
                timer: trial::TrialState::new(
                    services.physics(),
                    services.setup().features.zones && services.setup().features.replays,
                ),
                inputs: cin::Stream::new(services.physics()),
                clock: 0,
                track: 0,
                branch: 0,
                layout: 0,
                active: services.shared.courses.clone(),
                competition: services.shared.competition.clone(),
                pinned: false,
                board: Board {
                    map: services.map_id(),
                    sim_version: services.physics().sim_version(),
                    style: Default::default(),
                    content: map.collision.content,
                    rules: [0; 32],
                    stage: 0,
                    track: 0,
                },
            },
            standing: Standings {
                lines: Default::default(),
                card: CourseSummary {
                    map: ArrayString::from(services.name()).unwrap_or_default(),
                    interval_ns: services.physics().rate.interval().as_nanos() as u32,
                    max_velocity: services.physics().max_velocity,
                    ..Default::default()
                },
                launch_rank: None,
                results: completion::Results::default(),
                pr_ns: None,
            },
            feedback: Feedback {
                notice: PluginNotice::default(),
                previous_notices: VecDeque::with_capacity(NOTICE_HISTORY - 1),
                history_evicted: 0,
                undelivered: 0,
                notice_overflow: 0,
                hidden: false,
                #[cfg(feature = "experimental-extensions")]
                ext: Default::default(),
            },
            grants: Authority {
                administrator: editor,
                editor,
            },
            replays: ReplayBank {
                tools_epoch: 1,
                ..Default::default()
            },
            practice: practice::Practice::new(),
        };
        runner.restart(&services, 0)?;
        runner.ranks(&mut services)?;
        #[cfg(feature = "experimental-extensions")]
        if !services.setup().extensions.runner.is_empty() {
            extensions::Presentation.on_join(services.setup(), &mut runner.feedback);
        }
        self.observers.deliver(&mut runner, Hook::Join);
        if self.setup().features.mapvote {
            self.ballot.join(runner.id);
        }
        Ok(runner)
    }
    pub fn leave(&mut self, _map: &Map, r: &Runner) {
        if self.shared.setup.features.mapvote {
            self.ballot.leave(&mut self.shared.catalog(), r.id);
        }
        self.observers.leave(r.id);
    }
    /// Restart on the current track via the same reset as a runner command.
    pub fn restart(&mut self, map: &Map, runner: &mut Runner) -> Result<()> {
        let services = Services {
            map,
            shared: &mut self.shared,
        };
        runner.restart(&services, runner.core.track)
    }
    pub fn layout_epoch(&self) -> u32 {
        self.shared.epoch
    }
    pub fn courses_compiled(&self) -> u64 {
        self.shared.courses_compiled
    }
    pub fn set_overtime(&mut self, protected: bool) {
        self.shared.overtime = protected;
    }
    pub fn refresh_courses(&mut self, map: &Map, directory: u32) -> Result<()> {
        let s = &mut self.shared;
        if !s.setup.features.zones {
            return Ok(());
        }
        let mut zones = s.db.zones(s.map_id)?;
        let digest = courses::CourseRules::saved_digest(&mut zones);
        if digest == s.saved_digest {
            return Ok(());
        }
        let next = Courses::for_mode(
            map,
            s.cfg,
            s.setup.mode,
            &s.name,
            directory,
            s.supplement,
            zones,
        )?;
        s.courses_compiled += 1;
        s.saved_digest = digest;
        if s.courses.layout_digest() != next.layout_digest() {
            s.epoch = s.epoch.wrapping_add(1);
        }
        s.replace_courses(next);
        Ok(())
    }
    pub fn refresh_ranks(&mut self, map: &Map, r: &mut Runner) -> Result<()> {
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        r.refresh_replays(services.db());
        r.ranks(&mut services)
    }
    pub fn tick(&mut self, _map: &Map, clock: u32) {
        self.observers.tick(clock);
    }

    pub fn command(&mut self, map: &Map, runner: &mut Runner, line: &str) -> Result<()> {
        self.execute(map, runner, CommandTable::parse(line)?)
    }

    pub fn execute(&mut self, map: &Map, runner: &mut Runner, cmd: Command<'_>) -> Result<()> {
        let args = cmd.args;
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        if let Some(drill) = cmd.repeat() {
            if services.setup().features.practice
                && services.setup().features.zones
                && services.setup().mode == Mode::Surf
                && services.course(runner.core.track)?.stages > 0
            {
                return transition::repeat(&mut services, runner, args, drill);
            }
            ensure!(
                !drill,
                "Stage repeat requires a staged surf course and practice"
            );
        }
        if matches!(cmd.action, Action::DeleteRecord | Action::Invalidate) {
            let name = cmd.name.as_str();
            ensure!(
                runner.grants.administrator,
                "administrator permission required"
            );
            let (id, reason) = if cmd.action == Action::DeleteRecord {
                let wr = services
                    .db()
                    .best(runner.core.board, None)?
                    .context("no record on this board")?;
                (wr.id, args)
            } else {
                let (number, msg) = args.split_once(' ').unwrap_or((args, ""));
                (carve_db::RecordId(number.parse()?), msg)
            };
            services.shared.db.invalidate(
                id,
                runner.id,
                if reason.is_empty() { name } else { reason },
            )?;
            runner.ranks(&mut services)?;
            runner.notice(format_args!("Invalidation requested for run {}", id.0));
            return Ok(());
        }
        match cmd.action {
            Action::Help => {
                runner.notice(format_args!("{}", CommandTable::help(services.setup())));
                return Ok(());
            }
            Action::Nominate
            | Action::NextMap
            | Action::Extend
            | Action::RockTheVote
            | Action::Vote
            | Action::VoteChoice(_)
                if services.setup().features.mapvote =>
            {
                let mut member = runner.member();
                self.ballot
                    .command(&mut services.shared.catalog(), &mut member, cmd)?;
                if member.nomination_changed {
                    runner.replays.tools_changed();
                }
                return Ok(());
            }
            Action::Shortcut(_) if services.setup().mode != Mode::Bhop => {
                bail!("style shortcuts require bhop")
            }
            _ => {}
        }
        if cmd.action == Action::Custom {
            return self.observers.command(runner, cmd);
        }
        let setup = services.setup();
        match cmd.action.handler() {
            Some(Handler::Maps) => {
                mapvote::Maps.on_command(&mut services.shared.catalog(), &mut runner.member(), cmd)
            }
            Some(Handler::Navigation) => modes::Navigation.on_command(&mut services, runner, cmd),
            Some(Handler::Surf) if setup.mode == Mode::Surf => {
                modes::Surf.on_command(&mut services, runner, cmd)
            }
            Some(Handler::Timing) if setup.features.zones => self
                .timing
                .as_mut()
                .context("missing timer")?
                .on_command(&mut services, runner, cmd),
            Some(Handler::Records) if setup.features.zones => {
                records::PersonalBests.on_command(&mut services, runner, cmd)
            }
            Some(Handler::Replays) if setup.features.replays => {
                let mut ports = services.replay_ports(&mut self.playback);
                runner.with_replay(|r| replays::Replays.on_command(&mut ports, r, cmd))
            }
            Some(Handler::Practice) if setup.features.practice => {
                runner.practice_command(&services, cmd)
            }
            #[cfg(feature = "experimental-extensions")]
            Some(Handler::Presentation) if !setup.extensions.runner.is_empty() => {
                extensions::Presentation.on_command(services.setup(), &mut runner.feedback, cmd)
            }
            _ => bail!("unknown command, try !help"),
        }
    }

    /// Adopt an edit before the next snapshot, even for an earlier slot
    /// in this tick. Detached attempts retain their pinned proof layout.
    pub fn sync_course(&mut self, map: &Map, runner: &mut Runner) -> Result<()> {
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        if runner.core.layout != services.shared.epoch
            && services.shared.overtime
            && runner.phase() == Phase::Running
        {
            runner.core.pinned = true;
        }
        // A protected attempt owns its exact movement, timer and proof
        // layout. Keep the finish panel until a reset, even after promotion.
        if runner.core.layout != services.shared.epoch
            && !(runner.core.pinned && matches!(runner.phase(), Phase::Running | Phase::Finished))
        {
            let track = if services.courses().track(runner.core.track).is_some() {
                runner.core.track
            } else {
                0
            };
            runner.restart(&services, track)?;
            runner.ranks(&mut services)?;
            runner.notice(format_args!("Course updated. Run reset."));
        }
        Ok(())
    }

    /// The caller decides when a fixed tick occurs. A command has no
    /// control over tick duration or the number of steps performed.
    pub fn step(&mut self, map: &Map, runner: &mut Runner, input: UserCmd) -> Result<Step> {
        self.events.tape = None;
        self.events.pending.clear();
        self.events.worlds.clear();
        runner.core.air_tick = None;
        self.sync_course(map, runner)?;
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        let input = if runner.retry(&services) {
            runner.player.look()
        } else {
            input
        };
        runner.core.clock = runner.core.clock.wrapping_add(1);
        let before = runner.player;
        let mut input = if input.valid() { input } else { before.look() };
        // Apply chat/console changes at the same boundary as slot keys,
        // before capture. An explicit key in this command takes precedence.
        if let Some(tool) = runner.core.selection.take()
            && input.buttons & carve_sim::buttons::EQUIP == 0
        {
            input.buttons |= tool.bits();
        }
        let result = if runner.watching() {
            Step::default()
        } else {
            if runner.phase() != Phase::Practice {
                if runner.phase() != Phase::Running
                    && (runner.phase() != Phase::Ready || before.grounded())
                {
                    runner.core.inputs.idle();
                }
                runner.core.inputs.push(&before, &runner.io, input)?;
            }
            map.step_course(
                &services.physics(),
                Some(
                    &runner
                        .core
                        .active
                        .track(runner.core.track)
                        .context("missing active course")?
                        .rules,
                ),
                &mut runner.player,
                &mut runner.io,
                input,
            )
        };
        if result.reset_view {
            runner.view_epoch = runner.view_epoch.wrapping_add(1);
        }
        if result.died || !runner.player.position.is_finite() || !runner.player.velocity.is_finite()
        {
            runner.restart(&services, runner.core.track)?;
            runner.notice(format_args!("Respawned"));
            return Ok(result);
        }
        let events = &mut self.events;
        if result.teleported {
            events.emit(Event::Teleport)?;
        }
        let movement = Movement {
            before,
            input,
            result,
        };
        let mut selected = None;
        #[cfg(feature = "experimental-extensions")]
        let mut sample = None;
        if !runner.watching() {
            let t = detect::sample(
                runner.core.clock as u32,
                services.physics(),
                &runner.player,
                &movement,
                &mut runner.core.previous,
            );
            runner.core.air_tick = Some(detect::AirTick::from_sample(t, &runner.player, &movement));
            if runner.core.competition.ranked() {
                runner.core.monitor.observe(t);
            }
            #[cfg(feature = "experimental-extensions")]
            {
                sample = Some(t);
            }
            if let Some(timing) = &mut self.timing {
                let captured = timing.capture(&mut services, runner, &movement, events)?;
                let compared = captured.compare(&mut services, runner)?;
                selected = compared
                    .submit(&mut services, runner)
                    .inspect_err(|_| runner.core.timer.invalidate())?;
            } else {
                runner
                    .core
                    .timer
                    .observe_untimed(services.setup().mode, &runner.player, &movement);
            }
        }
        if let Some(cue) = selected {
            runner.emit_tone(runner.clock(), cue);
        }
        for record in &events.worlds {
            record.apply(runner);
        }
        if runner.standing.card.stage != runner.card_stage() {
            runner.stage_ranks(&services)?;
        }
        // The entire authoritative step, including submission and result
        // publication, is complete before any optional observer sees it.
        if services.setup().features.replays && (events.tape.is_some() || runner.replays.active()) {
            let started = events.pending.iter().any(|e| matches!(e, Event::Start));
            let mut ports = services.replay_ports(&mut self.playback);
            let tape = events.tape.take();
            if let Err(e) = runner.with_replay(|r| {
                if let Some(tape) = tape {
                    r.bank
                        .finished_replay(ReplayLoad::personal(tape, r.name), r.clock);
                }
                replays::Replays.advance(&mut ports, r, started)
            }) {
                runner.drop_playback();
                runner.notice(format_args!("Replay unavailable  •  {e}"));
            }
        }
        #[cfg(feature = "experimental-extensions")]
        if let Some(t) = sample {
            runner.feedback.present_sample(t);
        }
        self.observers
            .publish(runner, &movement, &events.pending, selected);
        Ok(result)
    }
}
