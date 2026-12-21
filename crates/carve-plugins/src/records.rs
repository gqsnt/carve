use super::*;
use carve_sim::game::{Comparison, Delta, Gate};
use std::sync::Arc;

use carve_db::{Provenance, RecordId, Revisions};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Lines {
    personal: Option<Arc<[Split]>>,
    personal_id: Option<RecordId>,
    world: Option<Arc<[Split]>>,
    leader: Leader,
}

#[derive(Default)]
enum Leader {
    #[default]
    Vacant,
    // A durable result can precede its named projection. No previous
    // holder or provenance may be displayed during that interval.
    Pending(u64),
    Published {
        ns: u64,
        account: PlayerId,
        name: Option<ArrayString<48>>,
        historical: bool,
    },
}
impl Leader {
    fn published(ns: u64, account: PlayerId, name: &str, provenance: Provenance) -> Self {
        Self::Published {
            ns,
            account,
            name: ArrayString::from(name).ok(),
            historical: provenance == Provenance::LegacyImported,
        }
    }
}

struct CachedLine {
    id: RecordId,
    // Missing splits are a cached result too.
    splits: Option<Arc<[Split]>>,
}

#[derive(Default)]
pub(super) struct WorldLines(HashMap<Board, CachedLine>);
impl WorldLines {
    fn get(
        &mut self,
        db: &dyn BoardReader,
        board: Board,
        id: RecordId,
    ) -> Result<Option<Arc<[Split]>>> {
        if let Some(line) = self.0.get(&board).filter(|line| line.id == id) {
            return Ok(line.splits.clone());
        }
        let splits = db.shared_splits(id)?;
        self.0.insert(
            board,
            CachedLine {
                id,
                splits: splits.clone(),
            },
        );
        Ok(splits)
    }
}

impl Runner {
    pub fn wr_ns(&self) -> Option<u64> {
        match self.standing.lines.leader {
            Leader::Vacant => None,
            Leader::Pending(ns) | Leader::Published { ns, .. } => Some(ns),
        }
    }

    fn pending_wr(&mut self, ns: u64) {
        if self.wr_ns().is_none_or(|old| ns < old) {
            self.standing.lines.leader = Leader::Pending(ns);
        }
    }
    /// Read by both the local HUD and the change-only reliable publisher.
    /// No board queries are made by either presentation path.
    pub fn context(&self) -> CourseSummary {
        let mut card = self.standing.card;
        card.track = self.core.board.track;
        card.style = self.core.board.style;
        card.wr_ns = self.wr_ns();
        (card.holder, card.historical) = match self.standing.lines.leader {
            Leader::Published {
                name, historical, ..
            } => (name, historical),
            Leader::Pending(_) | Leader::Vacant => (None, false),
        };
        card.pb_ns = self.standing.pr_ns;
        card.invalid_prespeed = self.core.timer.main.invalid_prespeed;
        if self.phase() != Phase::Finished {
            card.finish = None;
            card.rank_gain = None;
        }
        card
    }
    pub(super) fn card_stage(&self) -> u16 {
        if self.core.timer.stages > 1 {
            self.core.timer.stage
        } else {
            0
        }
    }
    fn stage_board(&self, mode: Mode) -> Option<Board> {
        let stage = self.card_stage();
        if stage == 0 {
            return None;
        }
        Some(Board {
            stage,
            rules: self
                .active_course()?
                .board_rules(mode, stage, self.core.board.style),
            ..self.core.board
        })
    }

    pub(super) fn stage_ranks(&mut self, s: &Services<'_>) -> Result<()> {
        self.standing.card.stage = self.card_stage();
        (
            self.standing.card.stage_wr_ns,
            self.standing.card.stage_pb_ns,
        ) = match self.stage_board(s.setup().mode) {
            Some(board) => s.db().stage_times(board, self.id)?,
            None => (None, None),
        };
        Ok(())
    }

    pub(super) fn ranks(&mut self, s: &mut Services<'_>) -> Result<()> {
        let db = s.shared.db.as_ref();
        let ranking = db.board_standing(self.core.board, self.id)?;
        let tier = db.tier_value(self.core.board.map)?;
        let mut lines = Lines::default();
        let mut world_id = None;
        if let Some(wr) = ranking.world {
            lines.leader = Leader::published(wr.ns, wr.player, &wr.name, wr.provenance);
            lines.world = s.shared.world_lines.get(db, self.core.board, wr.id)?;
            world_id = Some(wr.id);
        } else {
            s.shared.world_lines.0.remove(&self.core.board);
        }
        let mut rank = None;
        if let Some((place, id, _)) = ranking.personal {
            rank = Some((place.try_into()?, ranking.total.try_into()?));
            lines.personal_id = Some(id);
            lines.personal = if world_id == Some(id) {
                lines.world.clone()
            } else if self.standing.lines.personal_id == Some(id) {
                self.standing.lines.personal.clone()
            } else {
                db.shared_splits(id)?
            };
        }
        self.standing.card.tier = tier;
        self.standing.card.rank = rank;
        if self.phase() == Phase::Finished {
            self.standing.card.rank_gain =
                rank.and_then(|rank| completion::gain(self.standing.launch_rank, rank));
        }
        if let (Some(id), Some(rank)) = (lines.personal_id, rank) {
            self.standing.results.rank(id, rank);
        }
        self.standing.pr_ns = ranking.personal.map(|(_, _, ns)| ns);
        self.standing.lines = lines;
        self.stage_ranks(s)
    }
}

impl Host {
    /// A PB changes every place on the board. A stage or tier publication
    /// alone doesn't require reading the main board or either split line.
    pub fn refresh_changed(
        &mut self,
        map: &Map,
        runner: &mut Runner,
        changed: &Revisions,
    ) -> Result<()> {
        let main = changed.board(runner.core.board);
        if main
            || runner
                .watched_replay()
                .is_some_and(|b| changed.board(b.record.run.board))
            || (0..COMPARISONS).any(|i| {
                runner
                    .comparison(i)
                    .is_some_and(|b| changed.board(b.record.run.board))
            })
        {
            runner.refresh_replays(self.boards());
        }
        let mut services = Services {
            map,
            shared: &mut self.shared,
        };
        if main
            || changed.account(runner.id)
            || matches!(runner.standing.lines.leader, Leader::Published { account, .. } if changed.account(account))
        {
            return runner.ranks(&mut services);
        }
        if changed.tier() {
            runner.standing.card.tier = services.db().tier_value(runner.core.board.map)?;
        }
        if runner
            .stage_board(services.setup().mode)
            .is_some_and(|b| changed.board(b))
        {
            runner.stage_ranks(&services)?;
        }
        Ok(())
    }
}

/// Immutable, shared checkpoint line for runners on this exact board.
/// A section may finish and get rearmed within a single movement.
pub struct WorldRecord {
    pub run: Run,
    pub(super) splits: Option<Arc<[Split]>>,
}

impl WorldRecord {
    pub fn new(run: Run, splits: &[Split]) -> Self {
        Self {
            run,
            splits: (!splits.is_empty()).then(|| Arc::from(splits)),
        }
    }

    pub(super) fn apply_personal(&self, runner: &mut Runner) {
        if runner.core.board == self.run.board
            && runner.id == self.run.player
            && runner
                .standing
                .pr_ns
                .is_none_or(|t| t >= self.run.elapsed_ns)
        {
            if runner.standing.pr_ns != Some(self.run.elapsed_ns) {
                runner.standing.lines.personal_id = None;
            }
            runner.standing.pr_ns = Some(self.run.elapsed_ns);
            runner.standing.lines.personal.clone_from(&self.splits);
        }
    }

    pub fn apply(&self, runner: &mut Runner) {
        if runner.core.board == self.run.board
            && runner.wr_ns().is_none_or(|t| t >= self.run.elapsed_ns)
        {
            runner.pending_wr(self.run.elapsed_ns);
            runner.standing.lines.world.clone_from(&self.splits);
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

fn split_delta(split: &Split, other: &Split) -> Delta {
    delta(
        split.elapsed_ns,
        split.speed.unwrap_or_default(),
        other.elapsed_ns,
        split.speed.and(other.speed),
    )
}

#[test]
fn legacy_splits_without_a_speed_have_only_time() {
    let a = Split {
        kind: ZoneKind::Stage,
        number: 2,
        tick: 40,
        elapsed_ns: 600_000_000,
        speed: None,
    };
    let b = Split {
        elapsed_ns: 684_000_000,
        speed: Some(12600),
        ..a
    };
    assert_eq!(
        split_delta(&a, &b),
        Delta {
            millis: -84,
            speed: None
        }
    );
    assert_eq!(
        split_delta(&b, &a),
        Delta {
            millis: 84,
            speed: None
        }
    );
    assert_eq!(
        split_delta(&b, &b),
        Delta {
            millis: 0,
            speed: Some(0)
        }
    );
}

impl Runner {
    /// Only one extra race ghost can be labelled Target unambiguously.
    /// The matching split is at the same ordinal on this exact board.
    pub fn race_split(&self) -> Option<Delta> {
        let (board, count, split) = if let Some(view) = self.watched_replay() {
            let line = view.progress();
            (view.record.run.board, line.len(), &line.last()?.1)
        } else {
            let line = &self.core.timer.main.splits;
            (self.board(), line.len(), line.last()?)
        };
        let mut targets = (0..COMPARISONS)
            .filter_map(|i| self.comparison(i))
            .filter(|g| {
                g.record.run.board == board
                    && !matches!(g.target, ReplayTarget::Wr | ReplayTarget::Pr)
            });
        let other = &targets.next()?.timeline.get(count - 1)?.1;
        if targets.next().is_some() || split.kind != other.kind || split.number != other.number {
            return None;
        }
        Some(split_delta(split, other))
    }
}

pub(super) fn compare(split: Split, lines: &Lines) -> Comparison {
    let speed = split.speed.unwrap_or_default();
    let against = |record: &Option<Arc<[Split]>>| {
        let other = record
            .as_ref()?
            .iter()
            .find(|other| other.kind == split.kind && other.number == split.number)?;
        Some(split_delta(&split, other))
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
    r.core.timer.comparison = Some(Comparison {
        gate: Gate::Finish,
        speed,
        personal: result
            .previous_personal_ns
            .map(|t| delta(run.elapsed_ns, speed, t, result.previous_personal_speed)),
        world: result
            .previous_world_ns
            .map(|t| delta(run.elapsed_ns, speed, t, result.previous_world_speed)),
    });
    r.pending_wr(
        result
            .previous_world_ns
            .map_or(run.elapsed_ns, |v| v.min(run.elapsed_ns)),
    );
    r.standing.pr_ns = Some(
        result
            .previous_personal_ns
            .map_or(run.elapsed_ns, |v| v.min(run.elapsed_ns)),
    );
    if result.saved.is_some() && !result.world_record {
        r.standing.lines.personal_id = None;
        r.standing.lines.personal = (!r.core.timer.main.splits.is_empty())
            .then(|| Arc::from(r.core.timer.main.splits.as_slice()));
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

impl PersonalBests {
    pub(super) fn on_command(
        &mut self,
        s: &mut Services<'_>,
        r: &mut Runner,
        cmd: Command<'_>,
    ) -> Result<()> {
        match cmd.action {
            Action::WorldRecord | Action::PersonalBest => {
                let stage = if cmd.args.is_empty() {
                    r.core.board.stage
                } else {
                    cmd.args
                        .parse::<u16>()
                        .context("!wr or !pr [stage number]")?
                };
                let board = Board {
                    stage,
                    rules: s.course(r.core.track)?.board_rules(
                        s.setup().mode,
                        stage,
                        r.core.board.style,
                    ),
                    ..r.core.board
                };
                let world = cmd.action == Action::WorldRecord;
                let title = if world { "WR" } else { "PR" };
                let record = s.db().best(board, (!world).then_some(r.id))?;
                if board == r.core.board {
                    let time = record.as_ref().map(|b| b.run.elapsed_ns);
                    if world {
                        r.standing.lines.leader = record.as_ref().map_or(Leader::Vacant, |b| {
                            Leader::published(b.run.elapsed_ns, b.run.player, &b.name, b.provenance)
                        });
                    } else {
                        r.standing.pr_ns = time;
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
                r.standing.card.finish = None;
                r.standing.card.rank_gain = None;
            }
            Event::Split(split) => {
                r.core.timer.comparison = Some(compare(split, &r.standing.lines));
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
                r.core.timer.comparison = Some(Comparison {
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
                if run.board == r.core.board {
                    r.standing.results.confirm(result);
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

/// Local submissions and durable receipts use the same result and cue path.
pub(super) fn resolve(
    s: &mut Services<'_>,
    r: &mut Runner,
    event: Event,
) -> Result<Option<AudioCue>> {
    PersonalBests.on_event(s, r, event)?;
    Ok(event.cue(r).filter(|cue| cue.timer().is_some()))
}
