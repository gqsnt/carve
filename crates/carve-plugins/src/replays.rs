use super::*;

fn load(s: &mut Services<'_>, r: &Runner, world: bool) -> Result<GhostBot> {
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
    let mut replay = Ghost::open(s.db().replay(record.id)?)?;
    ensure!(
        record.run.rate == replay.rate()
            && replay.rate() == s.physics().rate
            && record.run.ticks.checked_add(1) == Some(replay.frames()),
        "ghost metadata mismatch"
    );
    let pose = replay.frame(0).context("empty ghost")?;
    let started = if r.timer.main.phase == Phase::Running {
        r.clock
            .saturating_sub(r.timer.main.elapsed / (s.physics().rate.interval().as_nanos() as u64))
    } else {
        r.clock
    };
    Ok(GhostBot {
        record,
        replay,
        pose,
        world,
        cursor: 0,
        speed: 0,
        cut: 0,
        started,
    })
}

impl GhostBot {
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

pub(super) struct Replays;
impl Plugin for Replays {
    fn commands(&self) -> &'static [&'static str] {
        &["ghost", "bot", "replay", "spec", "spectate"]
    }
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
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
            let mut bot = load(s, r, world)?;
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
                "" | "wr" => ([Some(load(s, r, true)?), None], "WR ghost"),
                "pr" | "pb" => ([None, Some(load(s, r, false)?)], "PR ghost"),
                "both" => (
                    [Some(load(s, r, true)?), Some(load(s, r, false)?)],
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
        _: &mut Services<'_>,
        r: &mut Runner,
        _: &Movement,
        _: &mut Events,
    ) -> Result<()> {
        for bot in r.ghosts.iter_mut().flatten() {
            bot.advance(r.clock, r.timer.main.phase)?;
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
