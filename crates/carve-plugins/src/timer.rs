//! Live adapter for the pure trial clock and its offline observer.
use super::*;
mod edit;
use carve_db::Zone;
use carve_sim::{Bounds, Vec3, game::Pose};
use trial::{TrialEdge, TrialEvents, TrialFrame, TrialState};

impl Runner {
    pub(super) fn just_finished(&self, id: u64) -> bool {
        self.phase() == Phase::Finished && self.core.pending_finish == Some(id)
    }

    /// Called only at the detached world's configured hard ceiling.
    /// No partial attempt is submitted as a finish.
    pub fn retire_attempt(&mut self) {
        if self.phase() == Phase::Running {
            self.core.timer.invalidate();
            self.notice(format_args!(
                "Overtime limit reached • returning to a live channel"
            ));
        }
    }
}

#[derive(Default)]
pub(super) struct Timing {
    trial: Box<TrialEvents>,
    staged: Box<Submissions>,
}

// Each TrialEdge::Finish contributes at most one sealed submission. Reuse
// bounded scratch for the entire world, including simultaneous stage edges.
type Submissions = ArrayVec<carve_db::Submission, { trial::MAX_TICK_FINISHES }>;

#[must_use]
pub(super) struct Captured<'a> {
    events: &'a mut Events,
    staged: &'a mut Submissions,
}

#[must_use]
pub(super) struct Compared<'a> {
    captures: Captured<'a>,
    cue: Option<AudioCue>,
}

impl<'a> Captured<'a> {
    /// Compare *every* edge against the old lines before a local commit
    /// can replace either the PR or WR. This consumes the capture.
    pub(super) fn compare(self, s: &mut Services<'_>, r: &mut Runner) -> Result<Compared<'a>> {
        let mut cue = None;
        for &event in &self.events.pending {
            if let Some(edge) = records::resolve(s, r, event)? {
                edge.prefer(&mut cue);
            }
        }
        Ok(Compared {
            captures: self,
            cue,
        })
    }
}

impl Compared<'_> {
    pub(super) fn submit(self, s: &mut Services<'_>, r: &mut Runner) -> Result<Option<AudioCue>> {
        let Captured { events, staged } = self.captures;
        let mut cue = self.cue;
        for attempt in staged.drain(..) {
            let run = attempt.run;
            if let Some(writer) = &mut events.writer {
                let main = run.board == r.board();
                let id = writer.enqueue(attempt, main, r.clock())?;
                if main {
                    r.core.pending_finish = Some(id);
                }
            } else {
                let outcome = s.save_local(&attempt)?;
                if outcome.world_record {
                    events
                        .worlds
                        .try_push(WorldRecord::new(run, &attempt.splits))
                        .map_err(|_| anyhow::anyhow!("too many simultaneous records"))?;
                }
                let complete = Event::Complete(run, outcome);
                events.emit(complete)?;
                if let Some(edge) = records::resolve(s, r, complete)? {
                    edge.prefer(&mut cue);
                }
            }
        }
        // A durable main finish owns this edge even on a split tick.
        Ok(cue.filter(|c| {
            r.phase() != Phase::Finished || c.priority() >= AudioCue::Finish.priority()
        }))
    }
}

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
            course: r
                .core
                .active
                .track(r.core.track)
                .context("missing active track")?,
            board: r.core.board,
            player_id: r.id,
            clock: r.core.clock,
            player: &r.player,
            map: s.map,
            io: &r.io,
            movement: m,
            starts_closed: s.shared.starts_closed,
        };
        r.core.timer.step(frame, &mut self.trial)?;
        let mut over_limit = false;
        for i in 0..self.trial.edges().len() {
            match self.trial.edges()[i] {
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
                    r.standing.launch_rank = r.standing.card.rank;
                    events.emit(Event::Start)?;
                }
                TrialEdge::Split(split) => events.emit(Event::Split(split))?,
                TrialEdge::Finish(index) => {
                    let (run, splits, replay) = self.trial.take(index);
                    let main = run.board == r.core.board;
                    if main {
                        r.complete(run);
                    }
                    // Stage edges inside a main attempt must never replace its finish.
                    if main && let Some(data) = replay.as_deref() {
                        events.tape = Some(facts::FinishTape {
                            run,
                            splits: splits.into(),
                            ghost: data.into(),
                        });
                    }
                    let Some(rules) = r
                        .core
                        .competition
                        .eligible(r.id, run.board.style)
                        .filter(|_| !r.practice.repeat.is_some_and(|v| v.drill))
                    else {
                        if main {
                            events.emit(Event::Unranked(run))?;
                        }
                        continue;
                    };
                    if run.ticks > rules.max_ticks || r.core.inputs.count() > rules.max_ticks {
                        // A stage and the main course can finish in one sweep.
                        over_limit = true;
                        continue;
                    }
                    events.eligible += 1;
                    let course = r
                        .core
                        .active
                        .track(r.core.track)
                        .context("missing active track")?;
                    let manifest = cin::VerificationManifest::new(
                        s.physics(),
                        s.setup().mode,
                        r.core.board.stage,
                        course,
                        &r.player,
                        &r.io,
                    )?;
                    let inputs = r.core.inputs.seal(&manifest, course, run, splits)?;
                    let attempt = rules.submission(
                        s.shared.playback_map.as_ref(),
                        run,
                        splits,
                        replay,
                        inputs,
                    )?;
                    ensure!(
                        events.writer.is_some() || rules.proof.wr == WrVerification::Local,
                        "ranked record worker unavailable"
                    );
                    self.staged
                        .try_push(attempt)
                        .map_err(|_| anyhow::anyhow!("too many simultaneous finishes"))?;
                }
            }
        }
        if let Some(tape) = &events.tape {
            r.notify(
                Tone::Plain,
                format_args!(
                    "Finished {} in {} · !ghost within 30s to save (s1–s3)",
                    s.name(),
                    Time(tape.run.elapsed_ns)
                ),
            );
        }
        if over_limit {
            r.notify(
                Tone::Error,
                format_args!("Ranked tick limit exceeded • time not saved"),
            );
        }
        Ok(())
    }

    pub(super) fn capture<'a>(
        &'a mut self,
        s: &mut Services<'_>,
        r: &mut Runner,
        m: &Movement,
        events: &'a mut Events,
    ) -> Result<Captured<'a>> {
        self.staged.clear();
        let prior = r.phase();
        if let Err(e) = self.advance(s, r, m, events) {
            self.staged.clear();
            r.core.timer.invalidate();
            return Err(e);
        }
        if events.pending.iter().any(|e| matches!(e, Event::Start))
            || (r.phase() == Phase::Ready
                && matches!(prior, Phase::Running | Phase::Finished | Phase::Invalid))
        {
            r.change_attempt();
        }
        if r.phase() == Phase::Practice && prior != Phase::Practice {
            r.clear_result();
            r.core.timer_tone = None;
            r.core.inputs.clear();
        }
        Ok(Captured {
            events,
            staged: &mut self.staged,
        })
    }

    pub(super) fn on_command(
        &mut self,
        s: &mut Services<'_>,
        r: &mut Runner,
        cmd: Command<'_>,
    ) -> Result<()> {
        if cmd.action == Action::Zones || cmd.args.is_empty() {
            let course = s.course(r.core.track)?;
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
                if r.grants.editor {
                    "  |  !zone start / end / cp N / stage N / new / select"
                } else {
                    ""
                },
            ));
            return Ok(());
        }
        ensure!(!r.watching(), "Leave replay with !spec or !r");
        ensure!(!s.shared.scratch, "Scratch storage is read-only");
        ensure!(
            r.grants.editor,
            "only authorized course editors can place zones"
        );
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
