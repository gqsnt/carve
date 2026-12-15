use super::*;
use arrayvec::ArrayVec;
use carve_db::{MAX_ZONES, Zone};
use carve_sim::{Bounds, MoveMode, Vec3, game::Pose};
use ghost::Recorder;

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub jumps: u32,
    pub strafes: u32,
    synced: u32,
    turns: u32,
    last_side: i8,
}

impl Stats {
    pub fn sync(self) -> u16 {
        if self.turns == 0 {
            0
        } else {
            (u64::from(self.synced) * 10_000 / u64::from(self.turns)) as u16
        }
    }
    fn count(&mut self, m: &Movement) {
        self.jumps = self
            .jumps
            .saturating_add(u32::from(m.result.movement.jumped));
        if m.result.teleported || (m.before.grounded() && !m.result.movement.jumped) {
            return;
        }
        let mut cmd = m.input;
        m.before.style.restrict(&mut cmd);
        let side = if cmd.side > 0. {
            1
        } else if cmd.side < 0. {
            -1
        } else {
            0
        };
        if side != 0 && side != self.last_side {
            self.last_side = side;
            self.strafes = self.strafes.saturating_add(1);
        }
        let turn = (cmd.yaw - m.before.yaw + 180.).rem_euclid(360.) - 180.;
        if turn.abs() > 0.0001 {
            self.turns = self.turns.saturating_add(1);
            if turn * cmd.side < 0. {
                self.synced = self.synced.saturating_add(1);
            }
        }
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
    fn begin(&mut self, cfg: Physics, now: Stamp, f: Frame) -> Result<()> {
        self.start = now;
        if let Some(data) = &mut self.data {
            data.reset(cfg.rate);
            ensure!(data.push(f), "invalid ghost start");
        }
        Ok(())
    }

    fn append(&mut self, now: Stamp, f: Frame) -> Result<()> {
        if now.tick != self.start.tick
            && let Some(data) = &mut self.data
        {
            ensure!(data.push(f), "ghost recording capacity exceeded");
        }
        Ok(())
    }

    fn finish(
        &mut self,
        run: &Trial<'_>,
        stage: u16,
        now: Stamp,
        stats: Stats,
        end: Frame,
    ) -> Result<Run> {
        let (ticks, elapsed_ns) = now.since(self.start);
        if let Some(data) = &mut self.data {
            ensure!(
                data.push(end) && data.frames() == ticks.max(1) + 1,
                "inconsistent ghost span"
            );
        }
        Ok(Run {
            board: Board { stage, ..run.board },
            player: run.id,
            rate: run.cfg.rate,
            ticks: ticks.max(1),
            elapsed_ns,
            jumps: stats.jumps,
            strafes: stats.strafes,
            sync: stats.sync(),
            finish_speed: Some(speed(run.player)),
        })
    }

    fn submit(
        &mut self,
        db: &mut dyn Storage,
        events: &mut Events,
        run: Run,
        splits: &[Split],
    ) -> Result<()> {
        if run.elapsed_ns == 0 {
            return Ok(());
        }
        let frames = self
            .data
            .as_mut()
            .map(|d| d.seal().context("incomplete replay"))
            .transpose()?;
        let outcome = db.submit(run, splits, frames)?;
        events.emit(Event::Complete(run, outcome))
    }
}

pub(super) struct Timer {
    pub phase: Phase,
    pub stats: Stats,
    pub stage: u16,
    pub stages: u16,
    pub elapsed: u64,
    pub comparison: Option<carve_sim::game::Comparison>,
    pub splits: ArrayVec<Split, MAX_ZONES>,
    main: Capture,
    section: Option<Capture>,
    section_stats: Stats,
}

struct Trial<'a> {
    cfg: Physics,
    course: &'a Course,
    board: Board,
    id: PlayerId,
    clock: u64,
    player: &'a Player,
    movement: &'a Movement,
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

impl Trial<'_> {
    fn crossings(&self) -> Result<ArrayVec<Crossing, 32>> {
        let mut edges = ArrayVec::new();
        let m = self.movement;
        let before = m.before.position;
        let to = self.player.position;
        let end = m.result.before_teleport.unwrap_or(to);
        let hull = self.cfg.body.hull(self.player.ducked);
        let old = self.cfg.body.hull(m.before.ducked);
        for (index, z) in self.course.zones.iter().enumerate() {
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
        edges.sort_unstable_by(|a, b| {
            a.fraction
                .total_cmp(&b.fraction)
                .then(a.arrival.cmp(&b.arrival))
                .then(a.index.cmp(&b.index))
                .then(b.entering.cmp(&a.entering))
        });
        Ok(edges)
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

impl Timer {
    pub fn new(cfg: Physics, record: bool) -> Self {
        Self {
            phase: Phase::Idle,
            stats: Stats::default(),
            stage: 1,
            stages: 1,
            elapsed: 0,
            comparison: None,
            splits: ArrayVec::new(),
            main: Capture::new(cfg, record),
            section: None,
            section_stats: Stats::default(),
        }
    }

    fn set(&mut self, phase: Phase) {
        self.phase = phase;
        self.stats = Stats::default();
        self.section_stats = Stats::default();
        self.stage = 1;
        self.elapsed = 0;
        self.comparison = None;
        self.splits.clear();
    }

    pub fn practice(&mut self) {
        self.set(Phase::Practice);
    }

    pub fn reset(&mut self, course: &Course, cfg: Physics, p: &Player) {
        let ready = course.starting(p.position, cfg.body.hull(p.ducked));
        self.set(if ready { Phase::Ready } else { Phase::Idle });
        self.stages = course.stages + 1;
        if course.stages > 0 {
            self.section
                .get_or_insert_with(|| Capture::new(cfg, self.main.data.is_some()));
        }
    }

    fn begin(
        &mut self,
        t: &Trial<'_>,
        z: Zone,
        stamp: Stamp,
        frame: Frame,
        events: &mut Events,
    ) -> Result<()> {
        if z.speed_limit > 0. && t.player.speed() > z.speed_limit {
            self.set(Phase::Invalid);
            return Ok(());
        }
        self.set(Phase::Running);
        self.main.begin(t.cfg, stamp, frame)?;
        if let Some(section) = &mut self.section
            && self.stages > 1
        {
            section.begin(t.cfg, stamp, frame)?;
        }
        events.emit(Event::Start)
    }

    fn advance(&mut self, t: Trial<'_>, db: &mut dyn Storage, events: &mut Events) -> Result<()> {
        if self.phase == Phase::Practice || t.player.mode == MoveMode::Noclip {
            return Ok(());
        }
        if t.movement.result.overflow {
            self.set(Phase::Invalid);
            return Ok(());
        }
        if t.course.zones.is_empty() {
            return Ok(());
        }
        let dt = t.cfg.rate.interval().as_nanos() as u64;
        if self.phase == Phase::Running {
            self.stats.count(t.movement);
            self.section_stats.count(t.movement);
        }
        for edge in t.crossings()? {
            let z = t.course.zones[edge.index];
            events.emit(Event::Zone {
                kind: z.kind,
                number: z.number,
                entered: edge.entering,
            })?;
            let stamp = Stamp::at(t.clock, edge.fraction, dt);
            if z.kind == ZoneKind::Start {
                if edge.entering {
                    self.set(Phase::Ready);
                } else if self.phase == Phase::Ready
                    && !t
                        .course
                        .starting(t.player.position, t.cfg.body.hull(t.player.ducked))
                {
                    self.begin(&t, z, stamp, t.pose(edge), events)?;
                    if self.phase == Phase::Running {
                        self.stats.count(t.movement);
                        self.section_stats.count(t.movement);
                    }
                }
                continue;
            }
            if self.phase != Phase::Running || !edge.entering {
                continue;
            }
            if z.kind != ZoneKind::Finish {
                let Some(&next) = t.course.gates.get(self.splits.len()) else {
                    continue;
                };
                if next != edge.index {
                    if !t.course.gates[..self.splits.len()].contains(&edge.index) {
                        self.set(Phase::Invalid);
                    }
                    continue;
                }
                let (tick, elapsed_ns) = stamp.since(self.main.start);
                let split = Split {
                    kind: z.kind,
                    number: z.number,
                    tick,
                    elapsed_ns,
                    speed: Some(speed(t.player)),
                };
                self.splits
                    .try_push(split)
                    .map_err(|_| anyhow::anyhow!("too many splits"))?;
                events.emit(Event::Split(split))?;
                if z.kind == ZoneKind::Checkpoint {
                    continue;
                }
            } else if self.splits.len() != t.course.gates.len() {
                self.set(Phase::Invalid);
                continue;
            }
            let frame = t.pose(edge);
            if self.stages > 1
                && let Some(section) = &mut self.section
            {
                let run = section.finish(&t, self.stage, stamp, self.section_stats, frame)?;
                section.submit(db, events, run, &[])?;
                if z.kind == ZoneKind::Stage {
                    section.begin(t.cfg, stamp, frame)?;
                    self.section_stats = Stats::default();
                    self.stage += 1;
                }
            }
            if z.kind == ZoneKind::Finish {
                let run = self.main.finish(&t, 0, stamp, self.stats, frame)?;
                self.elapsed = run.elapsed_ns;
                if self.elapsed == 0 {
                    self.set(Phase::Invalid);
                    continue;
                }
                self.phase = Phase::Finished;
                self.main.submit(db, events, run, &self.splits)?;
            }
        }
        if self.phase == Phase::Running {
            let now = Stamp::at(t.clock, 1., dt);
            self.elapsed = now.since(self.main.start).1;
            let f = Frame::from_player(t.player, t.movement.result.teleported);
            self.main.append(now, f)?;
            if self.stages > 1
                && let Some(section) = &mut self.section
            {
                section.append(now, f)?;
            }
        }
        Ok(())
    }
}

pub(super) struct Timing;
impl Plugin for Timing {
    fn commands(&self) -> &'static [&'static str] {
        &["zone", "zones"]
    }
    fn on_move(
        &mut self,
        s: &mut Services<'_>,
        r: &mut Runner,
        m: &Movement,
        events: &mut Events,
    ) -> Result<()> {
        let trial = Trial {
            cfg: s.physics(),
            course: s.shared.courses.track(r.track).context("missing track")?,
            board: r.board,
            id: r.id,
            clock: r.clock,
            player: &r.player,
            movement: m,
        };
        if let Err(e) = r.timer.advance(trial, s.shared.db.as_mut(), events) {
            r.timer.set(Phase::Invalid);
            return Err(e);
        }
        Ok(())
    }

    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        if cmd.name == "zones" || cmd.args.is_empty() {
            let course = s.course(r.track)?;
            r.notice(format_args!(
                "{:?} zones • {} volumes • {} stages • {}  |  !zone start / end / cp N / stage N",
                s.courses().source,
                course.zones.len(),
                course.stages + 1,
                if course.complete {
                    "timed"
                } else {
                    "incomplete"
                }
            ));
            return Ok(());
        }
        ensure!(!r.watching(), "Leave replay with !spec or !r");
        ensure!(r.editor, "only local course editors can place zones");
        let mut words = cmd.args.split_ascii_whitespace();
        let kind = courses::zone_kind(words.next().context("missing zone kind")?)?;
        let number = if matches!(kind, ZoneKind::Stage | ZoneKind::Checkpoint) {
            words
                .next()
                .context("missing zone number")?
                .parse::<u16>()?
        } else {
            0
        };
        let track = words
            .next()
            .map(|n| n.parse::<u16>())
            .transpose()?
            .unwrap_or(r.track);
        ensure!(
            words.next().is_none(),
            "!zone start|end|cp N|stage N [track]"
        );
        let pose = Pose::from_player(&r.player);
        let half = Vec3::new(64., 64., 64.);
        let z = Zone {
            kind,
            number,
            track,
            bounds: Bounds::point(pose.position + Vec3::Z * 48.).expand(half),
            spawn: matches!(kind, ZoneKind::Start | ZoneKind::Stage).then_some(pose),
            speed_limit: if kind == ZoneKind::Start { 350. } else { 0. },
        };
        if z.spawn.is_some() {
            ensure!(
                !s.map
                    .collision
                    .trace(
                        pose.position,
                        pose.position,
                        s.physics().body.hull(false),
                        carve_sim::PLAYER_SOLID
                    )
                    .hit(),
                "choose a clear spawn"
            );
        }
        let mut zones = s.courses().zones();
        zones.retain(|v| v.key() != z.key());
        zones.push(z);
        s.change_zones(zones)?;
        // Let the editor move directly to the next mark. Their run is
        // invalid until an explicit restart, even if they are in a start.
        r.layout = s.shared.epoch;
        r.timer.practice();
        r.practice.clear();
        r.ghosts = [None, None];
        r.board.rules = s.course(r.track)?.fingerprint;
        r.wr_ns = None;
        r.pr_ns = None;
        r.lines = Default::default();
        r.notice(format_args!(
            "Saved {kind:?} {number} on track {track}. Use !r when finished."
        ));
        Ok(())
    }
}
