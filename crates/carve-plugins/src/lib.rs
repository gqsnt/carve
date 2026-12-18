//! Typed, compiled-in time trial plugins. The host owns shared services.
//! All mutable runner state is slot-local, including map I/O and ghosts.
pub mod cin;
mod competition;
pub use competition::*;
pub mod courses;
pub mod detect;
mod extensions;
pub mod ghost;
mod mapvote;
mod modes;
pub use detect::{Monitor, SignalCounts, observe};
mod pages;
mod practice;
mod setup;
pub use setup::{Announcement, Features, Setup, Topic};
mod records;
mod replays;
pub use replays::ReplayLoad;
mod timer;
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
                .timer
                .comparison
                .and_then(|c| c.personal)
                .map(|d| d.millis)
            {
                Some(v) if v < 0 => AudioCue::SplitFaster,
                Some(v) if v > 0 => AudioCue::SplitSlower,
                _ => AudioCue::Split,
            },
            Event::Complete(run, _) | Event::Unranked(run) if run.board != runner.board => {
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
pub struct Events {
    eligible: u64,
    clock: u64,
    writer: Option<writer::Writer>,
    pending: ArrayVec<Event, 97>,
    worlds: ArrayVec<WorldRecord, 64>,
}

impl Events {
    pub fn emit(&mut self, event: Event) -> Result<()> {
        self.pending
            .try_push(event)
            .map_err(|_| anyhow::anyhow!("too many simultaneous plugin events"))
    }
}

pub struct Command<'a> {
    pub name: &'a str,
    pub args: &'a str,
}

fn shorthand(name: &str) -> Option<(&str, &str)> {
    let (kind, arg) = name.split_at_checked(1)?;
    let digits = match kind {
        "s" => arg.strip_suffix(['a', 'b']).unwrap_or(arg),
        "b" => arg,
        _ => return None,
    };
    (!digits.is_empty() && digits.bytes().all(|v| v.is_ascii_digit())).then_some((kind, arg))
}

/// Public runner shortcuts accepted in a client profile or cfg import.
/// The active server still checks that the relevant module is enabled.
/// Local administration and course editing are intentionally excluded.
pub fn bindable(name: &str) -> bool {
    shorthand(name).is_some() || runner_commands(None, Features::ALL).any(|word| word == name)
}

/// Read the same command lists used for dispatch, filtered by the server's
/// advertised features. Profiles can accept both modes before connecting.
pub fn runner_commands(mode: Option<Mode>, f: Features) -> impl Iterator<Item = &'static str> {
    [
        (true, &["help", "commands"][..]),
        (true, modes::Navigation.commands()),
        (
            true,
            extensions::Presentation::new(mode.unwrap_or(Mode::Bhop), f).commands(),
        ),
        (mode != Some(Mode::Bhop), modes::Surf.commands()),
        (mode != Some(Mode::Surf), modes::Bhop.commands()),
        (true, mapvote::Maps.commands()),
        (f.mapvote, mapvote::Vote::default().commands()),
        (f.zones, records::PersonalBests.commands()),
        (f.replays, replays::Replays::default().commands()),
        (f.practice, practice::PracticeCommands.commands()),
    ]
    .into_iter()
    .filter(|(active, _)| *active)
    .flat_map(|(_, commands)| commands.iter().copied())
}

pub trait Plugin: Send {
    fn on_audio(&mut self, _: &Runner, _: AudioCue) {}
    fn commands(&self) -> &'static [&'static str] {
        &[]
    }
    fn on_join(&mut self, _: &mut Services<'_>, _: &mut Runner) {}
    fn on_leave(&mut self, _: &mut Services<'_>, _: &Runner) {}
    fn on_tick(&mut self, _: &mut Services<'_>, _: u32) {}
    fn on_command(&mut self, _: &mut Services<'_>, _: &mut Runner, _: Command<'_>) -> Result<()> {
        Ok(())
    }
    fn on_move(
        &mut self,
        _: &mut Services<'_>,
        _: &mut Runner,
        _: &Movement,
        _: &mut Events,
    ) -> Result<()> {
        Ok(())
    }
    fn on_event(&mut self, _: &mut Services<'_>, _: &mut Runner, _: Event) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Vote,
    Owner,
    Staff,
    Locked,
}

struct Shared {
    competition: Competition,
    content: carve_db::ContentIdentity,
    prepared: Arc<std::sync::atomic::AtomicU64>,
    seeks: u64,
    playback_map: Option<replays::SharedMap>,
    name: String,
    setup: Setup,
    announcement: Option<Announcement>,
    change: Option<usize>,
    control: Control,
    // These are world properties, independent of restartable runner state.
    scratch: bool,
    starts_closed: bool,
    ballot_generation: u32,
    extension_ticks: u32,
    extension_pending: bool,
    db: Box<dyn Store>,
    courses: Arc<Courses>,
    saved_digest: carve_sim::Hash,
    courses_compiled: u64,
    overtime: bool,
    map_id: MapId,
    supplement: u32,
    cfg: Physics,
    epoch: u32,
}

pub struct Services<'a> {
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
    fn records(&mut self) -> &mut dyn carve_db::RecordSink {
        self.shared.db.as_mut()
    }
    pub fn physics(&self) -> Physics {
        self.shared.cfg
    }
    pub fn map_id(&self) -> MapId {
        self.shared.map_id
    }

    fn change_zones(
        &mut self,
        actor: PlayerId,
        reason: &str,
        mut zones: Vec<carve_db::Zone>,
    ) -> Result<()> {
        let digest = courses::CourseRules::saved_digest(&mut zones);
        if digest == self.shared.saved_digest {
            return Ok(());
        }
        let courses = Courses::compile(
            self.map,
            self.shared.cfg,
            self.setup().mode,
            self.shared.supplement,
            courses::Source::Saved,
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
        Ok(())
    }

    fn course(&self, track: u16) -> Result<&Course> {
        self.courses().track(track).context("unknown course")
    }
}

/// A standard plugin can maintain state keyed by the player ID. The host
/// delivers movement before derived events and resolves commands at registration.
pub struct Host {
    shared: Shared,
    plugins: Vec<Box<dyn Plugin>>,
    events: Events,
}

#[derive(Clone)]
pub struct GhostBot {
    source: Option<ReplayLoad>,
    pub record: Record,
    replay: Ghost,
    preview: Option<Box<MapState>>,
    playback: Option<Box<replays::Playback>>,
    rival: bool,
    brush_key: u32,
    // Keep this replay's original split line even if a faster WR arrives.
    timeline: Arc<[(u16, Split)]>,
    pub pose: Frame,
    pub world: bool,
    /// Persists across snapshots so loss of the exact teleport frame
    /// cannot produce an interpolated flight back through the map.
    pub cut: u8,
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

pub struct Runner {
    pub id: PlayerId,
    pub name: String,
    pub player: Player,
    selection: Option<carve_sim::Equip>,
    pub io: MapState,
    pub notice: PluginNotice,
    previous_notices: VecDeque<PluginNotice>,
    pub history_evicted: u64,
    undelivered: usize,
    pub notice_overflow: u64,
    editor: bool,
    administrator: bool,
    pub hidden: bool,
    pub timer_tone: Option<(u64, TimerEdge)>,
    monitor: Monitor,
    previous: [f32; 2],
    ext: extensions::Runtime,
    lines: records::Lines,
    card: CourseSummary,
    launch_rank: Option<u32>,
    /// Changed by explicit view/position resets. Clients discard stale look deltas.
    pub view_epoch: u32,
    pub ghosts: [Option<GhostBot>; 2],
    watching: Option<usize>,
    stance: Stance,
    attempt: u64,
    pending_finish: Option<u64>,
    pending_replay: Option<Box<replays::Pending>>,
    event_unranked: bool,
    timer: trial::TrialState,
    inputs: cin::Stream,
    practice: practice::Practice,
    repeat: Option<practice::Repeat>,
    clock: u64,
    track: u16,
    branch: u16,
    layout: u32,
    active: Arc<Courses>,
    competition: Competition,
    pinned: bool,
    board: Board,
    pub wr_ns: Option<u64>,
    pub pr_ns: Option<u64>,
}

impl Runner {
    fn emit_tone(&mut self, clock: u64, cue: AudioCue, plugins: &mut [Box<dyn Plugin>]) {
        if let Some(tone) = cue.timer() {
            self.timer_tone = Some((clock, tone));
            if self.phase() == Phase::Finished {
                self.card.finish = Some(tone);
            }
            for plugin in plugins {
                plugin.on_audio(self, cue);
            }
        }
    }
    pub fn set_authority(&mut self, grants: carve_db::admin::Grants) {
        self.editor = grants.edit;
        self.administrator = grants.admin;
    }
    pub fn signals(&self) -> Option<SignalCounts> {
        self.competition.ranked().then_some(self.monitor.counts)
    }
    pub fn stage(&self) -> u16 {
        self.timer.stage
    }
    pub fn active_course(&self) -> Option<&Course> {
        self.active.track(self.track)
    }
    pub fn active_layout(&self) -> carve_sim::Hash {
        self.active.layout_digest()
    }
    pub fn track(&self) -> u16 {
        self.track
    }
    pub fn capture_bytes(&self) -> usize {
        self.inputs.len() + self.timer.recording_bytes()
    }

    pub fn split_count(&self) -> u16 {
        self.timer.main.splits.len() as u16
    }
    pub fn event_ranking(&mut self, eligible: bool) {
        self.event_unranked = !eligible;
    }
    pub fn clock(&self) -> u64 {
        self.clock
    }
    pub fn board(&self) -> Board {
        self.board
    }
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

    pub fn phase(&self) -> Phase {
        self.timer.main.phase
    }
    pub fn stance(&self) -> Stance {
        self.stance
    }
    pub fn attempt(&self) -> u64 {
        self.attempt
    }

    fn change_attempt(&mut self) {
        self.attempt = self.attempt.wrapping_add(1);
        // Follow/rival jobs only add a ghost. A pending view change
        // belongs to the attempt that requested it.
        if matches!(
            self.pending_replay.as_deref(),
            Some(replays::Pending::Spectate { .. })
        ) {
            self.pending_replay = None;
        }
    }

    fn practice(&mut self) {
        self.change_attempt();
        self.stance = Stance::Practice;
        self.timer.practice();
    }
    pub fn watching(&self) -> bool {
        self.stance == Stance::Spectate
    }
    pub fn live(&self) -> bool {
        self.watching() && self.watching.is_none()
    }
    pub fn watch_live(&mut self) {
        self.change_attempt();
        self.stance = Stance::Spectate;
        self.inputs.clear();
        self.watching = None;
        self.ghosts = [None, None];
        self.pending_replay = None;
        self.repeat = None;
        self.timer.park(&self.player);
        self.view_epoch = self.view_epoch.wrapping_add(1);
    }

    /// One parking slot, even when changing focus. Do not recover elapsed
    /// competitive time or teleport the body back to spawn on return.
    pub fn back(&mut self) {
        if !self.watching() {
            return;
        }
        self.change_attempt();
        self.watching = None;
        self.ghosts = [None, None];
        self.stance = if self.phase() == Phase::Practice {
            Stance::Practice
        } else {
            Stance::Run
        };
        self.inputs.restart();
        self.view_epoch = self.view_epoch.wrapping_add(1);
    }

    /// First-person playback supplies an isolated display checkpoint,
    /// leaving all live collisions and delayed actions untouched.
    pub fn view_io(&self) -> &MapState {
        self.watching
            .and_then(|i| self.ghosts.get(i)?.as_ref()?.preview.as_deref())
            .unwrap_or(&self.io)
    }

    /// Compatibility for command-only launch fixtures.
    #[doc(hidden)]
    pub fn readout(&self) -> HudFacts {
        self.hud_facts()
    }

    pub fn hud_facts(&self) -> HudFacts {
        let bot = self
            .watching
            .and_then(|slot| self.ghosts.get(slot)?.as_ref());
        let t = &self.timer;
        let completed = bot.map(GhostBot::progress);
        let progress = completed.and_then(|rows| rows.last());
        let (selection, saved) = self.practice.counts();
        HudFacts {
            phase: t.main.phase,
            track: self.track,
            stage: bot.map_or(t.stage, |b| {
                progress.map_or(b.record.run.board.stage.max(1), |p| p.0)
            }),
            single_stage: self.board.stage > 0,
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
            wr_ns: self.wr_ns,
            pr_ns: self.pr_ns,
            hidden: self.hidden,
            comparison: progress
                .map(|p| records::compare(p.1, &self.lines))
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
        let track =
            if self.layout != services.shared.epoch && services.courses().track(track).is_none() {
                0
            } else {
                track
            };
        let stage = if self.track == track && self.layout == services.shared.epoch {
            self.board.stage
        } else {
            0
        };
        self.start(
            services,
            track,
            stage,
            if stage == 0 { 0 } else { self.branch },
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
        let io = MapState::default();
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
        self.stance = Stance::Run;
        self.change_attempt();
        self.pending_replay = None;
        self.timer
            .reset(course, services.physics(), &player, stage)?;
        self.selection = None;
        self.inputs.restart();
        self.event_unranked = false;
        self.repeat = None;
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
        if self.watching.take().is_some() {
            self.ghosts = [None, None];
        }
        if self.board != board || self.layout != services.shared.epoch {
            self.ghosts = [None, None];
            self.pending_replay = None;
            self.wr_ns = None;
            self.pr_ns = None;
            self.lines = Default::default();
            self.practice.clear();
        }
        self.active = services.shared.courses.clone();
        self.competition = services.shared.competition.clone();
        self.pinned = false;
        self.layout = services.shared.epoch;
        self.board = board;
        self.track = track;
        self.branch = branch;
        self.timer_tone = None;
        self.launch_rank = None;
        self.card.finish = None;
        self.card.rank_gain = None;
        self.card.prespeed_limit = course.start_limit(stage, branch);
        if self.card.stage != self.card_stage() {
            self.stage_ranks(services)?;
        }
        self.ext.reset();
        self.previous = [0.; 2];
        self.monitor.reset();
        for bot in self.ghosts.iter_mut().flatten() {
            bot.started = self.clock;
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
        db: Box<dyn Store>,
        name: &str,
        directory: u32,
        supplement: u32,
        setup: Setup,
    ) -> Result<Self> {
        Self::configured_in(map, cfg, db, name, directory, supplement, setup, None)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The map identity and network policy are independent loader inputs"
    )]
    pub fn configured_in(
        map: &Map,
        cfg: Physics,
        mut db: Box<dyn Store>,
        name: &str,
        directory: u32,
        supplement: u32,
        setup: Setup,
        network: Option<NetworkCompetition>,
    ) -> Result<Self> {
        pages::warmup();
        let id = db.map(name, directory)?;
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
        let mode = setup.mode;
        let mut host = Self {
            shared: Shared {
                competition: Competition::Practice,
                content: map.collision.content,
                prepared: Default::default(),
                seeks: 0,
                playback_map: None,
                scratch: db.scratch(),
                starts_closed: false,
                db,
                courses: Arc::new(courses),
                saved_digest,
                courses_compiled: 0,
                overtime: false,
                map_id: id,
                supplement,
                cfg,
                epoch: 1,
                name: name.into(),
                setup,
                announcement: None,
                change: None,
                control: Control::Vote,
                ballot_generation: 0,
                extension_ticks: 0,
                extension_pending: false,
            },
            plugins: vec![],
            events: Events::default(),
        };
        if let Some(policy) = network {
            host.network(policy)?;
        } else {
            host.shared.certify(None);
        }
        host.register(mapvote::Maps)?;
        host.register(modes::Navigation)?;
        let presentation = extensions::Presentation::new(mode, features);
        if !presentation.commands().is_empty() {
            host.register(presentation)?;
        }
        match mode {
            Mode::Bhop => host.register(modes::Bhop)?,
            Mode::Surf => host.register(modes::Surf)?,
        }
        if features.zones {
            host.register(timer::Timing::default())?;
            host.register(records::PersonalBests)?;
        }
        if features.replays {
            host.register(replays::Replays::default())?;
        }
        if features.practice {
            host.register(practice::PracticeCommands)?;
        }
        if features.mapvote {
            host.register(mapvote::Vote::default())?;
        }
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
        let s = &mut self.shared;
        if s.control != control {
            s.control = control;
            s.ballot_generation = s.ballot_generation.wrapping_add(1);
            s.change = None;
            s.extension_ticks = 0;
            s.extension_pending = false;
        }
    }
    pub fn delay_rotation(&mut self) {
        self.shared.extension_pending = true;
        self.shared.extension_ticks = self.shared.cfg.rate.ticks(mapvote::EXTENSION.as_secs_f32());
        self.shared.change = None;
    }
    pub fn take_extension(&mut self) -> Option<std::time::Duration> {
        std::mem::take(&mut self.shared.extension_pending).then_some(mapvote::EXTENSION)
    }
    pub fn requested_change(&self) -> Option<&str> {
        self.shared
            .setup
            .rotation
            .get(self.shared.change?)
            .map(String::as_str)
    }
    pub fn take_change(&mut self) -> Option<String> {
        self.shared
            .setup
            .rotation
            .get(self.shared.change.take()?)
            .cloned()
    }
    pub fn register(&mut self, plugin: impl Plugin + 'static) -> Result<()> {
        for (i, &name) in plugin.commands().iter().enumerate() {
            ensure!(
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|v| v.is_ascii_lowercase() || v.is_ascii_digit() || v == b'_'),
                "invalid command name"
            );
            ensure!(
                !plugin.commands()[..i].contains(&name)
                    && self
                        .plugins
                        .iter()
                        .all(|entry| !entry.commands().contains(&name)),
                "duplicate command {name}"
            );
        }
        self.plugins.push(Box::new(plugin));
        Ok(())
    }
    pub fn courses(&self) -> &Courses {
        &self.shared.courses
    }
    pub fn physics(&self) -> Physics {
        self.shared.cfg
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
            editor,
            administrator: editor,
            hidden: false,
            ext: Default::default(),
            monitor: Monitor::default(),
            previous: [0.; 2],
            lines: Default::default(),
            card: CourseSummary {
                map: ArrayString::from(services.name()).unwrap_or_default(),
                interval_ns: services.physics().rate.interval().as_nanos() as u32,
                max_velocity: services.physics().max_velocity,
                ..Default::default()
            },
            launch_rank: None,
            player: Player::default(),
            selection: None,
            io: MapState::default(),
            notice: PluginNotice::default(),
            previous_notices: VecDeque::with_capacity(NOTICE_HISTORY - 1),
            history_evicted: 0,
            undelivered: 0,
            notice_overflow: 0,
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
            clock: 0,
            timer_tone: None,
            view_epoch: 0,
            practice: practice::Practice::default(),
            inputs: cin::Stream::new(services.physics()),
            event_unranked: false,
            timer: trial::TrialState::new(
                services.physics(),
                services.setup().features.zones && services.setup().features.replays,
            ),
            ghosts: [None, None],
            watching: None,
            stance: Stance::Run,
            attempt: 0,
            pending_finish: None,
            pending_replay: None,
            repeat: None,
            wr_ns: None,
            pr_ns: None,
        };
        runner.restart(&services, 0)?;
        runner.ranks(&services)?;
        for plugin in &mut self.plugins {
            plugin.on_join(&mut services, &mut runner);
        }
        Ok(runner)
    }
    pub fn leave(&mut self, map: &Map, r: &Runner) {
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        for plugin in &mut self.plugins {
            plugin.on_leave(&mut services, r);
        }
    }
    /// One authoritative start for an entire group, independent of every
    /// participant's previous track, saved position, style or replay state.
    pub fn sync_spawn(&mut self, map: &Map, r: &mut Runner, eligible: bool) -> Result<()> {
        let services = Services {
            map,
            shared: &mut self.shared,
        };
        let old = r.board;
        r.player.style = carve_sim::Style::Normal;
        r.start(&services, 0, 0, 0)?;
        r.ghosts = [None, None];
        r.pending_replay = None;
        r.practice.clear();
        r.event_ranking(eligible);
        if r.board != old {
            r.ranks(&services)?;
        }
        Ok(())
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
        let services = Services {
            map,
            shared: &mut self.shared,
        };
        for i in 0..2 {
            if let Some(bot) = r.ghosts[i].as_ref() {
                let record = services
                    .db()
                    .best(r.board, (!bot.world).then_some(bot.record.run.player))?;
                if record.as_ref().map(|v| v.id) != Some(bot.record.id) {
                    if r.watching == Some(i) {
                        r.back();
                    }
                    r.ghosts[i] = None;
                }
            }
        }
        r.ranks(&services)
    }
    pub fn tick(&mut self, map: &Map, clock: u32) {
        self.shared.extension_ticks = self.shared.extension_ticks.saturating_sub(1);
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        for plugin in &mut self.plugins {
            plugin.on_tick(&mut services, clock);
        }
    }

    pub fn command(&mut self, map: &Map, runner: &mut Runner, line: &str) -> Result<()> {
        ensure!(
            line.len() <= NOTICE_BYTES && !line.chars().any(char::is_control),
            "invalid command"
        );
        let text = line.trim().trim_start_matches(['!', '/']);
        let (word, args) = text.split_once(' ').unwrap_or((text, ""));
        let mut word = ArrayString::<NOTICE_BYTES>::from(word)
            .ok()
            .context("command too long")?;
        word.make_ascii_lowercase();
        let name = word.strip_prefix("sm_").unwrap_or(&word);
        let short = shorthand(name);
        let repeat = matches!(short, Some(("s", _)))
            && matches!(args.trim(), "" | "p" | "practice" | "repeat");
        let drill = repeat && !args.trim().is_empty();
        // Common short forms such as !s3 and sm_b2.
        let (name, args) = if args.is_empty() || repeat {
            short.unwrap_or((name, args))
        } else {
            (name, args)
        };
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        if repeat
            && services.setup().features.practice
            && services.setup().features.zones
            && services.setup().mode == Mode::Surf
            && services.course(runner.track)?.stages > 0
        {
            return practice::repeat(&mut services, runner, args, drill);
        }
        ensure!(
            !drill,
            "Stage repeat requires a staged surf course and practice"
        );
        if matches!(name, "delwr" | "invalidate") {
            ensure!(runner.administrator, "administrator permission required");
            let (id, reason) = if name == "delwr" {
                let wr = services
                    .db()
                    .best(runner.board, None)?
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
            runner.ranks(&services)?;
            runner.notice(format_args!("Invalidation requested for run {}", id.0));
            return Ok(());
        }
        if name == "help" || name == "commands" {
            let f = services.setup().features;
            let mode = match services.setup().mode {
                Mode::Surf if f.zones => "!s !wrs !wrb",
                Mode::Surf if f.practice => "!s",
                Mode::Surf | Mode::Bhop => "",
            };
            runner.notice(format_args!(
                "!r !m !b !bonuses !style {mode}{} !maps !mapinfo !hide{}{}{}{}",
                if f.ssj { " !ssj" } else { "" },
                if f.zones {
                    " !wr !pr !top !rank !mapsleft !zone"
                } else {
                    ""
                },
                if f.practice {
                    " !noclip !save !tele !prev !next"
                } else {
                    ""
                },
                if f.replays {
                    " !spec !bot !ghost !seek !rival"
                } else {
                    ""
                },
                if f.mapvote {
                    " !rtv !nominate !extend"
                } else {
                    ""
                }
            ));
            return Ok(());
        }
        let Some(plugin) = self
            .plugins
            .iter_mut()
            .find(|p| p.commands().contains(&name))
        else {
            bail!("unknown command, try !help");
        };
        plugin.on_command(
            &mut services,
            runner,
            Command {
                name,
                args: args.trim(),
            },
        )
    }

    /// The caller decides when a fixed tick occurs. A command has no
    /// control over tick duration or the number of steps performed.
    pub fn step(&mut self, map: &Map, runner: &mut Runner, input: UserCmd) -> Result<Step> {
        self.events.pending.clear();
        self.events.worlds.clear();
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        if runner.layout != services.shared.epoch
            && services.shared.overtime
            && runner.phase() == Phase::Running
        {
            runner.pinned = true;
        }
        // A protected attempt owns its exact movement, timer and proof
        // layout. Keep the finish panel until a reset, even after promotion.
        if runner.layout != services.shared.epoch
            && !(runner.pinned && matches!(runner.phase(), Phase::Running | Phase::Finished))
        {
            let track = if services.courses().track(runner.track).is_some() {
                runner.track
            } else {
                0
            };
            runner.restart(&services, track)?;
            runner.ranks(&services)?;
            runner.notice(format_args!("Course updated. Run reset."));
        }
        let input = if practice::retry(&services, runner)? {
            runner.player.look()
        } else {
            input
        };
        runner.clock = runner.clock.wrapping_add(1);
        self.events.clock = runner.clock;
        let before = runner.player;
        let mut input = if input.valid() { input } else { before.look() };
        // Apply chat/console changes at the same boundary as slot keys,
        // before capture. An explicit key in this command takes precedence.
        if let Some(tool) = runner.selection.take()
            && input.buttons & carve_sim::buttons::EQUIP == 0
        {
            input.buttons |= tool.bits();
        }
        let result = if runner.watching() {
            Step::default()
        } else {
            if runner.phase() != Phase::Running
                && (runner.phase() != Phase::Ready || before.grounded())
            {
                runner.inputs.idle();
            }
            runner.inputs.push(&before, &runner.io, input)?;
            map.step_course(
                &services.physics(),
                Some(
                    &runner
                        .active
                        .track(runner.track)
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
            runner.restart(&services, runner.track)?;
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
        if !runner.watching() {
            let t = detect::sample(
                runner.clock as u32,
                services.physics(),
                &runner.player,
                &movement,
                &mut runner.previous,
            );
            if runner.competition.ranked() {
                runner.monitor.observe(t);
            }
            runner.present_sample(t);
        }
        for plugin in &mut self.plugins {
            let m = result.movement;
            if m.jumped {
                plugin.on_audio(runner, AudioCue::Jump);
            }
            if m.landed {
                plugin.on_audio(runner, AudioCue::Land);
            }
            if m.ramp_touch {
                plugin.on_audio(runner, AudioCue::RampTouch);
            }
            plugin.on_move(&mut services, runner, &movement, events)?;
        }
        let mut selected = None;
        for event in events.pending.drain(..) {
            for plugin in &mut self.plugins {
                plugin.on_event(&mut services, runner, event)?;
            }
            // The comparison has now been computed against the old PB.
            if let Some(cue) = event.cue(runner) {
                if cue.timer().is_some() {
                    cue.prefer(&mut selected);
                } else {
                    for plugin in &mut self.plugins {
                        plugin.on_audio(runner, cue);
                    }
                }
            }
        }
        // A durable main finish owns this edge, even if a split and the
        // finish plane were both crossed during one simulation command.
        if let Some(cue) = selected
            && (runner.phase() != Phase::Finished || cue.priority() >= AudioCue::Finish.priority())
        {
            runner.emit_tone(runner.clock, cue, &mut self.plugins);
        }
        for record in &events.worlds {
            record.apply(runner);
        }
        if runner.card.stage != runner.card_stage() {
            runner.stage_ranks(&services)?;
        }
        Ok(result)
    }
}
