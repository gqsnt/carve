use super::*;

#[derive(Default)]
pub(super) struct Replays(ghost::Pool);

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

    fn seek(&mut self, clock: u64, args: &str) -> Result<()> {
        let last = self.record.run.ticks;
        let next = match args {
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
        self.pose = self.replay.frame(next).context("invalid ghost frame")?;
        self.started = clock.wrapping_sub(u64::from(next));
        self.cursor = next;
        self.cut = self.cut.wrapping_add(1);
        self.speed = 0;
        Ok(())
    }

    fn advance(&mut self, clock: u64, phase: Phase) -> Result<()> {
        let last = u64::from(self.replay.frames() - 1);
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
        &["ghost", "bot", "replay", "spec", "spectate", "seek"]
    }
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        if cmd.name == "seek" {
            let bot = r
                .watching
                .and_then(|i| r.ghosts.get_mut(i)?.as_mut())
                .context("Watch a replay with !spec first")?;
            bot.seek(r.clock, cmd.args)?;
            bot.sync_view(s.map)?;
            let time = Time(bot.elapsed());
            r.view_epoch = r.view_epoch.wrapping_add(1);
            r.notice(format_args!("Replay  •  {time}"));
            return Ok(());
        }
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
            bot.sync_view(s.map)?;
            let label = if world { "WR" } else { "PR" };
            r.notice(format_args!(
                "Watching {label}  •  {}  •  {}   |   !spec to leave",
                bot.record.name,
                Time(bot.record.run.elapsed_ns)
            ));
            bot.started = r.clock;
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
