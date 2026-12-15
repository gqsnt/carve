use super::*;

pub(super) struct PersonalBests;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Time(pub u64);

impl fmt::Display for Time {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ms = self.0 / 1_000_000;
        write!(
            out,
            "{}:{:02}.{:03}",
            ms / 60_000,
            ms / 1000 % 60,
            ms % 1000
        )
    }
}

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
    let started = if r.timer.phase == Phase::Running {
        r.clock
            .saturating_sub(r.timer.elapsed / (s.physics().rate.interval().as_nanos() as u64))
    } else {
        r.clock
    };
    Ok(GhostBot {
        record,
        replay,
        pose,
        world,
        cursor: 0,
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
            }
            self.pose = frame;
            self.cursor = next;
        }
        Ok(())
    }
}

impl Plugin for PersonalBests {
    fn commands(&self) -> &'static [&'static str] {
        &["wr", "pr", "pb", "mapsleft"]
    }
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        match cmd.name {
            "wr" | "pr" | "pb" => {
                let stage = if cmd.args.is_empty() {
                    0
                } else {
                    cmd.args
                        .parse::<u16>()
                        .context("!wr or !pr [stage number]")?
                };
                let board = Board { stage, ..r.board };
                let world = cmd.name == "wr";
                let title = if world { "WR" } else { "PR" };
                let record = s.db().best(board, (!world).then_some(r.id))?;
                if stage == 0 {
                    let time = record.as_ref().map(|b| b.run.elapsed_ns);
                    if world {
                        r.wr_ns = time;
                    } else {
                        r.pr_ns = time;
                    }
                }
                if let Some(record) = record {
                    let run = record.run;
                    let context = if stage == 0 {
                        String::new()
                    } else {
                        format!(" S{stage}")
                    };
                    r.notice(format_args!(
                        "{title}{context}  {}  •  {}  •  {} jumps  {} strafes  {}.{:02}% sync",
                        Time(run.elapsed_ns),
                        record.name,
                        run.jumps,
                        run.strafes,
                        run.sync / 100,
                        run.sync % 100
                    ));
                } else {
                    r.notice(format_args!("No {title} on this course yet"));
                }
            }
            "mapsleft" => {
                let left = s.db().maps_left(r.id, r.player.style, cmd.args)?;
                let names = left.preview.join(", ");
                r.notice(format_args!(
                    "{} / {} maps left   {}",
                    left.count, left.total, names
                ));
            }
            _ => bail!("unknown record command"),
        }
        Ok(())
    }

    fn on_event(&mut self, _: &mut Services<'_>, r: &mut Runner, event: Event) -> Result<()> {
        match event {
            Event::Split(split) => {
                r.notice(format_args!(
                    "{:?} {}  •  {}",
                    split.kind,
                    split.number,
                    Time(split.elapsed_ns)
                ));
            }
            Event::Complete(run, result) => {
                let status = if result.world_record {
                    "New WR"
                } else if result.saved.is_some() {
                    "New PR"
                } else {
                    "Finish"
                };
                if run.board.stage == 0 {
                    r.wr_ns = Some(
                        result
                            .previous_world_ns
                            .map_or(run.elapsed_ns, |v| v.min(run.elapsed_ns)),
                    );
                    r.pr_ns = Some(
                        result
                            .previous_personal_ns
                            .map_or(run.elapsed_ns, |v| v.min(run.elapsed_ns)),
                    );
                    r.notice(format_args!(
                        "{status}  •  {}  •  {} jumps  {} strafes  {}.{:02}% sync",
                        Time(run.elapsed_ns),
                        run.jumps,
                        run.strafes,
                        run.sync / 100,
                        run.sync % 100
                    ));
                } else {
                    r.notice(format_args!(
                        "Stage {}  •  {status}  {}",
                        run.board.stage,
                        Time(run.elapsed_ns)
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub(super) struct Replays;
impl Plugin for Replays {
    fn commands(&self) -> &'static [&'static str] {
        &["ghost", "bot"]
    }
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        match cmd.name {
            "ghost" | "bot" => {
                let (ghosts, message) = match cmd.args {
                    "" | "wr" => ([Some(load(s, r, true)?), None], "WR ghost"),
                    "pr" | "pb" => ([None, Some(load(s, r, false)?)], "PR ghost"),
                    "both" => (
                        [Some(load(s, r, true)?), Some(load(s, r, false)?)],
                        "WR and PR ghosts",
                    ),
                    "off" | "none" => ([None, None], "Ghosts off"),
                    _ => bail!("!ghost wr / pr / both / off"),
                };
                r.ghosts = ghosts;
                r.notice(format_args!("{message}"));
            }
            _ => bail!("unknown replay command"),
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
            bot.advance(r.clock, r.timer.phase)?;
        }
        Ok(())
    }

    fn on_event(&mut self, _: &mut Services<'_>, r: &mut Runner, event: Event) -> Result<()> {
        if let Event::Start = event {
            for bot in r.ghosts.iter_mut().flatten() {
                bot.started = r.clock;
                bot.advance(r.clock, r.timer.phase)?;
            }
        }
        Ok(())
    }
}
