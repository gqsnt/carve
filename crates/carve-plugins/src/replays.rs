use super::*;

#[derive(Default)]
pub(super) struct Replays(
    ghost::Pool,
    Vec<(carve_db::RecordId, std::sync::Weak<cin::Table>)>,
);

pub(super) struct Rivals {
    rows: Vec<Record>,
    since: u64,
    asked: bool,
}

pub(super) struct Playback {
    rate: u8,
    paused: bool,
    trainer: i16,
    inputs: Option<Box<cin::Cursor>>,
    wait_until: u64,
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
    fn load(&mut self, s: &mut Services<'_>, r: &Runner, world: bool) -> Result<GhostBot> {
        let record = s
            .db()
            .best(r.board, (!world).then_some(r.id))?
            .with_context(|| {
                if world {
                    "no world record"
                } else {
                    "no personal record"
                }
            })?;
        self.open(s, r, record, world)
    }
    fn open(
        &mut self,
        s: &mut Services<'_>,
        r: &Runner,
        record: Record,
        world: bool,
    ) -> Result<GhostBot> {
        let mut replay = self
            .0
            .acquire(record.id, s.map, || s.db().replay(record.id))?;
        ensure!(
            record.run.rate == replay.rate()
                && replay.rate() == s.physics().rate
                && record.run.ticks.checked_add(1) == Some(replay.frames()),
            "ghost metadata mismatch"
        );
        let splits = s.db().splits(record.id)?;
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
                    record.run.board.stage == 0 && stage < r.timer.stages,
                    "invalid replay stage"
                );
                stage += 1;
            }
            last = (split.tick, split.elapsed_ns);
            timeline.push((stage, split));
        }
        let pose = replay.frame(0).context("empty ghost")?;
        let started = if r.timer.main.phase == Phase::Running {
            r.clock.saturating_sub(
                r.timer.main.elapsed / (s.physics().rate.interval().as_nanos() as u64),
            )
        } else {
            r.clock
        };
        Ok(GhostBot {
            record,
            replay,
            preview: None,
            playback: None,
            rival: false,
            brush_key: 0,
            timeline: timeline.into_boxed_slice(),
            pose,
            world,
            cursor: 0,
            speed: 0,
            cut: 0,
            started,
        })
    }
}

impl Replays {
    fn inputs(&mut self, s: &mut Services<'_>, bot: &mut GhostBot, clock: u64, request: bool) {
        let Some(p) = bot.playback.as_mut() else {
            return;
        };
        if p.inputs.is_some() || p.wait_until < clock {
            return;
        }
        let id = bot.record.id;
        self.1.retain(|(_, table)| table.strong_count() > 0);
        if let Some(data) = self
            .1
            .iter()
            .find(|(k, _)| *k == id)
            .and_then(|(_, w)| w.upgrade())
        {
            p.inputs = Some(cin::Cursor::new(data));
        } else if let Some(bytes) = s.db().timeline(id, request) {
            p.wait_until = 0;
            if !bytes.is_empty()
                && let Ok(data) = cin::Table::build(s.map, bytes, bot.record.run)
            {
                self.1.push((id, std::sync::Arc::downgrade(&data)));
                p.inputs = Some(cin::Cursor::new(data));
            }
        }
    }

    fn poll_rival(&mut self, s: &mut Services<'_>, r: &mut Runner) -> Result<()> {
        let Some(mut pending) = r.pending_rival.take() else {
            return Ok(());
        };
        while let Some(record) = pending.rows.last() {
            if r.board != record.run.board {
                return Ok(());
            }
            match s.db().ghost_ready(record.id, !pending.asked)? {
                None if r.clock.wrapping_sub(pending.since) < 256 => {
                    pending.asked = true;
                    r.pending_rival = Some(pending);
                    return Ok(());
                }
                Some(true) if record.run.ticks > 0 => {
                    if let Ok(mut bot) = self.open(s, r, record.clone(), false) {
                        bot.rival = true;
                        r.notice(format_args!(
                            "Rival  •  {}  •  {}",
                            record.name,
                            Time(record.run.elapsed_ns)
                        ));
                        r.ghosts = [None, Some(bot)];
                        return Ok(());
                    }
                }
                _ => {}
            }
            pending.rows.pop();
            pending.asked = false;
            pending.since = r.clock;
        }
        r.notice(format_args!("No faster ghost within three ranks"));
        Ok(())
    }
}

impl GhostBot {
    fn sync_view(&mut self, map: &Map) -> Result<()> {
        if let Some(io) = &mut self.preview {
            self.replay.sync_brushes(map, io, &mut self.brush_key)?;
        }
        Ok(())
    }

    pub(super) fn progress(&self) -> Option<&(u16, Split)> {
        let n = self
            .timeline
            .partition_point(|(_, s)| s.tick <= self.cursor);
        self.timeline[..n].last()
    }

    pub(super) fn elapsed(&self) -> u64 {
        let run = self.record.run;
        if self.cursor == run.ticks {
            return run.elapsed_ns;
        }
        (u64::from(self.cursor) * run.rate.interval().as_nanos() as u64).min(run.elapsed_ns)
    }

    fn sample(&mut self, map: &Map, tick: u32, cut: bool) -> Result<()> {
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
            if let Some(cursor) = p.inputs.as_mut() {
                if let Ok((event, buttons)) = cursor.sample(map, tick) {
                    self.pose.buttons = buttons;
                    self.speed = (event.after * 100.).round() as u32;
                    p.trainer = carve_extensions::StrafeTrainer::readout(event)[0] as i16;
                    return Ok(());
                }
                p.inputs = None;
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
    fn seek(&mut self, map: &Map, args: &str) -> Result<()> {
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
        self.sample(map, next, true)
    }

    fn advance(&mut self, map: &Map, clock: u64, phase: Phase) -> Result<()> {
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
                self.sample(map, tick, cut)?;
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
                r.pending_rival = None;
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
                r.restart(s, r.track)?
            }
            r.pending_rival = Some(Box::new(Rivals {
                rows,
                since: r.clock,
                asked: false,
            }));
            return self.poll_rival(s, r);
        }
        if cmd.name == "seek" {
            let bot = r
                .watching
                .and_then(|i| r.ghosts.get_mut(i)?.as_mut())
                .context("Watch a replay with !spec first")?;
            bot.seek(s.map, cmd.args)?;
            bot.sync_view(s.map)?;
            let time = Time(bot.elapsed());
            r.view_epoch = r.view_epoch.wrapping_add(1);
            r.notice(format_args!("Replay  •  {time}"));
            return Ok(());
        }
        r.pending_rival = None;
        let watching = cmd.name != "ghost";
        let toggle = matches!(cmd.name, "spec" | "spectate") && cmd.args.is_empty() && r.watching();
        if toggle || matches!(cmd.args, "off" | "none" | "stop") {
            if r.watching() {
                r.restart(s, r.track)?;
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
            let mut bot = self.load(s, r, world)?;
            bot.preview = Some(Box::default());
            bot.playback = Some(Box::new(Playback {
                rate: 4,
                paused: false,
                trainer: 0,
                inputs: None,
                wait_until: r.clock.saturating_add(256),
            }));
            self.inputs(s, &mut bot, r.clock, true);
            bot.sample(s.map, 0, false)?;
            bot.sync_view(s.map)?;
            let label = if world { "WR" } else { "PR" };
            r.notice(format_args!(
                "Watching {label}  •  {}  •  {}   |   !spec to leave",
                bot.record.name,
                Time(bot.record.run.elapsed_ns)
            ));
            bot.started = 0;
            let index = usize::from(!world);
            r.ghosts = [None, None];
            r.ghosts[index] = Some(bot);
            r.watching = Some(index);
            r.timer.practice();
            r.view_epoch = r.view_epoch.wrapping_add(1);
        } else {
            let (ghosts, message) = match cmd.args {
                "" | "wr" => ([Some(self.load(s, r, true)?), None], "WR ghost"),
                "pr" | "pb" => ([None, Some(self.load(s, r, false)?)], "PR ghost"),
                "both" => (
                    [Some(self.load(s, r, true)?), Some(self.load(s, r, false)?)],
                    "WR and PR ghosts",
                ),
                _ => bail!("!ghost wr / pr / both / off"),
            };
            if r.watching() {
                r.restart(s, r.track)?;
            }
            r.ghosts = ghosts;
            r.notice(format_args!("{message}"));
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
        if let Err(e) = self.poll_rival(s, r) {
            r.notice(format_args!("Rival unavailable  •  {e}"))
        }
        for bot in r.ghosts.iter_mut().flatten() {
            self.inputs(s, bot, r.clock, false);
            bot.advance(s.map, r.clock, r.timer.main.phase)?;
            bot.sync_view(s.map)?;
        }
        Ok(())
    }

    fn on_event(&mut self, s: &mut Services<'_>, r: &mut Runner, event: Event) -> Result<()> {
        if let Event::Start = event {
            for bot in r.ghosts.iter_mut().flatten() {
                bot.started = r.clock;
                bot.advance(s.map, r.clock, r.timer.main.phase)?;
            }
        }
        Ok(())
    }
}
