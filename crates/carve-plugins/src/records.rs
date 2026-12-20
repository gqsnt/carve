use super::*;
use carve_sim::game::{Comparison, Delta, Gate};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Lines {
    personal: Option<Arc<[Split]>>,
    world: Option<Arc<[Split]>>,
}

impl Runner {
    fn line(db: &dyn BoardReader, id: carve_db::RecordId) -> Result<Option<Arc<[Split]>>> {
        let splits = db.splits(id)?;
        Ok((!splits.is_empty()).then(|| Arc::from(splits)))
    }

    fn record_identity(&mut self, wr: Option<&Record>) {
        self.card.wr_ns = wr.map(|r| r.run.elapsed_ns);
        self.card.historical =
            wr.is_some_and(|r| r.provenance == carve_db::Provenance::LegacyImported);
        self.card.holder = wr.and_then(|r| ArrayString::from(&r.name).ok());
    }

    /// Read by both the local HUD and the change-only reliable publisher.
    /// No board queries are made by either presentation path.
    pub fn context(&self) -> CourseSummary {
        let mut card = self.card;
        card.track = self.board.track;
        card.style = self.board.style;
        // A live WR can arrive ahead of the board publication that
        // identifies its holder. Never carry the old badge across that gap.
        if card.wr_ns != self.wr_ns {
            card.holder = None;
            card.historical = false;
            card.wr_ns = self.wr_ns;
        }
        card.pb_ns = self.pr_ns;
        card.invalid_prespeed = self.timer.main.invalid_prespeed;
        if self.phase() != Phase::Finished {
            card.finish = None;
            card.rank_gain = None;
        }
        card
    }
    pub(super) fn card_stage(&self) -> u16 {
        if self.timer.stages > 1 {
            self.timer.stage
        } else {
            0
        }
    }
    pub(super) fn stage_ranks(&mut self, s: &Services<'_>) -> Result<()> {
        let stage = self.card_stage();
        self.card.stage = stage;
        self.card.stage_wr_ns = None;
        self.card.stage_pb_ns = None;
        if stage != 0 {
            let Some(course) = self.active_course() else {
                return Ok(());
            };
            let board = Board {
                stage,
                rules: course.board_rules(s.setup().mode, stage, self.board.style),
                ..self.board
            };
            (self.card.stage_wr_ns, self.card.stage_pb_ns) = s.db().stage_times(board, self.id)?;
        }
        Ok(())
    }
    pub(super) fn ranks(&mut self, s: &Services<'_>) -> Result<()> {
        let db = s.db();
        let wr = db.best(self.board, None)?;
        let ranking = db.rank(self.board, self.id)?;
        self.card.tier = db.tier(self.board.map)?.and_then(|t| t.tier);
        self.record_identity(wr.as_ref());
        self.card.rank = ranking.personal.as_ref().and_then(|(place, _)| {
            Some(((*place).try_into().ok()?, ranking.total.try_into().ok()?))
        });
        if self.phase() == Phase::Finished {
            self.card.rank_gain = self
                .card
                .rank
                .and_then(|rank| completion::gain(self.launch_rank, rank));
        }
        let pr = ranking.personal.map(|(_, r)| r);
        if let (Some(record), Some(rank)) = (&pr, self.card.rank) {
            self.results.rank(record.id, rank);
        }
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
        self.stage_ranks(s)
    }
}

/// Immutable, shared checkpoint line for runners on this exact board.
/// A section may finish and get rearmed within a single movement.
pub struct WorldRecord {
    pub run: Run,
    pub(super) splits: Option<Arc<[Split]>>,
}

impl WorldRecord {
    pub(super) fn new(run: Run, splits: &[Split]) -> Self {
        Self {
            run,
            splits: (!splits.is_empty()).then(|| Arc::from(splits)),
        }
    }

    pub(super) fn apply_personal(&self, runner: &mut Runner) {
        if runner.board == self.run.board
            && runner.id == self.run.player
            && runner.pr_ns.is_none_or(|t| t >= self.run.elapsed_ns)
        {
            runner.pr_ns = Some(self.run.elapsed_ns);
            runner.lines.personal.clone_from(&self.splits);
        }
    }

    pub fn apply(&self, runner: &mut Runner) {
        if runner.board == self.run.board && runner.wr_ns.is_none_or(|t| t >= self.run.elapsed_ns) {
            runner.wr_ns = Some(self.run.elapsed_ns);
            runner.lines.world.clone_from(&self.splits);
            self.apply_personal(runner);
        }
    }
}

fn delta(ns: u64, speed: u32, base: u64, previous: Option<u32>) -> Delta {
    // Subtract the same millisecond readings shown on the two clocks.
    // The rank comparison still uses the original nanoseconds.
    let ms = i128::from(ns / 1_000_000) - i128::from(base / 1_000_000);
    Delta {
        millis: ms.clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32,
        speed: previous.map(|v| {
            (i64::from(speed) - i64::from(v)).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
        }),
    }
}

#[test]
fn deltas_match_the_displayed_times_in_both_directions() {
    let a = 315_716_999;
    let b = 341_333_333;
    assert_eq!(Time(a).to_string(), "0:00.315");
    assert_eq!(Time(b).to_string(), "0:00.341");
    assert_eq!(delta(b, 0, a, None).millis, 26);
    assert_eq!(delta(a, 0, b, None).millis, -26);
    assert_eq!(delta(a, 0, a, None).millis, 0);
    assert_eq!(delta(u64::MAX, 0, 0, None).millis, i32::MAX);
}

pub(super) fn compare(split: Split, lines: &Lines) -> Comparison {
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

pub(super) fn status(outcome: Outcome) -> &'static str {
    if outcome.world_record {
        "New WR"
    } else if outcome.saved.is_some() {
        "New PR"
    } else {
        "Finish"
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
    if result.saved.is_some() && !result.world_record {
        r.lines.personal =
            (!r.timer.main.splits.is_empty()).then(|| Arc::from(r.timer.main.splits.as_slice()));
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
    let mut msg = PluginNotice::default();
    for (i, rec) in rows.iter().enumerate() {
        if i != 0 {
            msg.write_str("   ")?;
        }
        write!(
            msg,
            "#{} {} {}{}",
            offset + i + 1,
            rec.name.chars().take(14).collect::<String>(),
            Time(rec.run.elapsed_ns),
            rec.provenance.badge()
        )?;
    }
    r.notice(format_args!("{}", msg.text));
    Ok(())
}

pub(super) struct PersonalBests;

fn plural(count: u32) -> &'static str {
    if count == 1 { "" } else { "s" }
}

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

impl Plugin for PersonalBests {
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        match cmd.action {
            Action::WorldRecord | Action::PersonalBest => {
                let stage = if cmd.args.is_empty() {
                    r.board.stage
                } else {
                    cmd.args
                        .parse::<u16>()
                        .context("!wr or !pr [stage number]")?
                };
                let board = Board {
                    stage,
                    rules: s
                        .course(r.track)?
                        .board_rules(s.setup().mode, stage, r.board.style),
                    ..r.board
                };
                let world = cmd.action == Action::WorldRecord;
                let title = if world { "WR" } else { "PR" };
                let record = s.db().best(board, (!world).then_some(r.id))?;
                if board == r.board {
                    let time = record.as_ref().map(|b| b.run.elapsed_ns);
                    if world {
                        r.record_identity(record.as_ref());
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
                        "{title}{context}  {}  •  {}{}  •  {} jump{}  {} strafe{}  {}.{:02}% sync",
                        Time(run.elapsed_ns),
                        record.name,
                        record.provenance.badge(),
                        run.jumps,
                        plural(run.jumps),
                        run.strafes,
                        plural(run.strafes),
                        run.sync / 100,
                        run.sync % 100
                    ));
                } else {
                    r.notice(format_args!("No {title} on this course yet"));
                }
            }
            Action::Top => leaders(s, r, cmd.args)?,
            Action::Rank => {
                let board = r.board();
                let rank = s.db().rank(board, r.id)?;
                if let Some((place, rec)) = rank.personal {
                    r.notice(format_args!(
                        "Rank #{place}/{}  •  {}{}  •  {}",
                        rank.total,
                        rec.name,
                        rec.provenance.badge(),
                        Time(rec.run.elapsed_ns)
                    ));
                } else {
                    r.notice(format_args!(
                        "Unranked  •  {} finishers on this board",
                        rank.total
                    ));
                }
            }
            Action::MapsLeft => {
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
            Event::Start => {
                r.card.finish = None;
                r.card.rank_gain = None;
            }
            Event::Split(split) => {
                r.timer.comparison = Some(compare(split, &r.lines));
                r.notify(
                    Tone::Split,
                    format_args!(
                        "{:?} {}  •  {}",
                        split.kind,
                        split.number,
                        Time(split.elapsed_ns)
                    ),
                );
            }
            Event::Unranked(run) => {
                r.timer.comparison = Some(Comparison {
                    gate: Gate::Finish,
                    speed: run.finish_speed.unwrap_or_default(),
                    personal: None,
                    world: None,
                });
                r.notify(
                    Tone::Finish,
                    format_args!("Finish  •  {}  •  unranked", Time(run.elapsed_ns)),
                );
            }
            Event::Complete(run, result) => {
                let status = status(result);
                if run.board == r.board {
                    r.results.confirm(result);
                    finish(r, run, result);
                    if !s.shared.db.live()
                        || s.shared.db.durability() == carve_db::Durability::Volatile
                    {
                        r.ranks(s)?;
                    }
                    let mut course = ArrayString::<24>::new();
                    if run.board.stage > 0 {
                        write!(course, "Stage {}", run.board.stage)?;
                    } else if run.board.track == 0 {
                        course.push_str("Main");
                    } else {
                        write!(course, "Bonus {}", run.board.track)?;
                    }
                    let tone = if result.world_record {
                        Tone::WR
                    } else if result.saved.is_some() {
                        Tone::PB
                    } else {
                        Tone::Finish
                    };
                    s.announce(
                        crate::Topic::Records,
                        tone,
                        Some(r.id),
                        format_args!(
                            "{status}  •  {}  {}  •  {course} / {}  •  {} jump{}",
                            r.name,
                            Time(run.elapsed_ns),
                            run.board.style.label(),
                            run.jumps,
                            plural(run.jumps)
                        ),
                    );
                    r.notify(
                        tone,
                        format_args!(
                            "{status}  •  {}  •  {} jump{}  {} strafe{}  {}.{:02}% sync",
                            Time(run.elapsed_ns),
                            run.jumps,
                            plural(run.jumps),
                            run.strafes,
                            plural(run.strafes),
                            run.sync / 100,
                            run.sync % 100
                        ),
                    );
                } else {
                    r.notify(
                        Tone::Split,
                        format_args!(
                            "Stage {}  •  {status}  {}",
                            run.board.stage,
                            Time(run.elapsed_ns)
                        ),
                    );
                }
            }
            _ => {}
        }
        Ok(())
    }
}
