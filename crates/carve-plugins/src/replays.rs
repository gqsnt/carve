use super::*;
use carve_db::archive::MediaId;
mod bank;
pub use bank::COMPARISONS;
pub(crate) use bank::Personal;
mod prepare;
mod target;
pub use prepare::ReplayLoad;
pub(super) use prepare::SharedMap;
pub(super) use prepare::Ticket;
pub use target::ReplayTarget;

pub(super) type Pool = ghost::Pool<Ticket>;
pub(super) struct Replays;

/// A read-only view of the archive and the inputs needed by a decoder.
pub(super) struct Sources<'a> {
    pub boards: &'a dyn BoardReader,
    pub media: &'a dyn carve_db::MediaReader,
    pub live: bool,
    pub prepared: &'a Arc<std::sync::atomic::AtomicU64>,
    pub playback_map: &'a Option<SharedMap>,
    pub rate: carve_sim::TickRate,
    pub initial_io: &'a MapState,
}

#[derive(Default)]
pub(super) struct Resources {
    pub pool: Pool,
    pub seeks: u64,
}
pub(super) struct Ports<'a> {
    pub sources: Sources<'a>,
    pub resources: &'a mut Resources,
    pub map: &'a Map,
}

/// One command can request a single camera transition. The host owns the
/// attempt, phase, proof and view epoch changes that implement it.
#[derive(Clone, Copy, Default)]
pub(super) enum ViewChange {
    #[default]
    Keep,
    Watch,
    Back,
    Seek,
}

pub(super) struct Session<'a> {
    pub bank: &'a mut ReplayBank,
    pub feedback: &'a mut Feedback,
    pub id: PlayerId,
    pub name: &'a str,
    pub clock: u64,
    pub board: Board,
    pub stages: u16,
    pub elapsed: u64,
    pub phase: Phase,
    pub spectating: bool,
    pub change: ViewChange,
}

impl Session<'_> {
    fn watch(&mut self) {
        self.bank.leave_replay(self.board);
        self.bank.pending_replay = None;
        self.change = ViewChange::Watch;
    }
    fn back(&mut self) {
        if self.spectating {
            self.bank.leave_replay(self.board);
            self.change = ViewChange::Back;
        }
    }
}

pub(super) struct Pending {
    pub(super) watching: bool,
    jobs: [Option<Job>; 2],
}

struct Job {
    target: ReplayTarget,
    load: ReplayLoad,
    alternatives: Vec<Record>,
    resume: Option<u32>,
}

#[derive(Clone, Copy)]
pub(super) struct ReplayBookmark {
    board: Board,
    record: carve_db::RecordId,
    target: ReplayTarget,
    tick: u32,
}

#[derive(Clone)]
pub(super) struct Playback {
    rate: u8,
    paused: bool,
    inputs: Option<Arc<cin::Table>>,
}
impl ReplayBank {
    pub(super) fn leave_replay(&mut self, board: Board) {
        if let Some(bot) = self.take_viewer()
            && bot.record.id.0 > 0
        {
            self.replay_bookmark = Some(ReplayBookmark {
                board,
                record: bot.record.id,
                target: bot.target,
                tick: bot.cursor,
            });
        }
    }
}

impl Session<'_> {
    pub(super) fn refresh_replays(&mut self, db: &dyn BoardReader) -> Result<()> {
        if let Some(slot) = self.bank.watching {
            let viewer = self.id;
            let bot = self.bank.ghosts[slot]
                .as_mut()
                .context("missing watched replay")?;
            // Incident reviews have no leaderboard record.
            if bot.record.id.0 > 0 && !db.retains_replay(&bot.record)? {
                self.back();
            } else if bot.archive_if_beaten(db, viewer)? {
                // CRV20 selects the pose by the WR bit. Move the viewer and
                // its private cursor together, keeping the replay running.
                let bot = self.bank.take_viewer().context("missing replay")?;
                self.bank.install_viewer(bot);
                self.feedback
                    .notice(format_args!("Watching replay  •  Record superseded"));
            }
        }
        // A pinned archive may be older than a PR. Drop it only on invalidation.
        for i in 0..COMPARISONS {
            let Some(bot) = self.bank.comparison(i) else {
                continue;
            };
            if bot.record.id.0 != 0 && !bot.is_current(db)? {
                self.bank.remove_slot(i);
            }
        }
        Ok(())
    }
}

impl ReplayBank {
    pub fn watched_replay(&self) -> Option<&GhostBot> {
        self.ghosts.get(self.watching?)?.as_ref()
    }

    pub fn playback(&self) -> Option<PlaybackStatus> {
        let bot = self.ghosts.get(self.watching?)?.as_ref()?;
        let p = bot.playback.as_ref()?;
        Some(PlaybackStatus {
            tick: bot.cursor,
            last: bot.record.run.ticks,
            quarters: if p.paused { 0 } else { p.rate },
            cin: p.inputs.is_some(),
        })
    }
}

impl Replays {
    fn request(&mut self, s: &mut Ports<'_>, rec: &Record) -> Result<ReplayLoad> {
        ReplayLoad::acquire(
            &mut s.resources.pool,
            MediaId::Record(rec.id),
            rec.run.board,
        )
    }

    fn load(&mut self, s: &mut Ports<'_>, r: &Session<'_>, target: ReplayTarget) -> Result<Job> {
        if let ReplayTarget::Saved(n) = target {
            return Ok(Job {
                target,
                load: r.bank.saved(n)?,
                alternatives: Vec::new(),
                resume: None,
            });
        }
        let mut alternatives = target.resolve_for(s.sources.boards, r.board, r.id)?;
        let record = alternatives.pop().context("missing replay")?;
        Ok(Job {
            target,
            load: self.request(s, &record)?,
            alternatives,
            resume: None,
        })
    }

    fn viewer(s: &mut Ports<'_>, r: &Session<'_>, job: &Job, watching: bool) -> Result<GhostBot> {
        let mut bot = job.load.viewer()?;
        bot.world = job.target == ReplayTarget::Wr;
        bot.target = job.target;
        if !matches!(job.target, ReplayTarget::Archive | ReplayTarget::Saved(_)) {
            ensure!(
                bot.record.run.board == r.board
                    && bot
                        .timeline
                        .last()
                        .is_none_or(|(stage, _)| *stage <= r.stages),
                "wrong course"
            );
        }
        if let Some(tick) = job.resume {
            // Resume the exact archived run even if a faster record has since arrived.
            ensure!(
                s.sources.boards.retains_replay(&bot.record)?,
                "record unavailable"
            );
            bot.archive_if_beaten(s.sources.boards, r.id)?;
            bot.seek_tick(tick.min(bot.record.run.ticks))?;
            bot.sync_view(s.map)?;
        } else {
            ensure!(
                bot.is_current(s.sources.boards)?,
                "record changed during load"
            );
        }
        if watching
            && matches!(job.target, ReplayTarget::Saved(_))
            && let Some(p) = &mut bot.playback
        {
            p.paused = true;
        }
        Ok(bot)
    }

    pub(super) fn poll(&mut self, s: &mut Ports<'_>, r: &mut Session<'_>) -> Result<()> {
        let Some(mut pending) = r.bank.pending_replay.take() else {
            return Ok(());
        };
        let mut ready = true;
        for job in pending.jobs.iter().flatten() {
            ready &= job.load.ready(s)?;
        }
        if !ready {
            r.bank.pending_replay = Some(pending);
            return Ok(());
        }
        let mut ghosts = [None, None];
        for (i, slot) in pending.jobs.iter_mut().enumerate() {
            let Some(job) = slot else { continue };
            loop {
                match Self::viewer(s, r, job, pending.watching) {
                    Ok(bot) => {
                        ghosts[i] = Some(bot);
                        break;
                    }
                    Err(_) if job.resume.is_some() => {
                        r.bank.replay_bookmark = None;
                        let wr = self.load(s, r, ReplayTarget::Wr)?;
                        r.bank.pending_replay = Some(Box::new(Pending {
                            watching: true,
                            jobs: [Some(wr), None],
                        }));
                        return self.poll(s, r);
                    }
                    Err(e) => {
                        let Some(next) = job.alternatives.pop() else {
                            return Err(e);
                        };
                        job.load = self.request(s, &next)?;
                        if !job.load.ready(s)? {
                            r.bank.pending_replay = Some(pending);
                            return Ok(());
                        }
                    }
                }
            }
        }
        let (index, job) = pending
            .jobs
            .iter()
            .enumerate()
            .find_map(|(i, job)| Some((i, job.as_ref()?)))
            .context("no replay")?;
        let bot = ghosts[index].as_ref().context("missing replay")?;
        let label = bot.target;
        let name = &bot.record.name;
        let time = Time(bot.record.run.elapsed_ns);
        if pending.watching {
            r.watch();
            if job.resume.is_some() {
                let elapsed = Time(bot.elapsed());
                r.feedback.notice(format_args!(
                    "Resumed replay • {elapsed}  •  Watching {label}  •  {name}"
                ));
            } else {
                r.feedback.notice(format_args!(
                    "Watching {label}  •  {name}  •  {time}   |   !spec to leave"
                ));
            }
            r.bank
                .install_viewer(ghosts[index].take().context("missing replay")?);
            r.align_comparisons();
        } else {
            // A comparison (even the same record as the camera) is a
            // separate logical slot. Preserve the explicit !spec next →
            // !ghost next race shortcut, but only after checking capacity.
            if ghosts.iter().all(Option::is_some) {
                let occupied = (0..COMPARISONS)
                    .filter_map(|i| r.bank.comparison(i))
                    .filter(|b| !matches!(b.target, ReplayTarget::Wr | ReplayTarget::Pr))
                    .count();
                ensure!(
                    occupied + 2 <= COMPARISONS,
                    "Remove a ghost before adding WR and PR"
                );
                r.bank.remove_target(ReplayTarget::Wr);
                r.bank.remove_target(ReplayTarget::Pr);
                r.feedback.notice(format_args!("WR and PR ghosts"));
            } else {
                ensure!(
                    r.bank.comparison_count() < COMPARISONS,
                    "6 / 6 active — remove a ghost first"
                );
                if label == ReplayTarget::Next
                    && r.bank
                        .watched_replay()
                        .is_some_and(|b| b.target == label && b.record.id == bot.record.id)
                {
                    r.back();
                }
                r.feedback
                    .notice(format_args!("{label} ghost  •  {name}  •  {time}"));
            }
            for bot in ghosts.into_iter().flatten() {
                r.race_archive(bot)?;
            }
        }
        Ok(())
    }
}
impl GhostBot {
    fn is_current(&self, db: &dyn BoardReader) -> Result<bool> {
        if matches!(self.target, ReplayTarget::Saved(_)) {
            return Ok(true);
        }
        if self.target == ReplayTarget::Archive {
            return db.retains_replay(&self.record);
        }
        let run = self.record.run;
        Ok(db
            .best(run.board, (!self.world).then_some(run.player))?
            .is_some_and(|best| best.id == self.record.id))
    }

    fn archive_if_beaten(
        &mut self,
        db: &dyn BoardReader,
        viewer: carve_db::AccountId,
    ) -> Result<bool> {
        let superseded = match self.target {
            ReplayTarget::Wr | ReplayTarget::Pr => !self.is_current(db)?,
            ReplayTarget::Rank(_) | ReplayTarget::Group(_) | ReplayTarget::Next => {
                match self.target.resolve_for(db, self.record.run.board, viewer) {
                    Ok(rows) => !rows.iter().any(|r| r.id == self.record.id),
                    Err(_) => true,
                }
            }
            ReplayTarget::Archive | ReplayTarget::Saved(_) | ReplayTarget::Off => false,
        };
        if superseded {
            self.world = false;
            self.target = ReplayTarget::Archive;
            return Ok(true);
        }
        Ok(false)
    }

    fn prepare(
        record: Record,
        mut replay: Ghost,
        splits: Vec<Split>,
        world: bool,
        rate: carve_sim::TickRate,
        stages: u16,
        started: u64,
    ) -> Result<Self> {
        ensure!(
            record.run.rate == replay.rate()
                && replay.rate() == rate
                && record.run.ticks.checked_add(1) == Some(replay.frames()),
            "ghost metadata mismatch"
        );
        let mut stage = record.run.board.stage.max(1);
        let mut timeline = Vec::with_capacity(splits.len());
        let mut last = (0, 0);
        for split in splits {
            ensure!(
                matches!(split.kind, ZoneKind::Stage | ZoneKind::Checkpoint)
                    && (last.0..=record.run.ticks).contains(&split.tick)
                    && (last.1..=record.run.elapsed_ns).contains(&split.elapsed_ns),
                "invalid replay splits"
            );
            if split.kind == ZoneKind::Stage {
                ensure!(
                    record.run.board.stage == 0 && stage < stages,
                    "invalid replay stage"
                );
                stage += 1;
            }
            last = (split.tick, split.elapsed_ns);
            timeline.push((stage, split));
        }
        let pose = replay.frame(0).context("empty ghost")?;
        Ok(GhostBot {
            source: None,
            record,
            replay,
            preview: None,
            playback: None,
            target: ReplayTarget::Archive,
            brush_key: 0,
            timeline: timeline.into(),
            pose,
            world,
            cursor: 0,
            speed: 0,
            cut: 0,
            seek_cut: 0,
            started,
        })
    }

    /// Live servers prepare this on the shared decoder. A review is an isolated spectator
    /// timeline. It never creates a leaderboard entry or copies chat data.
    fn from_archive(
        map: &Map,
        rate: carve_sim::TickRate,
        board: Board,
        media: carve_db::archive::Media,
        initial_io: Box<MapState>,
    ) -> Result<Self> {
        use carve_db::archive::Media;
        let (record, splits, data, inputs) = match media {
            Media::Record {
                record,
                splits,
                ghost,
                inputs,
            } => {
                ensure!(
                    record.run.board.content == map.collision.content,
                    "mount the recorded map revision first"
                );
                (record, splits, ghost, inputs)
            }
            Media::Report(pin, data) => {
                let mut tape = ghost::Recorder::with_budget(rate, 512 * 1024);
                let result = cin::replay_incident(map, &data, pin, |saved, p, io, reset| {
                    ensure!(saved == rate, "review needs original tick rate");
                    ensure!(
                        tape.capture(Frame::from_player(p, reset), p.eye_height, map, io),
                        "review too large"
                    );
                    Ok(())
                })?;
                let ticks = result.visible;
                let data: Arc<[u8]> = tape.seal().context("invalid review")?.into();
                let run = Run {
                    board: Board {
                        rules: pin.rules,
                        sim_version: pin.version,
                        stage: 0,
                        ..board
                    },
                    player: PlayerId(0),
                    rate,
                    ticks,
                    elapsed_ns: u64::from(ticks) * rate.interval().as_nanos() as u64,
                    jumps: 0,
                    strafes: 0,
                    sync: 0,
                    finish_speed: None,
                };
                (
                    Record {
                        id: carve_db::RecordId(0),
                        provenance: carve_db::Provenance::UnknownLegacy,
                        name: "Incident review".into(),
                        run,
                    },
                    vec![],
                    data,
                    None,
                )
            }
        };
        let replay = Ghost::validate(data, Some(map))?;
        let inputs = match inputs
            .map(|v| cin::Table::build(map, v, record.run))
            .transpose()
        {
            Err(e) if e.is::<carve_db::UnsupportedProof>() => None,
            result => result?,
        };
        let mut bot = Self::prepare(record, replay, splits, false, rate, u16::MAX, 0)?;
        bot.preview = Some(initial_io);
        bot.playback = Some(Box::new(Playback {
            rate: 4,
            paused: false,
            inputs,
        }));
        bot.sample(0, false)?;
        bot.sync_view(map)?;
        Ok(bot)
    }
}

impl GhostBot {
    /// Only actual stage gates are transport stops. Checkpoints may be
    /// interleaved with stages in the same recorded split table.
    pub fn stage_ticks(&self) -> impl Iterator<Item = u32> + '_ {
        self.timeline.iter().filter_map(|(_, s)| {
            (self.record.run.board.stage == 0
                && s.kind == ZoneKind::Stage
                && s.tick <= self.record.run.ticks)
                .then_some(s.tick)
        })
    }

    pub(super) fn branch(&self, map: &Map, cfg: Physics) -> Result<Option<(Player, MapState)>> {
        match self.playback.as_ref().and_then(|p| p.inputs.as_ref()) {
            Some(table) => table.branch(map, cfg, self.cursor),
            None => Ok(None),
        }
    }

    pub fn air_tick(&self, tick: u32) -> Option<detect::AirTick> {
        Some(
            self.playback
                .as_ref()?
                .inputs
                .as_ref()?
                .sample(tick)?
                .motion,
        )
    }
    pub fn launch(&self) -> Option<detect::AirTotals> {
        self.playback.as_ref()?.inputs.as_ref()?.launch
    }

    fn sync_view(&mut self, map: &Map) -> Result<()> {
        if let Some(io) = &mut self.preview {
            self.replay.sync_brushes(map, io, &mut self.brush_key)?;
        }
        Ok(())
    }

    pub(super) fn progress(&self) -> &[(u16, Split)] {
        let n = self
            .timeline
            .partition_point(|(_, s)| s.tick <= self.cursor);
        &self.timeline[..n]
    }

    pub(super) fn elapsed(&self) -> u64 {
        let run = self.record.run;
        if self.cursor == run.ticks {
            return run.elapsed_ns;
        }
        (u64::from(self.cursor) * run.rate.interval().as_nanos() as u64).min(run.elapsed_ns)
    }

    fn sample(&mut self, tick: u32, cut: bool) -> Result<()> {
        let previous = if tick == self.cursor + 1 {
            self.pose
        } else {
            self.replay
                .frame(tick.saturating_sub(1))
                .context("missing previous frame")?
        };
        let frame = self.replay.frame(tick).context("invalid ghost frame")?;
        if cut || frame.teleport && tick != self.cursor {
            self.cut = self.cut.wrapping_add(1);
        }
        self.cursor = tick;
        self.pose = frame;
        let dt = self.replay.rate().dt();
        self.speed = if frame.teleport {
            0
        } else {
            ((frame.position - previous.position).truncate().length() * 100. / dt).round() as u32
        };
        if let Some(table) = self.playback.as_ref().and_then(|p| p.inputs.as_ref()) {
            let sample = table.sample(tick).context("missing telemetry")?;
            self.pose.buttons = sample.buttons;
            self.speed = (sample.motion.after * 100.).round() as u32;
        }
        Ok(())
    }
    fn seek(&mut self, args: &str) -> Result<()> {
        let last = self.record.run.ticks;
        let p = self.playback.as_mut().context("missing playback")?;
        let next = match args {
            "pause" => {
                p.paused = !p.paused;
                return Ok(());
            }
            "step" | "back" => {
                p.paused = true;
                if args == "step" {
                    (self.cursor + 1).min(last)
                } else {
                    self.cursor.saturating_sub(1)
                }
            }
            _ if args.starts_with("speed ") => {
                p.rate = match &args[6..] {
                    "0.25" => 1,
                    "0.5" => 2,
                    "1" => 4,
                    "2" => 8,
                    _ => bail!("speed 0.25 / 0.5 / 1 / 2"),
                };
                p.paused = false;
                return Ok(());
            }
            _ if args.starts_with("stage ") => {
                let stage = args[6..].parse::<u16>()?;
                if stage == self.record.run.board.stage.max(1) {
                    0
                } else {
                    self.timeline
                        .iter()
                        .find(|(i, s)| *i == stage && s.kind == ZoneKind::Stage)
                        .context("stage unavailable")?
                        .1
                        .tick
                }
            }
            _ if args.starts_with("tick ") => args[5..].parse::<u32>()?.min(last),
            "start" => 0,
            "end" => last,
            _ => {
                let value = args
                    .parse::<f64>()
                    .context("!seek seconds, +10, -5, start or end")?;
                ensure!(
                    value.is_finite() && value.abs() <= 86400.,
                    "invalid replay time"
                );
                let offset = (value / f64::from(self.replay.rate().dt())).round() as i64;
                let origin = if args.starts_with(['+', '-']) {
                    i64::from(self.cursor)
                } else {
                    0
                };
                (origin + offset).clamp(0, i64::from(last)) as u32
            }
        };
        self.seek_tick(next)
    }

    fn seek_tick(&mut self, next: u32) -> Result<()> {
        self.started = u64::from(next) * 4;
        self.sample(next, true)?;
        self.seek_cut = self.seek_cut.wrapping_add(1);
        Ok(())
    }

    fn follow(&mut self, tick: u32, cut: bool) -> Result<()> {
        let tick = tick.min(self.record.run.ticks);
        if tick != self.cursor || cut {
            self.sample(tick, cut || tick < self.cursor)?;
        }
        Ok(())
    }

    fn advance(&mut self, clock: u64, phase: Phase) -> Result<()> {
        let last = u64::from(self.replay.frames() - 1);
        if let Some(p) = self.playback.as_mut() {
            if p.paused {
                return Ok(());
            }
            // Include the historical one second end hold on loop.
            let span = last + 1_000_000_000 / (self.replay.rate().interval().as_nanos() as u64);
            let quarter = (self.started + p.rate as u64) % (span * 4);
            self.started = quarter;
            let tick = (quarter / 4).min(last) as u32;
            if tick != self.cursor {
                if tick < self.cursor {
                    self.seek_cut = self.seek_cut.wrapping_add(1);
                }
                let cut = tick < self.cursor
                    || tick == self.cursor + 2
                        && self.replay.frame(tick - 1).is_some_and(|f| f.teleport);
                self.sample(tick, cut)?;
            }
            return Ok(());
        }
        let mut tick = clock.wrapping_sub(self.started);
        if matches!(phase, Phase::Ready) {
            tick = 0;
        } else if !matches!(phase, Phase::Running | Phase::Finished) {
            tick %= last + 1_000_000_000 / (self.replay.rate().interval().as_nanos() as u64);
        }
        let next = tick.min(last) as u32;
        if next != self.cursor {
            let frame = self.replay.frame(next).context("invalid ghost frame")?;
            if next < self.cursor || frame.teleport {
                self.cut = self.cut.wrapping_add(1);
                self.speed = 0;
            } else {
                let displacement = (frame.position - self.pose.position).truncate().length();
                let dt = (next - self.cursor) as f32 * self.replay.rate().dt();
                self.speed = (displacement * 100. / dt).round() as u32;
            }
            self.pose = frame;
            self.cursor = next;
        }
        Ok(())
    }
}

impl Replays {
    pub(super) fn on_command(
        &mut self,
        s: &mut Ports<'_>,
        r: &mut Session<'_>,
        cmd: Command<'_>,
    ) -> Result<()> {
        if cmd.action == Action::Seek {
            let bot = r
                .bank
                .watching
                .and_then(|i| r.bank.ghosts.get_mut(i)?.as_mut())
                .context("Watch a replay with !spec first")?;
            bot.seek(cmd.args)?;
            s.resources.seeks = s.resources.seeks.wrapping_add(1);
            bot.sync_view(s.map)?;
            let time = Time(bot.elapsed());
            r.bank.follow_replay(true)?;
            r.change = ViewChange::Seek;
            r.feedback.notice(format_args!("Replay  •  {time}"));
            return Ok(());
        }
        let watching = cmd.action != Action::Ghost;
        if !watching {
            if cmd.args.is_empty() {
                bail!("!ghost wr / pr / #N / g1–g6 / next / s1–s3 / off")
            }
            if let Some((op, rest)) = cmd.args.split_once(' ') {
                let key = rest.trim();
                if op.eq_ignore_ascii_case("save") || op.eq_ignore_ascii_case("clear") {
                    return r.personal_command(op.eq_ignore_ascii_case("save"), key);
                }
                if op.eq_ignore_ascii_case("inspect") || op.eq_ignore_ascii_case("remove") {
                    let i = key.parse::<usize>()?.checked_sub(1).context("Choose 1–6")?;
                    ensure!(i < COMPARISONS, "Choose 1–6");
                    if op.eq_ignore_ascii_case("inspect") {
                        return r.inspect(i);
                    }
                    ensure!(r.bank.remove_slot(i), "Empty comparison slot");
                    return Ok(());
                }
            }
        }
        let toggle = cmd.action == Action::Spectate
            && cmd.args.is_empty()
            && (r.spectating || r.bank.pending_replay.as_ref().is_some_and(|p| p.watching));
        let both = !watching && cmd.args.eq_ignore_ascii_case("both");
        let target = if toggle {
            ReplayTarget::Off
        } else if cmd.args.is_empty() || both {
            ReplayTarget::Wr
        } else {
            ReplayTarget::parse(cmd.args)
                .context("Choose wr / pr / #N / g1–g6 / next / s1–s3 / off")?
        };
        if target == ReplayTarget::Off {
            r.bank.pending_replay = None;
            if watching {
                r.back();
            }
            if cmd.action != Action::Spectate {
                r.bank.clear_comparisons();
            }
            r.feedback.notice(format_args!(
                "{}",
                if watching { "Replay off" } else { "Ghosts off" }
            ));
            return Ok(());
        }
        if !watching && !both && r.bank.remove_target(target) {
            r.feedback.notice(format_args!("{target} ghost removed"));
            return Ok(());
        }
        ensure!(r.bank.pending_replay.is_none(), "Replay still loading");
        let mut jobs = [None, None];
        let job = if cmd.action == Action::Spectate
            && cmd.args.is_empty()
            && let Some(mark) = r.bank.replay_bookmark.filter(|b| b.board == r.board)
        {
            // A cached viewer may outlive invalidation. Recheck availability
            // through the normal archive worker before restoring a bookmark.
            Job {
                target: mark.target,
                load: ReplayLoad::new(MediaId::Record(mark.record), mark.board),
                alternatives: Vec::new(),
                resume: Some(mark.tick),
            }
        } else {
            self.load(s, r, target)?
        };
        let slot = usize::from(job.target != ReplayTarget::Wr);
        jobs[slot] = Some(job);
        if both {
            jobs[1] = Some(self.load(s, r, ReplayTarget::Pr)?);
        }
        r.bank.pending_replay = Some(Box::new(Pending { watching, jobs }));
        self.poll(s, r)?;
        if r.bank.pending_replay.is_some() {
            r.feedback.notice(format_args!("Loading replay…"));
        }
        Ok(())
    }
    pub(super) fn advance(
        &mut self,
        s: &mut Ports<'_>,
        r: &mut Session<'_>,
        started: bool,
    ) -> Result<()> {
        r.bank.expire_buffer(r.clock);
        if let Some(i) = r.bank.watching {
            let bot = r.bank.ghosts[i]
                .as_mut()
                .context("missing watched replay")?;
            let cut = bot.cut;
            bot.advance(r.clock, r.phase)?;
            bot.sync_view(s.map)?;
            let changed = bot.cut != cut;
            r.bank.follow_replay(changed)?;
        } else {
            for bot in r.bank.ghosts.iter_mut().flatten() {
                bot.advance(r.clock, r.phase)?;
            }
        }
        // Publish the requested frame for one tick before advancing a new viewer.
        if let Err(e) = self.poll(s, r) {
            r.feedback
                .notice(format_args!("Replay unavailable  •  {e}"))
        }
        if started {
            for bot in r.bank.ghosts.iter_mut().flatten() {
                bot.started = r.clock;
                bot.advance(r.clock, r.phase)?;
            }
        }
        Ok(())
    }
}
