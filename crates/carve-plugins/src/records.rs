use super::*;
use carve_sim::game::{Comparison, Delta, Gate};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Lines {
    personal: Option<Arc<[Split]>>,
    world: Option<Arc<[Split]>>,
}

impl Runner {
    fn line(db: &dyn Storage, id: carve_db::RecordId) -> Result<Option<Arc<[Split]>>> {
        let splits = db.splits(id)?;
        Ok((!splits.is_empty()).then(|| Arc::from(splits)))
    }

    pub(super) fn ranks(&mut self, db: &dyn Storage) -> Result<()> {
        let wr = db.best(self.board, None)?;
        let pr = db.best(self.board, Some(self.id))?;
        let world = if let Some(record) = &wr {
            Self::line(db, record.id)?
        } else {
            None
        };
        let personal = if wr.as_ref().map(|r| r.id) == pr.as_ref().map(|r| r.id) {
            world.clone()
        } else if let Some(record) = &pr {
            Self::line(db, record.id)?
        } else {
            None
        };
        self.wr_ns = wr.map(|r| r.run.elapsed_ns);
        self.pr_ns = pr.map(|r| r.run.elapsed_ns);
        self.lines = Lines { world, personal };
        Ok(())
    }

    pub fn world_splits(&self) -> Option<Arc<[Split]>> {
        self.lines.world.clone()
    }
    pub fn update_world(&mut self, time: u64, splits: Option<Arc<[Split]>>) {
        self.wr_ns = Some(time);
        self.lines.world = splits;
    }
}

fn delta(ns: u64, speed: u32, base: u64, previous: Option<u32>) -> Delta {
    let ms = (i128::from(ns) - i128::from(base)) / 1_000_000;
    Delta {
        millis: ms.clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32,
        speed: previous.map(|v| {
            (i64::from(speed) - i64::from(v)).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        }),
    }
}

fn compare(split: Split, lines: &Lines) -> Comparison {
    let speed = split.speed.unwrap_or_default();
    let against = |record: &Option<Arc<[Split]>>| {
        let other = record
            .as_ref()?
            .iter()
            .find(|other| other.kind == split.kind && other.number == split.number)?;
        Some(delta(
            split.elapsed_ns,
            speed,
            other.elapsed_ns,
            other.speed,
        ))
    };
    Comparison {
        gate: if split.kind == ZoneKind::Stage {
            Gate::Stage(split.number)
        } else {
            Gate::Checkpoint(split.number)
        },
        speed,
        personal: against(&lines.personal),
        world: against(&lines.world),
    }
}

fn finish(r: &mut Runner, run: Run, result: Outcome) {
    // The transaction captures the two previous records before replacement.
    let speed = run.finish_speed.unwrap_or_default();
    r.timer.comparison = Some(Comparison {
        gate: Gate::Finish,
        speed,
        personal: result
            .previous_personal_ns
            .map(|t| delta(run.elapsed_ns, speed, t, result.previous_personal_speed)),
        world: result
            .previous_world_ns
            .map(|t| delta(run.elapsed_ns, speed, t, result.previous_world_speed)),
    });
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
    if result.saved.is_some() {
        r.lines.personal =
            (!r.timer.splits.is_empty()).then(|| Arc::from(r.timer.splits.as_slice()));
        if result.world_record {
            r.lines.world.clone_from(&r.lines.personal);
        }
    }
}

fn leaders(s: &mut Services<'_>, r: &mut Runner, args: &str) -> Result<()> {
    let page = if args.is_empty() {
        1
    } else {
        args.parse::<u16>().context("!top [page]")?
    };
    ensure!(page > 0, "page numbers start at 1");
    let offset = usize::from(page - 1) * 4;
    let rows = s.db().top(r.board(), offset, 4)?;
    ensure!(!rows.is_empty(), "No times on this page");
    let mut msg = Notice::default();
    for (i, rec) in rows.iter().enumerate() {
        if i != 0 {
            msg.write_str("   ")?;
        }
        write!(
            msg,
            "#{} {} {}",
            offset + i + 1,
            rec.name.chars().take(14).collect::<String>(),
            Time(rec.run.elapsed_ns)
        )?;
    }
    r.notice(format_args!("{}", msg.text));
    Ok(())
}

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
        &["wr", "pr", "pb", "mapsleft", "top", "rank", "maptop"]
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
            "top" | "maptop" => leaders(s, r, cmd.args)?,
            "rank" => {
                let board = r.board();
                let rank = s.db().rank(board, r.id)?;
                if let Some((place, rec)) = rank.personal {
                    r.notice(format_args!(
                        "Rank #{place}/{}  •  {}  •  {}",
                        rank.total,
                        rec.name,
                        Time(rec.run.elapsed_ns)
                    ));
                } else {
                    r.notice(format_args!(
                        "Unranked  •  {} finishers on this board",
                        rank.total
                    ));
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

    fn on_event(&mut self, s: &mut Services<'_>, r: &mut Runner, event: Event) -> Result<()> {
        match event {
            Event::Split(split) => {
                r.timer.comparison = Some(compare(split, &r.lines));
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
                    finish(r, run, result);
                    let mut course = ArrayString::<24>::new();
                    if run.board.track == 0 {
                        course.push_str("Main");
                    } else {
                        write!(course, "Bonus {}", run.board.track)?;
                    }
                    s.announce(
                        Some(r.id),
                        format_args!(
                            "{status}  •  {}  {}  •  {course} / {}  •  {} jumps",
                            r.name,
                            Time(run.elapsed_ns),
                            run.board.style.label(),
                            run.jumps
                        ),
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
