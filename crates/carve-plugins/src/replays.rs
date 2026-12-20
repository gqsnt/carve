use super::*;
use carve_db::archive::MediaId;
mod prepare;
mod target;
pub use prepare::ReplayLoad;
pub(super) use prepare::SharedMap;
use prepare::Ticket;
pub use target::ReplayTarget;

#[derive(Default)]
pub(super) struct Replays(ghost::Pool<Ticket>);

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
impl Runner {
    pub(super) fn leave_replay(&mut self) {
        if let Some(slot) = self.watching.take()
            && let Some(bot) = &self.ghosts[slot]
            && bot.record.id.0 > 0
        {
            self.replay_bookmark = Some(ReplayBookmark {
                board: self.board,
                record: bot.record.id,
                target: bot.target,
                tick: bot.cursor,
            });
        }
    }

    pub(super) fn refresh_replays(&mut self, db: &dyn BoardReader) -> Result<()> {
        if let Some(slot) = self.watching {
            let viewer = self.id;
            let bot = self.ghosts[slot]
                .as_mut()
                .context("missing watched replay")?;
            // Incident reviews have no leaderboard record.
            if bot.record.id.0 > 0 && !db.retains_replay(&bot.record)? {
                self.back();
            } else if bot.archive_if_beaten(db, viewer)? {
                // CRV20 selects the pose by the WR bit. Move the viewer and
                // its private cursor together, keeping the replay running.
                self.ghosts.swap(slot, 1);
                self.watching = Some(1);
                self.notice(format_args!("Watching replay  •  Record superseded"));
            }
        } else {
            // Racing ghosts still follow the current board.
            for slot in &mut self.ghosts {
                if let Some(bot) = slot
                    && !bot.is_current(db)?
                {
                    *slot = None;
                }
            }
        }
        Ok(())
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
    fn request(&mut self, rec: &Record) -> Result<ReplayLoad> {
        self.0
            .acquire(rec.id, || {
                Ok(ReplayLoad::new(MediaId::Record(rec.id), rec.run.board).0)
            })
            .map(ReplayLoad)
    }

    fn load(&mut self, s: &Services<'_>, r: &Runner, target: ReplayTarget) -> Result<Job> {
        let mut alternatives = target.resolve(s.db(), r)?;
        let record = alternatives.pop().context("missing replay")?;
        Ok(Job {
            target,
            load: self.request(&record)?,
            alternatives,
            resume: None,
        })
    }

    fn viewer(s: &mut Services<'_>, r: &Runner, job: &Job, watching: bool) -> Result<GhostBot> {
        let mut bot = job.load.viewer()?;
        bot.world = job.target == ReplayTarget::Wr;
        bot.target = job.target;
        if job.target != ReplayTarget::Archive {
            ensure!(
                bot.record.run.board == r.board
                    && bot
                        .timeline
                        .last()
                        .is_none_or(|(stage, _)| *stage <= r.timer.stages),
                "wrong course"
            );
        }
        if let Some(tick) = job.resume {
            // Resume the exact archived run even if a faster record has since arrived.
            ensure!(s.db().retains_replay(&bot.record)?, "record unavailable");
            bot.archive_if_beaten(s.db(), r.id)?;
            bot.seek_tick(tick.min(bot.record.run.ticks))?;
            bot.sync_view(s.map)?;
        } else {
            ensure!(bot.is_current(s.db())?, "record changed during load");
        }
        if !watching {
            bot.playback = None;
            bot.preview = None;
            bot.started = if r.timer.main.phase == Phase::Running {
                r.clock.saturating_sub(
                    r.timer.main.elapsed / s.physics().rate.interval().as_nanos() as u64,
                )
            } else {
                r.clock
            };
        }
        Ok(bot)
    }

    fn poll(&mut self, s: &mut Services<'_>, r: &mut Runner) -> Result<()> {
        let Some(mut pending) = r.pending_replay.take() else {
            return Ok(());
        };
        let mut ready = true;
        for job in pending.jobs.iter().flatten() {
            ready &= job.load.ready(s)?;
        }
        if !ready {
            r.pending_replay = Some(pending);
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
                        r.replay_bookmark = None;
                        let wr = self.load(s, r, ReplayTarget::Wr)?;
                        r.pending_replay = Some(Box::new(Pending {
                            watching: true,
                            jobs: [Some(wr), None],
                        }));
                        return self.poll(s, r);
                    }
                    Err(e) => {
                        let Some(next) = job.alternatives.pop() else {
                            return Err(e);
                        };
                        job.load = self.request(&next)?;
                        if !job.load.ready(s)? {
                            r.pending_replay = Some(pending);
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
            r.watch_live();
            let slot = usize::from(!bot.world);
            r.watching = Some(slot);
            if job.resume.is_some() {
                let elapsed = Time(bot.elapsed());
                r.notice(format_args!(
                    "Resumed replay • {elapsed}  •  Watching {label}  •  {name}"
                ));
            } else {
                r.notice(format_args!(
                    "Watching {label}  •  {name}  •  {time}   |   !spec to leave"
                ));
            }
            ghosts.swap(index, slot);
        } else {
            r.back();
            if ghosts.iter().all(Option::is_some) {
                r.notice(format_args!("WR and PR ghosts"));
            } else {
                r.notice(format_args!("{label} ghost  •  {name}  •  {time}"));
            }
        }
        r.ghosts = ghosts;
        Ok(())
    }
}
impl GhostBot {
    fn is_current(&self, db: &dyn BoardReader) -> Result<bool> {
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
            ReplayTarget::Archive | ReplayTarget::Off => false,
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
        let inputs = inputs
            .map(|v| cin::Table::build(map, &v, record.run))
            .transpose()?;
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

impl Runner {
    pub fn remove_comparison(&mut self, id: carve_db::RecordId) -> bool {
        for (i, slot) in self.ghosts.iter_mut().enumerate() {
            if self.watching != Some(i) && slot.as_ref().is_some_and(|bot| bot.record.id == id) {
                *slot = None;
                return true;
            }
        }
        false
    }
    pub fn race_archive(&mut self, mut bot: GhostBot) -> Result<()> {
        bot.preview = None;
        bot.playback = None;
        bot.started = self.clock.saturating_sub(
            self.timer.main.elapsed / bot.record.run.rate.interval().as_nanos() as u64,
        );
        *self
            .ghosts
            .iter_mut()
            .find(|s| s.is_none())
            .context("Remove a ghost before adding another")? = Some(bot);
        Ok(())
    }
    pub fn watch_archive(&mut self, bot: GhostBot) {
        self.watch_archive_at(bot, false)
    }
    pub fn watch_archive_at(&mut self, mut bot: GhostBot, paused: bool) {
        if let Some(p) = bot.playback.as_mut() {
            p.paused = paused;
        }
        self.watch_live();
        self.watching = Some(1);
        self.notice(format_args!(
            "Watching replay  •  {}  •  !spec to leave",
            bot.record.name
        ));
        self.ghosts[1] = Some(bot);
    }
}

impl GhostBot {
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
            self.speed = sample.speed;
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
        self.sample(next, true)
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

impl Plugin for Replays {
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        if cmd.action == Action::Seek {
            let bot = r
                .watching
                .and_then(|i| r.ghosts.get_mut(i)?.as_mut())
                .context("Watch a replay with !spec first")?;
            bot.seek(cmd.args)?;
            s.shared.seeks = s.shared.seeks.wrapping_add(1);
            bot.sync_view(s.map)?;
            let time = Time(bot.elapsed());
            r.view_epoch = r.view_epoch.wrapping_add(1);
            r.notice(format_args!("Replay  •  {time}"));
            return Ok(());
        }
        let watching = cmd.action != Action::Ghost;
        let toggle = cmd.action == Action::Spectate
            && cmd.args.is_empty()
            && (r.watching() || r.pending_replay.as_ref().is_some_and(|p| p.watching));
        let both = !watching && cmd.args.eq_ignore_ascii_case("both");
        let target = if toggle {
            ReplayTarget::Off
        } else if cmd.args.is_empty() || both {
            ReplayTarget::Wr
        } else {
            ReplayTarget::parse(cmd.args).context("Choose wr / pr / #N / g1–g6 / next / off")?
        };
        if target == ReplayTarget::Off {
            r.pending_replay = None;
            r.back();
            r.ghosts = [None, None];
            r.notice(format_args!("Ghosts off"));
            return Ok(());
        }
        let mut jobs = [None, None];
        let job = if cmd.action == Action::Spectate
            && cmd.args.is_empty()
            && let Some(mark) = r.replay_bookmark.filter(|b| b.board == r.board)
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
        r.pending_replay = Some(Box::new(Pending { watching, jobs }));
        self.poll(s, r)?;
        if r.pending_replay.is_some() {
            r.notice(format_args!("Loading replay…"));
        }
        Ok(())
    }
    fn on_move(
        &mut self,
        s: &mut Services<'_>,
        r: &mut Runner,
        _: &Movement,
        _: &mut Events,
    ) -> Result<()> {
        for bot in r.ghosts.iter_mut().flatten() {
            bot.advance(r.clock, r.timer.main.phase)?;
            bot.sync_view(s.map)?;
        }
        // Publish the requested frame for one tick before advancing a new viewer.
        if let Err(e) = self.poll(s, r) {
            r.notice(format_args!("Replay unavailable  •  {e}"))
        }
        Ok(())
    }

    fn on_event(&mut self, _: &mut Services<'_>, r: &mut Runner, event: Event) -> Result<()> {
        if let Event::Start = event {
            for bot in r.ghosts.iter_mut().flatten() {
                bot.started = r.clock;
                bot.advance(r.clock, r.timer.main.phase)?;
            }
        }
        Ok(())
    }
}
