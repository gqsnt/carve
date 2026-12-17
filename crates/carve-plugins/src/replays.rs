use super::*;
use carve_db::archive::MediaId;
mod prepare;
pub use prepare::ReplayLoad;
pub(super) use prepare::SharedMap;
use prepare::Ticket;

#[derive(Default)]
pub(super) struct Replays(ghost::Pool<Ticket>);

pub(super) enum Pending {
    Spectate { world: bool, load: ReplayLoad },
    Follow([Option<ReplayLoad>; 2]),
    Rival { rows: Vec<Record>, load: ReplayLoad },
}

#[derive(Clone)]
pub(super) struct Playback {
    rate: u8,
    paused: bool,
    trainer: i16,
    inputs: Option<Arc<cin::Table>>,
}
impl Runner {
    pub fn playback(&self) -> Option<carve_sim::game::ReplayTimeline> {
        let bot = self.ghosts.get(self.watching?)?.as_ref()?;
        let p = bot.playback.as_ref()?;
        Some(carve_sim::game::ReplayTimeline {
            tick: bot.cursor,
            last: bot.record.run.ticks,
            quarters: if p.paused { 0 } else { p.rate },
            trainer: p.trainer,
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

    fn load(&mut self, s: &mut Services<'_>, r: &Runner, world: bool) -> Result<ReplayLoad> {
        let rec = s
            .db()
            .best(r.board, (!world).then_some(r.id))?
            .with_context(|| {
                if world {
                    "no world record"
                } else {
                    "no personal record"
                }
            })?;
        self.request(&rec)
    }

    fn viewer(
        s: &mut Services<'_>,
        r: &Runner,
        job: &ReplayLoad,
        world: bool,
        watching: bool,
    ) -> Result<GhostBot> {
        let mut bot = job.viewer()?;
        ensure!(
            bot.record.run.board == r.board
                && bot
                    .timeline
                    .last()
                    .is_none_or(|(stage, _)| *stage <= r.timer.stages),
            "wrong course"
        );
        let player = (!world).then_some(bot.record.run.player);
        ensure!(
            s.db()
                .best(r.board, player)?
                .is_some_and(|v| v.id == bot.record.id),
            "record changed during load"
        );
        bot.world = world;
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
        match pending.as_mut() {
            Pending::Rival { rows, load } => loop {
                if !load.ready(s)? {
                    break;
                }
                if let Ok(mut bot) = Self::viewer(s, r, load, false, false) {
                    bot.rival = true;
                    r.notice(format_args!(
                        "Rival  •  {}  •  {}",
                        bot.record.name,
                        Time(bot.record.run.elapsed_ns)
                    ));
                    r.ghosts = [None, Some(bot)];
                    return Ok(());
                }
                rows.pop();
                let Some(next) = rows.last() else {
                    r.notice(format_args!("No faster ghost within three ranks"));
                    return Ok(());
                };
                *load = self.request(next)?;
            },
            Pending::Spectate { world, load } => {
                if load.ready(s)? {
                    let bot = Self::viewer(s, r, load, *world, true)?;
                    let label = if *world { "WR" } else { "PR" };
                    r.notice(format_args!(
                        "Watching {label}  •  {}  •  {}   |   !spec to leave",
                        bot.record.name,
                        Time(bot.record.run.elapsed_ns)
                    ));
                    let index = usize::from(!*world);
                    r.watch_live();
                    r.ghosts[index] = Some(bot);
                    r.watching = Some(index);
                    return Ok(());
                }
            }
            Pending::Follow(jobs) => {
                let mut ready = true;
                for job in jobs.iter().flatten() {
                    ready &= job.ready(s)?;
                }
                if ready {
                    let mut ghosts = [None, None];
                    for (i, job) in jobs.iter().enumerate() {
                        if let Some(job) = job {
                            ghosts[i] = Some(Self::viewer(s, r, job, i == 0, false)?);
                        }
                    }
                    if r.watching() {
                        r.back()
                    }
                    let message = match jobs {
                        [Some(_), Some(_)] => "WR and PR ghosts",
                        [Some(_), _] => "WR ghost",
                        _ => "PR ghost",
                    };
                    r.ghosts = ghosts;
                    r.notice(format_args!("{message}"));
                    return Ok(());
                }
            }
        }
        r.pending_replay = Some(pending);
        Ok(())
    }
}
impl GhostBot {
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
            rival: false,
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
        bot.preview = Some(Box::default());
        bot.playback = Some(Box::new(Playback {
            rate: 4,
            paused: false,
            trainer: 0,
            inputs,
        }));
        bot.sample(0, false)?;
        bot.sync_view(map)?;
        Ok(bot)
    }
}

impl Runner {
    /// Race the selected record on the matching board. An archive
    /// request cannot move the runner, change style or replace a new run.
    pub fn race_archive(&mut self, mut bot: GhostBot, rate: carve_sim::TickRate) -> Result<()> {
        ensure!(
            bot.record.run.board == self.board && !self.watching(),
            "select this track and style before racing"
        );
        bot.playback = None;
        bot.preview = None;
        bot.world = true;
        bot.started = self
            .clock
            .saturating_sub(self.timer.main.elapsed / rate.interval().as_nanos() as u64);
        self.notice(format_args!(
            "Racing {}  •  {}",
            bot.record.name,
            Time(bot.record.run.elapsed_ns)
        ));
        self.ghosts[0] = Some(bot);
        Ok(())
    }

    pub fn watch_archive(&mut self, bot: GhostBot) {
        self.watch_live();
        self.watching = Some(1);
        self.notice(format_args!(
            "Watching {}  •  !spec to leave",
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
        if let Some(p) = self.playback.as_mut() {
            use carve_sim::buttons;
            if let Some(table) = p.inputs.as_ref() {
                let sample = table.sample(tick).context("missing telemetry")?;
                self.pose.buttons = sample.buttons;
                self.speed = sample.speed;
                p.trainer = sample.trainer;
                return Ok(());
            }
            let side = i32::from(frame.buttons & buttons::RIGHT != 0)
                - i32::from(frame.buttons & buttons::LEFT != 0);
            let event = carve_ext_abi::ExtTelemetry {
                speed: self.speed as f32 / 100.,
                side: side as f32 * 400.,
                flags: if frame.teleport {
                    0
                } else {
                    carve_ext_abi::WALK | carve_ext_abi::AIR
                },
                yaw_delta: (frame.yaw - previous.yaw + 180.).rem_euclid(360.) - 180.,
                ..Default::default()
            };
            p.trainer = carve_extensions::StrafeTrainer::readout(event)[0] as i16;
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
    fn commands(&self) -> &'static [&'static str] {
        &[
            "ghost", "bot", "replay", "spec", "spectate", "seek", "rival",
        ]
    }
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        if cmd.name == "rival" {
            if cmd.args == "off" {
                r.pending_replay = None;
                if r.ghosts[1].as_ref().is_some_and(|b| b.rival) {
                    r.ghosts[1] = None;
                }
                return Ok(());
            }
            ensure!(cmd.args.is_empty(), "!rival [off]");
            let (rank, pb) = s
                .db()
                .rank(r.board, r.id)?
                .personal
                .context("Set a PB first")?;
            ensure!(rank > 1, "Already first");
            let count = (rank - 1).min(3);
            let mut rows = s.db().top(r.board, rank - 1 - count, count)?;
            rows.retain(|v| v.run.elapsed_ns < pb.run.elapsed_ns);
            ensure!(!rows.is_empty(), "No faster PB within three ranks");
            if r.watching() {
                r.back()
            }
            let load = self.request(rows.last().context("missing rival")?)?;
            r.pending_replay = Some(Box::new(Pending::Rival { rows, load }));
            return self.poll(s, r);
        }
        if cmd.name == "seek" {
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
        let pending = matches!(
            r.pending_replay.take().as_deref(),
            Some(Pending::Spectate { .. })
        );
        let watching = cmd.name != "ghost";
        let toggle = matches!(cmd.name, "spec" | "spectate")
            && cmd.args.is_empty()
            && (r.watching() || pending);
        if toggle || matches!(cmd.args, "off" | "none" | "stop") {
            if r.watching() {
                r.back();
            }
            r.ghosts = [None, None];
            r.notice(format_args!("Ghosts off"));
            return Ok(());
        }
        if watching {
            let world = match cmd.args {
                "" | "wr" | "1" => true,
                "pr" | "pb" => false,
                _ => bail!("!spec wr / pr / off"),
            };
            r.pending_replay = Some(Box::new(Pending::Spectate {
                world,
                load: self.load(s, r, world)?,
            }));
        } else {
            let jobs = match cmd.args {
                "" | "wr" => [Some(self.load(s, r, true)?), None],
                "pr" | "pb" => [None, Some(self.load(s, r, false)?)],
                "both" => [Some(self.load(s, r, true)?), Some(self.load(s, r, false)?)],
                _ => bail!("!ghost wr / pr / both / off"),
            };
            r.pending_replay = Some(Box::new(Pending::Follow(jobs)));
        }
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
        if let Err(e) = self.poll(s, r) {
            r.notice(format_args!("Replay unavailable  •  {e}"))
        }
        for bot in r.ghosts.iter_mut().flatten() {
            bot.advance(r.clock, r.timer.main.phase)?;
            bot.sync_view(s.map)?;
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
