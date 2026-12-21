//! One runner's deterministic trial state. A sequential executor reuses
//! one event buffer across runners. Finish facts outlive the next gate.
use super::{Course, Frame, Map, MapState, Mode, Movement, Phase, Physics, Player, UserCmd, ghost};
use anyhow::{Context, Result, bail, ensure};
use arrayvec::ArrayVec;
use carve_db::MAX_ZONES;
use carve_db::{Board, PlayerId, Run, Split, ZoneKind};
use carve_sim::{Bounds, MoveMode, Style, Vec3, game::Pose};
use carve_sim::{
    SimRevision, buttons,
    game::{Comparison, Gate, StartPolicy},
};
use ghost::Recorder;

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub jumps: u32,
    pub strafes: u32,
    synced: u32,
    turns: u32,
    previous: Option<[f32; 2]>,
}

/// Shared by the per-run counters and per-flight presentation adapter.
/// Keep the last filtered input across takeoff and ground contact.
pub(super) fn strafe_edge(style: Style, [forward, side]: [f32; 2], cmd: UserCmd) -> bool {
    let pressed = |v: f32, old: f32| v > 0. && old <= 0. || v < 0. && old >= 0.;
    match style {
        Style::Sideways => pressed(cmd.forward, forward),
        Style::WOnly => cmd.forward > 0. && forward <= 0.,
        Style::HalfSideways => pressed(cmd.side, side),
        _ => cmd.forward == 0. && pressed(cmd.side, side),
    }
}

impl Stats {
    pub fn sync(self) -> u16 {
        if self.turns == 0 {
            0
        } else {
            (u64::from(self.synced) * 10_000 / u64::from(self.turns)) as u16
        }
    }
    fn count(&mut self, mode: Mode, p: &Player, m: &Movement) {
        self.jumps = self
            .jumps
            .saturating_add(u32::from(m.result.movement.jumped));
        if m.result.teleported {
            self.previous = None;
            return;
        }
        let cmd = m.before.style_input(m.input);
        let last = self.previous.replace([cmd.forward, cmd.side]);
        if p.grounded() || p.mode != MoveMode::Walk || p.water_level != 0 {
            return;
        }
        let [forward, side] = last.unwrap_or_default();
        let strafe = strafe_edge(p.style, [forward, side], cmd);
        self.strafes = self.strafes.saturating_add(u32::from(strafe));

        let turn = (cmd.yaw - m.before.yaw + 180.).rem_euclid(360.) - 180.;
        let v = p.velocity.truncate();
        if turn == 0. || v.length_squared() == 0. {
            return;
        }
        // Shavit samples the preceding input against this turn and the
        // resulting horizontal velocity. Compare the absolute projection
        // to the 22.5 and 67.5 degree boundaries, folding backwards motion.
        let synced = if mode == Mode::Bhop {
            if last.is_none() {
                return;
            }
            let (sin, cos) = carve_bsp::sin_cos_degrees(cmd.yaw);
            let along = (v.x * cos + v.y * sin).abs();
            let speed = v.length();
            if along > speed * libm::cosf(std::f32::consts::FRAC_PI_8) {
                (turn > 0. && side <= -100.) || (turn < 0. && side >= 100.)
            } else if along < speed * libm::sinf(std::f32::consts::FRAC_PI_8) {
                forward.abs() >= 100.
            } else {
                forward >= 100. || side >= 100.
            }
        } else {
            turn * cmd.side < 0.
        };
        self.turns = self.turns.saturating_add(1);
        self.synced = self.synced.saturating_add(u32::from(synced));
    }
}

#[derive(Clone, Copy, Default)]
struct Stamp {
    tick: u64,
    ns: u64,
}

impl Stamp {
    fn at(clock: u64, fraction: f32, dt: u64) -> Self {
        Self {
            tick: clock,
            ns: clock
                .wrapping_mul(dt)
                .wrapping_add((f64::from(fraction) * dt as f64).round() as u64),
        }
    }
    fn since(self, earlier: Self) -> (u32, u64) {
        (
            self.tick
                .wrapping_sub(earlier.tick)
                .min(u64::from(u32::MAX)) as u32,
            self.ns.wrapping_sub(earlier.ns),
        )
    }
}

fn speed(player: &Player) -> u32 {
    (player.speed() * 100.).round() as u32
}

struct Capture {
    data: Option<Recorder>,
    start: Stamp,
}

impl Capture {
    fn new(cfg: Physics, record: bool) -> Self {
        Self {
            data: record.then(|| Recorder::new(cfg.rate)),
            start: Stamp::default(),
        }
    }
    fn begin(&mut self, t: &TrialFrame<'_>, now: Stamp, f: Frame) -> Result<()> {
        self.start = now;
        if let Some(data) = &mut self.data {
            data.reset(t.cfg.rate);
            ensure!(t.capture(data, f), "invalid ghost start");
        }
        Ok(())
    }

    fn append(&mut self, t: &TrialFrame<'_>, now: Stamp, f: Frame) -> Result<()> {
        if now.tick != self.start.tick
            && let Some(data) = &mut self.data
        {
            ensure!(t.capture(data, f), "ghost recording capacity exceeded");
        }
        Ok(())
    }

    fn finish(
        &mut self,
        run: &TrialFrame<'_>,
        stage: u16,
        now: Stamp,
        stats: Stats,
        end: Frame,
    ) -> Result<Run> {
        let (ticks, elapsed_ns) = now.since(self.start);
        if let Some(data) = &mut self.data {
            ensure!(
                run.capture(data, end) && data.frames() == ticks.max(1) + 1,
                "inconsistent ghost span"
            );
        }
        Ok(Run {
            board: Board {
                stage,
                rules: run.course.board_rules(run.mode, stage, run.board.style),
                ..run.board
            },
            player: run.player_id,
            rate: run.cfg.rate,
            ticks: ticks.max(1),
            elapsed_ns,
            jumps: stats.jumps,
            strafes: stats.strafes,
            sync: stats.sync(),
            finish_speed: Some(speed(run.player)),
        })
    }
}

pub struct TrialState {
    pub(super) main: Attempt,
    /// Separate from the competitive attempt, recorder and input proof.
    pub practice_clocked: bool,
    pub practice_elapsed_ns: u64,
    pub in_start: bool,
    pub in_end: bool,
    pub practice_crossings: u64,
    pub stage: u16,
    pub stages: u16,
    pub checkpoints: u16,
    pub comparison: Option<carve_sim::game::Comparison>,
    section: Option<Box<Attempt>>,
}

#[derive(Clone, Copy)]
pub struct TrialFrame<'a> {
    pub mode: Mode,
    pub cfg: Physics,
    pub course: &'a Course,
    pub board: Board,
    pub player_id: PlayerId,
    pub clock: u64,
    pub player: &'a Player,
    pub map: &'a Map,
    pub io: &'a MapState,
    pub movement: &'a Movement,
    pub starts_closed: bool,
}

pub(super) const MAX_CROSSINGS: usize = 32;
// Each crossing can produce a section + main finish. Previously accumulated
// splits occur at most once per attempt, plus at most two new ones per edge.
pub(super) const MAX_TICK_FINISHES: usize = MAX_CROSSINGS * 2;
const MAX_FINISH_SPLITS: usize = MAX_ZONES * 2 + MAX_CROSSINGS * 2;

#[derive(Clone, Copy)]
pub(super) enum TrialEdge {
    Zone {
        kind: ZoneKind,
        number: u16,
        entered: bool,
    },
    Start,
    Split(Split),
    Finish(usize),
    PracticeStart,
    PracticeFinish(Option<u64>, Stats),
}

pub struct FinishFact {
    pub run: Run,
    pub replay: Option<Vec<u8>>,
    span: std::ops::Range<usize>,
}

#[derive(Default)]
pub struct TrialEvents {
    edges: ArrayVec<TrialEdge, { MAX_CROSSINGS * 3 }>,
    finishes: ArrayVec<FinishFact, MAX_TICK_FINISHES>,
    splits: ArrayVec<Split, MAX_FINISH_SPLITS>,
}

impl TrialEvents {
    fn clear(&mut self) {
        self.edges.clear();
        self.finishes.clear();
        self.splits.clear();
    }

    fn emit(&mut self, edge: TrialEdge) -> Result<()> {
        self.edges
            .try_push(edge)
            .map_err(|_| anyhow::anyhow!("too many trial events"))
    }

    fn finish(&mut self, run: Run, splits: &[Split], replay: Option<Vec<u8>>) -> Result<()> {
        let start = self.splits.len();
        self.splits
            .try_extend_from_slice(splits)
            .map_err(|_| anyhow::anyhow!("too many finish splits"))?;
        self.emit(TrialEdge::Finish(self.finishes.len()))?;
        self.finishes
            .try_push(FinishFact {
                run,
                replay,
                span: start..self.splits.len(),
            })
            .map_err(|_| anyhow::anyhow!("too many simultaneous finishes"))
    }

    pub fn finishes(&self) -> impl Iterator<Item = (&FinishFact, &[Split])> {
        self.finishes
            .iter()
            .map(|f| (f, &self.splits[f.span.clone()]))
    }

    pub(super) fn edges(&self) -> &[TrialEdge] {
        &self.edges
    }

    pub(super) fn take(&mut self, index: usize) -> (Run, &[Split], Option<Vec<u8>>) {
        let f = &mut self.finishes[index];
        (f.run, &self.splits[f.span.clone()], f.replay.take())
    }
}

#[derive(Clone, Copy)]
struct Crossing {
    index: usize,
    fraction: f32,
    entering: bool,
    arrival: bool,
}

/// Swept AABB against a stationary zone. Distinguish an interval of
/// positive length from a tangential graze when both endpoints are outside.
fn interval(from: Vec3, to: Vec3, hull: Bounds, b: Bounds) -> Option<(f32, f32)> {
    let low = b.min - hull.max;
    let high = b.max - hull.min;
    let mut enter = 0_f32;
    let mut exit = 1_f32;
    for i in 0..3 {
        let v = to[i] - from[i];
        if v == 0. {
            if from[i] < low[i] || from[i] > high[i] {
                return None;
            }
        } else {
            let a = (low[i] - from[i]) / v;
            let b = (high[i] - from[i]) / v;
            enter = enter.max(a.min(b));
            exit = exit.min(a.max(b));
            if enter > exit {
                return None;
            }
        }
    }
    Some((enter, exit))
}

impl TrialFrame<'_> {
    fn illegal_turn(&self) -> bool {
        self.mode == Mode::Bhop
            && self.cfg.revision == SimRevision::V2
            && self
                .movement
                .input
                .held(buttons::TURN_LEFT | buttons::TURN_RIGHT)
    }

    fn dt(&self) -> u64 {
        self.cfg.rate.interval().as_nanos() as u64
    }

    fn stamp(&self, edge: Crossing) -> Stamp {
        Stamp::at(self.clock, edge.fraction, self.dt())
    }

    fn crossings(&self) -> Result<ArrayVec<Crossing, MAX_CROSSINGS>> {
        let mut edges = ArrayVec::new();
        let m = self.movement;
        let before = m.before.position;
        let to = self.player.position;
        let end = m.result.before_teleport.unwrap_or(to);
        let hull = self.cfg.body.hull(self.player.ducked);
        let old = self.cfg.body.hull(m.before.ducked);
        let sweep = hull.translated(before).union(hull.translated(end));
        let touched = sweep.union(old.translated(before));
        let arrival = hull.translated(to);
        for (index, z) in self.course.zones.iter().enumerate() {
            if !z.bounds.overlaps(touched) && !(m.result.teleported && z.bounds.overlaps(arrival)) {
                continue;
            }
            let mut add = |fraction, entering, arrival| -> Result<()> {
                edges
                    .try_push(Crossing {
                        index,
                        fraction,
                        entering,
                        arrival,
                    })
                    .map_err(|_| anyhow::anyhow!("too many zone crossings"))
            };
            if let Some(model) = self.course.model(index) {
                let spans = model.intervals(before, end, hull)?;
                let now = spans.first().is_some_and(|&(a, _)| a == 0.);
                if old != hull && model.overlaps(before, old) != now {
                    add(0., now, false)?;
                }
                let last = spans.last().is_some_and(|&(_, b)| b == 1.);
                for (a, b) in spans {
                    if a == b && a > 0. && a < 1. {
                        continue;
                    }
                    if a > 0. {
                        add(a, true, false)?;
                    }
                    if b < 1. {
                        add(b, false, false)?;
                    }
                }
                if m.result.teleported && model.overlaps(to, hull) != last {
                    add(1., !last, true)?;
                }
                continue;
            }
            let at = |p| z.bounds.overlaps(hull.translated(p));
            let was = z.bounds.overlaps(old.translated(before));
            let now = at(before);
            if was != now {
                add(0., now, false)?;
            }
            let last = at(end);
            if (!now || !last)
                && let Some((a, b)) = interval(before, end, hull, z.bounds)
                && (a < b || now || last)
            {
                if !now {
                    add(a, true, false)?;
                }
                if !last {
                    add(b, false, false)?;
                }
            }
            if m.result.teleported && at(to) != last {
                add(1., !last, true)?;
            }
        }
        // An exit limit at the finish plane must invalidate the attempt
        // before any result is submitted at that same sub-tick.
        let priority =
            |e: &Crossing| e.entering || self.course.zones[e.index].kind != ZoneKind::AntiPrespeed;
        edges.sort_unstable_by(|a, b| {
            a.fraction
                .total_cmp(&b.fraction)
                .then(a.arrival.cmp(&b.arrival))
                .then_with(|| priority(a).cmp(&priority(b)))
                .then(a.index.cmp(&b.index))
                .then(b.entering.cmp(&a.entering))
        });
        Ok(edges)
    }

    fn capture(&self, recorder: &mut Recorder, frame: Frame) -> bool {
        recorder.capture(frame, self.player.eye_height, self.map, self.io)
    }

    fn pose(&self, edge: Crossing) -> Frame {
        let m = self.movement;
        let mut frame = Frame::from_player(self.player, edge.arrival);
        if !edge.arrival {
            let end = m.result.before_teleport.unwrap_or(self.player.position);
            frame.position = m.before.position.lerp(end, edge.fraction);
            if m.result.reset_view {
                frame.pitch = m.input.pitch;
                frame.yaw = m.input.yaw;
            }
        }
        frame
    }
}

/// A full course and an isolated stage share exactly the same crossing rules.
/// For a stage, the preceding and following stage volumes take the places
/// of the outer start and finish. Only checkpoints between them are required.
#[derive(Clone, Copy)]
struct Route<'a> {
    start: Option<usize>,
    gates: &'a [usize],
    finish: Option<usize>,
}

impl Course {
    fn route(&self, stage: u16) -> Result<Route<'_>> {
        if stage == 0 {
            return Ok(Route {
                start: None,
                gates: &self.gates,
                finish: None,
            });
        }
        ensure!(
            self.stages != 0 && stage <= self.stages + 1,
            "No such stage"
        );
        let mut first = 0;
        let mut start = None;
        let mut current = 1;
        for (i, &id) in self.gates.iter().enumerate() {
            if self.zones[id].kind != ZoneKind::Stage {
                continue;
            }
            if current == stage {
                return Ok(Route {
                    start,
                    gates: &self.gates[first..i],
                    finish: Some(id),
                });
            }
            start = Some(id);
            first = i + 1;
            current += 1;
        }
        Ok(Route {
            start,
            gates: &self.gates[first..],
            finish: None,
        })
    }

    pub(super) fn start_limit(&self, stage: u16, branch: u16) -> Option<f32> {
        let start = match self.route(stage).ok()?.start {
            Some(i) => self.zones.get(i + usize::from(branch))?,
            None => self
                .zones
                .iter()
                .find(|z| z.kind == ZoneKind::Start && z.number == branch)
                .or_else(|| self.zones.iter().find(|z| z.kind == ZoneKind::Start))?,
        };
        if start.kind == ZoneKind::Start
            && self
                .zones
                .iter()
                .position(|z| z.volume() == start.volume())
                .is_some_and(|i| self.start_policy(i) == StartPolicy::SingleLaunchNoBhop)
        {
            return None;
        }
        let limit = if start.meta.phys_clamp > 0. {
            start.meta.phys_clamp
        } else {
            start.speed_limit
        };
        (limit > 0.).then_some(limit)
    }

    /// The start point for a ranked stage, including alternate routes.
    /// Stage zero is the whole course.
    pub fn stage_spawn(&self, stage: u16, branch: u16) -> Result<Pose> {
        let route = self.route(stage)?;
        if route.start.is_none() && branch == 0 {
            return Ok(self.spawn);
        }
        let zone = if let Some(i) = route.start {
            self.zones
                .get(i + usize::from(branch))
                .filter(|z| z.key() == self.zones[i].key())
        } else {
            self.zones
                .iter()
                .find(|z| z.kind == ZoneKind::Start && z.number == branch)
        };
        if let Some(z) = zone {
            Ok(z.spawn.unwrap_or_else(|| Pose {
                position: z.bounds.center(),
                ..Pose::default()
            }))
        } else {
            bail!("No such stage route")
        }
    }

    /// Frozen V1/V2 identity. Only Surf stages after the first have a
    /// separate domain. Replays must keep this even for identical overrides.
    pub fn board_rules(&self, mode: Mode, stage: u16, style: Style) -> carve_sim::Hash {
        use sha2::{Digest, Sha256};
        let digest = carve_sim::RulesManifest {
            style,
            ..self.manifest
        }
        .digest();
        if mode == Mode::Surf && stage > 1 {
            let mut h = Sha256::new();
            h.update(b"carve/exit-timed-stage/v1");
            h.update(digest);
            h.finalize().into()
        } else {
            digest
        }
    }

    /// Candidate for successor boards only. Bind the mode even when two
    /// profiles resolve to identical physics, zones and start policies.
    pub fn successor_board_rules(&self, mode: Mode, stage: u16, style: Style) -> carve_sim::Hash {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(b"carve/board-rules/v3\0");
        h.update([mode.wire_id()]);
        h.update(stage.to_le_bytes());
        h.update(
            carve_sim::RulesManifest {
                style,
                ..self.manifest
            }
            .digest(),
        );
        h.finalize().into()
    }
}

impl Route<'_> {
    fn ending(&self, c: &Course, p: &Player, cfg: Physics) -> bool {
        let hull = cfg.body.hull(p.ducked);
        c.zones.iter().enumerate().any(|(i, z)| {
            self.finish.map_or(z.kind == ZoneKind::Finish, |id| {
                id == i - usize::from(z.branch)
            }) && c.contains(i, p.position, hull)
        })
    }

    fn starting(&self, c: &Course, p: &Player, cfg: Physics) -> bool {
        let hull = cfg.body.hull(p.ducked);
        if let Some(i) = self.start {
            c.zones[i..]
                .iter()
                .take_while(|z| z.key() == c.zones[i].key())
                .enumerate()
                .any(|(offset, _)| c.contains(i + offset, p.position, hull))
        } else {
            c.starting(p.position, hull)
        }
    }
}

enum Change {
    None,
    Start,
    Split(Split),
    Finish,
}

struct Launch {
    tick: u64,
    before: f32,
    gain: f32,
}

pub(super) struct Attempt {
    pub invalid_prespeed: bool,
    pub phase: Phase,
    pub stats: Stats,
    pub elapsed: u64,
    pub splits: Vec<Split>,
    launch: Option<Launch>,
    capture: Capture,
}

impl Attempt {
    fn new(cfg: Physics, record: bool) -> Self {
        Self {
            invalid_prespeed: false,
            phase: Phase::Idle,
            stats: Stats::default(),
            elapsed: 0,
            splits: Vec::new(),
            launch: None,
            capture: Capture::new(cfg, record),
        }
    }

    fn set(&mut self, phase: Phase) {
        self.invalid_prespeed &= phase == Phase::Invalid;
        self.phase = phase;
        if let Some(data) = &mut self.capture.data {
            data.discard();
        }
        self.launch = None;
        self.stats = Stats::default();
        self.elapsed = 0;
        self.splits.clear();
    }

    /// Keep a live movement display even without a timer. In a bhop
    /// start, keep only the current airborne launch. Waiting or jumping
    /// in place must not inflate the next run's counters.
    fn untimed(&mut self, mode: Mode, player: &Player, m: &Movement) {
        if player.mode == MoveMode::Noclip {
            return;
        }
        match self.phase {
            Phase::Ready if mode == Mode::Bhop => {
                if player.grounded() || m.result.teleported {
                    self.stats = Stats::default();
                } else if self.stats.jumps != 0 || m.result.movement.jumped {
                    self.stats.count(mode, player, m);
                }
            }
            Phase::Practice | Phase::Idle | Phase::Invalid => self.stats.count(mode, player, m),
            _ => {}
        }
    }

    fn count(&mut self, t: &TrialFrame<'_>) {
        if self.phase == Phase::Running {
            self.stats.count(t.mode, t.player, t.movement);
        } else if self.phase == Phase::Ready && t.course.inferred_limit {
            let gain = t.movement.result.impulse_gain;
            if t.movement.result.teleported {
                self.launch = None;
            } else if gain > 0. {
                self.launch = Some(Launch {
                    tick: t.clock,
                    before: t.movement.before.speed(),
                    gain,
                });
            }
        }
    }

    fn launch_speed(&self, t: &TrialFrame<'_>, kind: ZoneKind) -> f32 {
        let speed = t.player.speed();
        // A map can boost a grounded player just before the trailing edge
        // of the hull clears the start. At 100/128 Hz on surf_zoomathon
        // these are consecutive commands. Check both the approach and the
        // residual speed, and never apply this to explicit limits.
        if kind == ZoneKind::Start
            && let Some(boost) = &self.launch
            && t.clock.wrapping_sub(boost.tick) <= 1
        {
            boost.before.max(speed - boost.gain)
        } else {
            speed
        }
    }

    fn begin(&mut self, t: &TrialFrame<'_>, edge: Crossing) -> Result<()> {
        let launch = (self.phase == Phase::Ready && t.mode == Mode::Bhop && self.stats.jumps != 0)
            .then_some(self.stats);
        self.set(Phase::Running);
        self.capture.begin(t, t.stamp(edge), t.pose(edge))?;
        if let Some(stats) = launch {
            self.stats = stats;
        } else {
            self.stats.count(t.mode, t.player, t.movement);
        }
        Ok(())
    }

    fn crossing(&mut self, t: &TrialFrame<'_>, route: Route<'_>, edge: Crossing) -> Result<Change> {
        let z = t.course.zones[edge.index];
        // Physical volumes sharing a gate are adjacent after compilation.
        // Match the canonical index while keeping the actual crossing time
        // and any speed limit on the particular exit taken.
        let gate = edge.index - usize::from(z.branch);
        if route.start.map_or(z.kind == ZoneKind::Start, |i| i == gate) {
            let single = t.course.start_policy(edge.index) == StartPolicy::SingleLaunchNoBhop;
            if edge.entering {
                if !single {
                    self.set(Phase::Ready);
                } else if self.phase == Phase::Running || edge.arrival {
                    // A swept crossing can have both edges in this command.
                    // Ground contact is sampled only at real hull positions.
                    self.set(Phase::Invalid);
                }
            } else if self.phase == Phase::Ready && !route.starting(t.course, t.player, t.cfg) {
                if t.illegal_turn() {
                    self.set(Phase::Invalid);
                } else if !single
                    && z.speed_limit > 0.
                    && self.launch_speed(t, z.kind) > z.speed_limit
                {
                    self.set(Phase::Invalid);
                    self.invalid_prespeed = true;
                } else {
                    self.begin(t, edge)?;
                    return Ok(Change::Start);
                }
            }
            return Ok(Change::None);
        }
        if self.phase != Phase::Running || !edge.entering {
            return Ok(Change::None);
        }
        if route
            .finish
            .map_or(z.kind == ZoneKind::Finish, |i| i == gate)
        {
            if self.splits.len() != route.gates.len() {
                self.set(Phase::Invalid);
                return Ok(Change::None);
            }
            return Ok(Change::Finish);
        }
        if route.gates.get(self.splits.len()) != Some(&gate) {
            if !route.gates[..self.splits.len()].contains(&gate) {
                self.set(Phase::Invalid);
            }
            return Ok(Change::None);
        }
        let (tick, elapsed_ns) = t.stamp(edge).since(self.capture.start);
        let split = Split {
            kind: z.kind,
            number: z.number,
            tick,
            elapsed_ns,
            speed: Some(speed(t.player)),
        };
        ensure!(
            self.splits.len() < self.splits.capacity().min(MAX_ZONES),
            "too many splits"
        );
        self.splits.push(split);
        Ok(Change::Split(split))
    }

    fn finish(
        &mut self,
        t: &TrialFrame<'_>,
        stage: u16,
        edge: Crossing,
        events: &mut TrialEvents,
    ) -> Result<()> {
        let run = self
            .capture
            .finish(t, stage, t.stamp(edge), self.stats, t.pose(edge))?;
        self.elapsed = run.elapsed_ns;
        if self.elapsed == 0 {
            self.set(Phase::Invalid);
            return Ok(());
        }
        self.phase = Phase::Finished;
        // A subsequent stage boundary can immediately rearm this very
        // recorder and clear its splits, even within the same command.
        let replay = self
            .capture
            .data
            .as_mut()
            .map(|rec| rec.take().context("incomplete replay"))
            .transpose()?;
        events.finish(run, &self.splits, replay)
    }

    fn append(&mut self, t: &TrialFrame<'_>) -> Result<()> {
        if self.phase == Phase::Running {
            let now = Stamp::at(t.clock, 1., t.dt());
            self.elapsed = now.since(self.capture.start).1;
            let f = Frame::from_player(t.player, t.movement.result.teleported);
            self.capture.append(t, now, f)?;
        }
        Ok(())
    }
}

impl TrialState {
    pub fn recording_bytes(&self) -> usize {
        let bytes = |a: &Attempt| a.capture.data.as_ref().map_or(0, Recorder::len);
        bytes(&self.main) + self.section.as_deref().map_or(0, bytes)
    }
    pub fn new(cfg: Physics, record: bool) -> Self {
        Self {
            main: Attempt::new(cfg, record),
            practice_clocked: false,
            practice_elapsed_ns: 0,
            practice_crossings: 0,
            in_start: false,
            in_end: false,
            section: None,
            stage: 1,
            stages: 1,
            checkpoints: 0,
            comparison: None,
        }
    }

    fn set(&mut self, phase: Phase) {
        self.main.set(phase);
        self.practice_clocked = false;
        self.practice_elapsed_ns = 0;
        if let Some(section) = &mut self.section {
            section.set(Phase::Idle);
        }
        self.comparison = None;
    }

    pub(super) fn park(&mut self, player: &Player) {
        let phase = match self.main.phase {
            Phase::Running | Phase::Finished => Phase::Invalid,
            Phase::Ready if !player.grounded() => Phase::Invalid,
            phase => phase,
        };
        self.set(phase);
    }

    pub fn practice(&mut self) {
        self.set(Phase::Practice);
    }

    pub(super) fn restore_practice(&mut self, elapsed: Option<u64>) {
        self.practice_clocked = elapsed.is_some();
        self.practice_elapsed_ns = elapsed.unwrap_or(0);
    }

    pub(super) fn relocate(
        &mut self,
        c: &Course,
        cfg: Physics,
        p: &Player,
        stage: u16,
    ) -> Result<()> {
        let route = c.route(stage)?;
        self.in_start = route.starting(c, p, cfg);
        self.in_end = route.ending(c, p, cfg);
        Ok(())
    }

    /// The same swept fractions as a timed run, without opening a
    /// capture. A teleport arrival can arm a start but never awards a finish.
    fn step_practice(
        &mut self,
        t: &TrialFrame<'_>,
        route: Route<'_>,
        was_inside: bool,
        events: &mut TrialEvents,
    ) -> Result<()> {
        // Flying through End is still a crossing. It can never compare
        // a time, arm the clock at Start or manufacture a split.
        let flying = t.player.mode == MoveMode::Noclip;
        if flying || t.movement.result.overflow {
            self.restore_practice(None);
            self.comparison = None;
            if t.movement.result.overflow {
                return Ok(());
            }
        }
        // The end-of-tick pose may already be back in Start (e.g. a
        // teleport after Finish). Count overlapping branches in edge order.
        let start = |i: usize| {
            let z = t.course.zones[i];
            route.start.map_or(z.kind == ZoneKind::Start, |gate| {
                gate == i - usize::from(z.branch)
            })
        };
        let mut inside = if was_inside {
            let p = &t.movement.before;
            let hull = t.cfg.body.hull(p.ducked);
            (0..t.course.zones.len())
                .filter(|&i| start(i) && t.course.contains(i, p.position, hull))
                .count()
        } else {
            0
        };
        let mut counted = 0;
        for edge in t.crossings()? {
            let at = (f64::from(edge.fraction) * t.dt() as f64).round() as u64;
            if self.practice_clocked && inside == 0 {
                self.practice_elapsed_ns = self
                    .practice_elapsed_ns
                    .saturating_add(at.saturating_sub(counted));
            }
            counted = at;
            let z = t.course.zones[edge.index];
            let gate = edge.index - usize::from(z.branch);
            if start(edge.index) {
                if edge.entering {
                    inside += 1;
                    if inside > 1 {
                        continue;
                    }
                    self.restore_practice((!flying).then_some(0));
                    self.stage = t.board.stage.max(1);
                    self.main.stats = Stats::default();
                    self.comparison = None;
                } else if inside > 0 {
                    inside -= 1;
                    if inside == 0 {
                        events.emit(TrialEdge::PracticeStart)?;
                    }
                }
            } else if edge.entering && !edge.arrival {
                if route
                    .finish
                    .map_or(z.kind == ZoneKind::Finish, |i| i == gate)
                {
                    self.practice_crossings = self.practice_crossings.wrapping_add(1);
                    self.comparison = self.practice_clocked.then_some(Comparison {
                        gate: Gate::Finish,
                        speed: speed(t.player),
                        personal: None,
                        world: None,
                    });
                    events.emit(TrialEdge::PracticeFinish(
                        self.practice_clocked.then_some(self.practice_elapsed_ns),
                        self.main.stats,
                    ))?;
                } else if z.kind == ZoneKind::Stage && t.board.stage == 0 {
                    self.stage = (2 + t
                        .course
                        .gates
                        .iter()
                        .take_while(|&&id| id != gate)
                        .filter(|&&id| t.course.zones[id].kind == ZoneKind::Stage)
                        .count() as u16)
                        .min(self.stages);
                }
            }
        }
        if self.practice_clocked && inside == 0 {
            self.practice_elapsed_ns = self
                .practice_elapsed_ns
                .saturating_add(t.dt().saturating_sub(counted));
        }
        Ok(())
    }

    pub fn reset(&mut self, course: &Course, cfg: Physics, p: &Player, stage: u16) -> Result<()> {
        let route = course.route(stage)?;
        let inside = route.starting(course, p, cfg);
        ensure!(
            inside || stage == 0,
            "Stage spawn is outside the start zone"
        );
        ensure!(course.gates.len() <= MAX_ZONES, "too many gates");
        self.in_start = inside;
        self.in_end = route.ending(course, p, cfg);
        // The only airborne exception is a stationary reset at the
        // certified spawn of a floating Start. Never grant it on entry.
        let ready = inside
            && (route.start.is_some()
                || p.grounded()
                || course.zones.iter().enumerate().any(|(i, z)| {
                    z.kind == ZoneKind::Start
                        && course.contains(i, p.position, cfg.body.hull(p.ducked))
                        && (course.start_policy(i) == StartPolicy::Ceiling
                            || (course.floorless(i)
                                && p.position == z.spawn.unwrap_or(course.spawn).position
                                && p.velocity == Vec3::ZERO))
                }));
        self.set(if ready { Phase::Ready } else { Phase::Idle });
        self.stage = stage.max(1);
        self.stages = course.stages + 1;
        // Bound each buffer by the course, not 512 entries per runner on a
        // linear map with no checkpoints. Reset clears without shrinking.
        self.checkpoints = if course.stages == 0 {
            course.gates.len() as u16
        } else {
            0
        };
        self.main.splits.reserve_exact(course.gates.len());
        if course.stages > 0 && stage == 0 {
            let section = self.section.get_or_insert_with(|| {
                Box::new(Attempt::new(cfg, self.main.capture.data.is_some()))
            });
            section.splits.reserve_exact(course.gates.len());
        }
        Ok(())
    }

    pub fn phase(&self) -> Phase {
        self.main.phase
    }

    pub(super) fn invalidate(&mut self) {
        self.set(Phase::Invalid);
    }

    pub(super) fn observe_untimed(&mut self, mode: Mode, player: &Player, movement: &Movement) {
        self.main.untimed(mode, player, movement);
    }

    pub fn step(&mut self, t: TrialFrame<'_>, events: &mut TrialEvents) -> Result<()> {
        events.clear();
        self.observe_untimed(t.mode, t.player, t.movement);
        let route = t.course.route(t.board.stage)?;
        let was_in_start = self.in_start;
        self.in_start = route.starting(t.course, t.player, t.cfg);
        self.in_end = route.ending(t.course, t.player, t.cfg);
        if self.main.phase == Phase::Practice {
            return self.step_practice(&t, route, was_in_start, events);
        }
        if t.player.mode == MoveMode::Noclip {
            return Ok(());
        }
        if t.movement.result.overflow || (self.main.phase == Phase::Running && t.illegal_turn()) {
            self.set(Phase::Invalid);
            return Ok(());
        }
        if t.course.zones.is_empty() {
            return Ok(());
        }
        let full_staged = t.board.stage == 0 && self.stages > 1;
        let inside_single = |p: &Player| {
            route.start.is_none() && t.course.single_start(p.position, t.cfg.body.hull(p.ducked))
        };
        if self.main.phase == Phase::Ready
            && ((t.player.mode == MoveMode::Ladder || t.movement.result.teleported)
                && inside_single(t.player)
                || (t.movement.before.mode != MoveMode::Walk && inside_single(&t.movement.before)))
        {
            self.set(Phase::Invalid);
        }
        self.main.count(&t);
        if full_staged && let Some(section) = self.section.as_mut() {
            section.count(&t);
        }
        for edge in t.crossings()? {
            let z = t.course.zones[edge.index];
            events.emit(TrialEdge::Zone {
                kind: z.kind,
                number: z.number,
                entered: edge.entering,
            })?;
            if z.kind.movement() {
                if z.kind == ZoneKind::AntiPrespeed
                    && !edge.entering
                    && z.speed_limit > 0.
                    && t.player.speed() > z.speed_limit
                    && matches!(self.main.phase, Phase::Running | Phase::Ready)
                {
                    self.main.invalid_prespeed = true;
                    self.set(Phase::Invalid);
                }
                continue;
            }
            // Some maps teleport directly from the finish to the start.
            // Keep the terminal edge until an actual new approach or reset.
            if edge.arrival && self.main.phase == Phase::Finished {
                continue;
            }
            let change = self.main.crossing(&t, route, edge)?;
            if self.main.phase != Phase::Running {
                if matches!(self.main.phase, Phase::Ready | Phase::Invalid) {
                    self.set(self.main.phase);
                    self.stage = t.board.stage.max(1);
                }
                continue;
            }
            if matches!(change, Change::Start) {
                if t.starts_closed {
                    self.set(Phase::Practice);
                    return Ok(());
                }
                self.stage = t.board.stage.max(1);
                self.comparison = None;
                events.emit(TrialEdge::Start)?;
                if full_staged && let Some(section) = self.section.as_mut() {
                    section.begin(&t, edge)?;
                    section.stats = self.main.stats;
                }
                continue;
            }
            if let Change::Split(split) = change {
                events.emit(TrialEdge::Split(split))?;
            }
            if full_staged && let Some(section) = self.section.as_mut() {
                let route = t.course.route(self.stage)?;
                // Bhop stage splits are uninterrupted segments. In surf,
                // re-entering this stage's start arms a fresh stage attempt,
                // leaving the full run and its cumulative splits untouched.
                let departure = route.start == Some(edge.index - usize::from(z.branch));
                if (!departure || t.mode == Mode::Surf)
                    && matches!(section.crossing(&t, route, edge)?, Change::Finish)
                {
                    section.finish(&t, self.stage, edge, events)?;
                }
                if matches!(change, Change::Split(split) if split.kind == ZoneKind::Stage) {
                    self.stage += 1;
                    if t.mode == Mode::Surf {
                        section.set(Phase::Ready);
                    } else {
                        section.begin(&t, edge)?;
                        // The boundary tick belongs to the previous stage.
                        section.stats = Stats::default();
                    }
                }
            }
            if matches!(change, Change::Finish) {
                self.main.finish(&t, t.board.stage, edge, events)?;
            }
        }
        if t.player.mode == MoveMode::Walk
            && t.player.grounded()
            && inside_single(t.player)
            && !(self.main.phase == Phase::Finished
                && (t.movement.result.teleported || inside_single(&t.movement.before)))
            && (self.main.phase != Phase::Ready || !t.movement.before.grounded())
        {
            self.set(Phase::Ready);
            self.stage = t.board.stage.max(1);
        }
        self.main.append(&t)?;
        if full_staged && let Some(section) = self.section.as_mut() {
            section.append(&t)?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
