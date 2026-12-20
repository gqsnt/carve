//! Live adapter for the pure trial clock and its offline observer.
use super::*;
mod edit;
use carve_db::Zone;
use carve_sim::{Bounds, Vec3, game::Pose};
use trial::{TrialEdge, TrialEvents, TrialFrame, TrialState};

impl Runner {
    pub(super) fn just_finished(&self, id: u64) -> bool {
        self.phase() == Phase::Finished && self.pending_finish == Some(id)
    }

    /// Called only at the detached world's configured hard ceiling.
    /// No partial attempt is submitted as a finish.
    pub fn retire_attempt(&mut self) {
        if self.phase() == Phase::Running {
            self.timer.invalidate();
            self.notice(format_args!(
                "Overtime limit reached • returning to a live channel"
            ));
        }
    }
}

#[derive(Default)]
pub(super) struct Timing(Box<TrialEvents>);

impl Timing {
    fn advance(
        &mut self,
        s: &mut Services<'_>,
        r: &mut Runner,
        m: &Movement,
        events: &mut Events,
    ) -> Result<()> {
        let frame = TrialFrame {
            mode: s.setup().mode,
            cfg: s.physics(),
            course: r.active.track(r.track).context("missing active track")?,
            board: r.board,
            player_id: r.id,
            clock: r.clock,
            player: &r.player,
            map: s.map,
            io: &r.io,
            movement: m,
            starts_closed: s.shared.starts_closed,
        };
        r.timer.step(frame, &mut self.0)?;
        let mut over_limit = false;
        let mut completed = None;
        for i in 0..self.0.edges().len() {
            match self.0.edges()[i] {
                TrialEdge::Zone {
                    kind,
                    number,
                    entered,
                } => events.emit(Event::Zone {
                    kind,
                    number,
                    entered,
                })?,
                TrialEdge::PracticeStart => r.clear_result(),
                TrialEdge::PracticeFinish(elapsed, stats) => r.practice_finish(elapsed, stats),
                TrialEdge::Start => {
                    r.clear_result();
                    r.launch_rank = r.card.rank;
                    events.emit(Event::Start)?;
                }
                TrialEdge::Split(split) => events.emit(Event::Split(split))?,
                TrialEdge::Finish(index) => {
                    let (run, splits, replay) = self.0.take(index);
                    let main = run.board == r.board;
                    if main {
                        r.complete(run);
                    }
                    // Stage edges inside a main attempt must never replace its finish.
                    if main && let Some(data) = replay.as_deref() {
                        completed = Some(ReplayLoad::personal(run, &r.name, splits, data));
                    }
                    let Some(rules) = r
                        .competition
                        .eligible(r.id, run.board.style)
                        .filter(|_| !r.repeat.is_some_and(|v| v.drill))
                    else {
                        if main {
                            events.emit(Event::Unranked(run))?;
                        }
                        continue;
                    };
                    if run.ticks > rules.max_ticks || r.inputs.count() > rules.max_ticks {
                        // A stage and the main course can finish in one sweep.
                        over_limit = true;
                        continue;
                    }
                    events.eligible += 1;
                    let course = r.active.track(r.track).context("missing active track")?;
                    let manifest = cin::VerificationManifest::new(
                        s.physics(),
                        s.setup().mode,
                        r.board.stage,
                        course,
                        &r.player,
                        &r.io,
                    )?;
                    let inputs = r.inputs.seal(&manifest, course, run, splits)?;
                    let attempt = rules.submission(
                        s.shared.playback_map.as_ref(),
                        run,
                        splits,
                        replay,
                        inputs,
                    )?;
                    if let Some(writer) = &mut events.writer {
                        let id = writer.enqueue(attempt, main, events.clock)?;
                        if main {
                            r.pending_finish = Some(id);
                        }
                    } else {
                        ensure!(
                            rules.proof.wr == WrVerification::Local,
                            "ranked record worker unavailable"
                        );
                        let outcome = s.save_local(&attempt)?;
                        if outcome.world_record {
                            let record = WorldRecord::new(run, splits);
                            events
                                .worlds
                                .try_push(record)
                                .map_err(|_| anyhow::anyhow!("too many simultaneous records"))?;
                        }
                        events.emit(Event::Complete(run, outcome))?;
                    }
                }
            }
        }
        if let Some(tape) = completed {
            r.finished_replay(tape, s.name());
        }
        if over_limit {
            r.notify(
                Tone::Error,
                format_args!("Ranked tick limit exceeded • time not saved"),
            );
        }
        Ok(())
    }
}

impl Plugin for Timing {
    fn on_move(
        &mut self,
        s: &mut Services<'_>,
        r: &mut Runner,
        m: &Movement,
        events: &mut Events,
    ) -> Result<()> {
        if r.watching() {
            return Ok(());
        }
        let prior = r.phase();
        if let Err(e) = self.advance(s, r, m, events) {
            r.timer.invalidate();
            return Err(e);
        }
        if events.pending.iter().any(|e| matches!(e, Event::Start))
            || (r.phase() == Phase::Ready
                && matches!(prior, Phase::Running | Phase::Finished | Phase::Invalid))
        {
            r.change_attempt();
        }
        if r.phase() == Phase::Practice && prior != Phase::Practice {
            r.stance = Stance::Practice;
            r.clear_result();
            r.timer_tone = None;
            r.inputs.clear();
        }
        Ok(())
    }

    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        if cmd.action == Action::Zones || cmd.args.is_empty() {
            let course = s.course(r.track)?;
            r.notice(format_args!(
                "{:?} zones • {} volume{} • {} stage{} • {}{}",
                s.courses().source,
                course.zones.len(),
                if course.zones.len() == 1 { "" } else { "s" },
                course.stages + 1,
                if course.stages == 0 { "" } else { "s" },
                if course.complete {
                    "timed"
                } else {
                    "incomplete"
                },
                if r.editor {
                    "  |  !zone start / end / cp N / stage N / new / select"
                } else {
                    ""
                },
            ));
            return Ok(());
        }
        ensure!(!r.watching(), "Leave replay with !spec or !r");
        ensure!(!s.shared.scratch, "Scratch storage is read-only");
        ensure!(r.editor, "only authorized course editors can place zones");
        edit::apply(s, r, cmd.args)
    }
}

/// Replay the same trial transitions without a scoreboard or capture.
pub struct Observation<'a> {
    cfg: Physics,
    mode: Mode,
    board: Board,
    course: &'a Course,
    timer: TrialState,
    clock: u64,
    events: Box<TrialEvents>,
}

impl<'a> Observation<'a> {
    pub fn new(course: &'a Course, mode: Mode, cfg: Physics, p: &Player) -> Result<Self> {
        Self::at(course, mode, cfg, p, 0)
    }
    fn at(course: &'a Course, mode: Mode, cfg: Physics, p: &Player, stage: u16) -> Result<Self> {
        let board = Board {
            map: MapId(0),
            track: course.track,
            style: p.style,
            stage,
            sim_version: cfg.sim_version(),
            content: Default::default(),
            rules: course.board_rules(mode, stage, p.style),
        };
        let mut timer = TrialState::new(cfg, false);
        timer.reset(course, cfg, p, stage)?;
        Ok(Self {
            cfg,
            mode,
            board,
            course,
            timer,
            clock: 0,
            events: Box::default(),
        })
    }

    fn step(
        &mut self,
        map: &Map,
        p: &Player,
        io: &MapState,
        movement: &Movement,
        player_id: PlayerId,
    ) -> Result<()> {
        self.clock += 1;
        self.timer.step(
            TrialFrame {
                mode: self.mode,
                cfg: self.cfg,
                course: self.course,
                board: self.board,
                player_id,
                clock: self.clock,
                player: p,
                map,
                io,
                movement,
                starts_closed: false,
            },
            &mut self.events,
        )
    }

    /// Observe one simulated tick and surface the exact full-run finish, if any.
    pub fn advance(
        &mut self,
        map: &Map,
        p: &Player,
        io: &MapState,
        movement: &Movement,
    ) -> Result<Option<u64>> {
        self.board.content = map.collision.content;
        self.step(map, p, io, movement, PlayerId::LOCAL)?;
        Ok(self
            .events
            .finishes()
            .find_map(|(f, _)| (f.run.board == self.board).then_some(f.run.elapsed_ns)))
    }
}

pub(super) struct Verifier<'a> {
    expected: Run,
    observation: Observation<'a>,
}
impl<'a> Verifier<'a> {
    pub(super) fn new(
        course: &'a Course,
        m: &cin::VerificationManifest,
        expected: Run,
        p: &Player,
    ) -> Result<Self> {
        let mut observation = Observation::at(course, m.mode, m.physics, p, m.entry_stage)?;
        observation.board.content = expected.board.content;
        observation.board.map = expected.board.map;
        Ok(Self {
            expected,
            observation,
        })
    }

    pub(super) fn observe(
        &mut self,
        map: &Map,
        p: &Player,
        io: &MapState,
        movement: &Movement,
        last: bool,
        expected_splits: &[Split],
    ) -> Result<()> {
        let observer = &mut self.observation;
        observer.step(map, p, io, movement, self.expected.player)?;
        let mut found = false;
        for (fact, splits) in observer.events.finishes() {
            carve_db::validate_attempt(&fact.run, splits, None)?;
            // Other stages can legitimately finish earlier or on the same
            // command. Only the proof's own board must finish exactly once.
            if fact.run.board != self.expected.board {
                continue;
            }
            ensure!(
                last && !found,
                "finish before last command or repeated finish"
            );
            ensure!(
                fact.run == self.expected,
                "finish mismatch at command {}: got {:?}, expected {:?}",
                observer.clock,
                fact.run,
                self.expected
            );
            ensure!(splits == expected_splits, "split mismatch");
            found = true;
        }
        ensure!(!last || found, "did not finish on the recorded command");
        Ok(())
    }
}
