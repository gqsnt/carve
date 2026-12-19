//! Live adapter for the pure trial clock and its offline observer.
use super::*;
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
                TrialEdge::Start => events.emit(Event::Start)?,
                TrialEdge::Split(split) => events.emit(Event::Split(split))?,
                TrialEdge::Finish(index) => {
                    let (run, splits, replay) = self.0.take(index);
                    let main = run.board == frame.board;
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
                    let manifest = cin::VerificationManifest::new(
                        frame.cfg,
                        frame.mode,
                        frame.board.stage,
                        frame.course,
                        frame.player,
                        frame.io,
                    )?;
                    let inputs = r.inputs.seal(&manifest, frame.course, run, splits)?;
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
        if r.phase() == Phase::Practice {
            r.stance = Stance::Practice;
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
                    "  |  !zone start / end / cp N / stage N"
                } else {
                    ""
                },
            ));
            return Ok(());
        }
        ensure!(!r.watching(), "Leave replay with !spec or !r");
        ensure!(!s.shared.scratch, "Scratch storage is read-only");
        ensure!(r.editor, "only authorized course editors can place zones");
        let mut words = cmd.args.split_ascii_whitespace();
        let kind = courses::zone_kind(words.next().context("missing zone kind")?)?;
        let (number, branch) =
            if kind.movement() || matches!(kind, ZoneKind::Stage | ZoneKind::Checkpoint) {
                courses::gate_id(words.next().context("missing zone number")?)?
            } else {
                (0, 0)
            };
        let (timer_limit, phys_clamp) = if kind == ZoneKind::AntiPrespeed {
            let limits = words.next().context("expected timer_limit/phys_clamp")?;
            let (timer, clamp) = limits.split_once('/').unwrap_or((limits, "0"));
            (timer.parse()?, clamp.parse()?)
        } else {
            if kind == ZoneKind::Start {
                (350., courses::start_cap(s.physics(), s.setup().mode, 350.))
            } else {
                (0., 0.)
            }
        };
        let track = words
            .next()
            .map(|n| n.parse::<u16>())
            .transpose()?
            .unwrap_or(r.track);
        ensure!(
            words.next().is_none(),
            "!zone start|end|cp N|stage N [track]"
        );
        let pose = Pose::from_player(&r.player);
        let half = Vec3::new(64., 64., 64.);
        let z = Zone {
            meta: carve_sim::game::ZoneMeta {
                phys_clamp,
                ..Default::default()
            },
            brush: 0,
            branch,
            kind,
            number,
            track,
            bounds: Bounds::point(pose.position + Vec3::Z * 48.).expand(half),
            spawn: matches!(kind, ZoneKind::Start | ZoneKind::Stage).then_some(pose),
            speed_limit: timer_limit,
        };
        if z.spawn.is_some() {
            ensure!(
                !s.map
                    .collision
                    .trace(
                        pose.position,
                        pose.position,
                        s.physics().body.hull(false),
                        carve_sim::PLAYER_SOLID
                    )
                    .hit(),
                "choose a clear spawn"
            );
        }
        let mut zones = s.courses().zones();
        zones.retain(|v| v.volume() != z.volume());
        zones.push(z);
        s.change_zones(r.id, cmd.args.trim(), zones)?;
        // Let the editor move directly to the next mark. Their run is
        // invalid until an explicit restart, even if they are in a start.
        r.active = s.shared.courses.clone();
        r.competition = s.shared.competition.clone();
        r.pinned = false;
        r.layout = s.shared.epoch;
        r.inputs.restart();
        r.practice();
        r.practice.clear();
        r.ghosts = [None, None];
        r.board.rules = s
            .course(r.track)?
            .board_rules(s.setup().mode, 0, r.board.style);
        r.board.stage = 0;
        r.branch = 0;
        r.wr_ns = None;
        r.pr_ns = None;
        r.lines = Default::default();
        r.notice(format_args!(
            "Saved {kind:?} {number} on track {track}. Use !r when finished."
        ));
        Ok(())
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
