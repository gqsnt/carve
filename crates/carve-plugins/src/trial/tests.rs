use super::*;
use crate::{
    cin,
    courses::{self, Courses, Source},
    ghost::Ghost,
};
use carve_bsp::{
    Entities,
    collision::{CollisionBuilder, Level, SOLID},
};
use carve_db::{MapId, blob::pack_inputs};

const GATES: &str = "
0 start 0 -48 -64 -10 32 64 100 350 0 0 1 0 0
0 cp 1 84 -64 -10 85 64 100 0
0 stage 2 116 -64 -10 117 64 100 0
0 cp 3 116.02 -64 -10 117 64 100 0
0 stage 4 116.04 -64 -10 117 64 100 0
0 cp 5 116.06 -64 -10 117 64 100 0
0 end 0 116.08 -64 -10 117 64 100 0";

pub(crate) fn fixture() -> Result<(Map, Courses)> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-2000.), Vec3::new(2000., 2000., 0.)),
        SOLID,
        0,
    )?;
    let map = Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(
            br#"{ "classname" "worldspawn" }
          { "classname" "info_player_terrorist" "origin" "0 0 1" }"#
                .to_vec(),
        )?,
        models: vec![],
    })?;
    let courses = Courses::compile(
        &map,
        Physics::BHOP,
        Mode::Bhop,
        0,
        Source::Saved,
        courses::parse(GATES)?,
    )?;
    Ok((map, courses))
}

fn board(map: &Map, course: &Course) -> Board {
    Board {
        map: MapId(1234),
        sim_version: Physics::BHOP.sim_version(),
        content: map.collision.content,
        track: 0,
        stage: 0,
        style: Style::Normal,
        rules: course.board_rules(Mode::Bhop, 0, Style::Normal),
    }
}

#[test]
fn shipped_ranked_boards_are_distinct_across_modes_and_stages() -> Result<()> {
    use std::{collections::HashSet, sync::Arc};
    let (map, _) = fixture()?;
    let mut keys = HashSet::new();
    let mut digests = HashSet::new();
    for mode in [Mode::Surf, Mode::Bhop] {
        let cfg = mode.physics();
        let courses = Arc::new(Courses::compile(
            &map,
            cfg,
            mode,
            0,
            Source::Saved,
            courses::parse(GATES)?,
        )?);
        let signed = crate::CertifiedRules::for_layout(
            mode,
            cfg,
            map.collision.content,
            courses.clone(),
            false,
            crate::IdentityScope::Signed,
        );
        let course = &courses.tracks[0];
        assert_eq!(course.stages, 2);
        // Use the same map ID, content and track for both ranked policies.
        for style in Style::ALL.into_iter().filter(|&s| signed.allows_style(s)) {
            for stage in 0..=course.stages + 1 {
                let key = Board {
                    sim_version: cfg.sim_version(),
                    stage,
                    style,
                    rules: course.board_rules(mode, stage, style),
                    ..board(&map, course)
                };
                assert_eq!(signed.expected(key)?.rules_sha256, key.rules);
                assert!(keys.insert(key), "duplicate {mode:?} board {key:?}");
                // The digest itself must distinguish the two shipped modes
                // even without the separate sim_version dimension.
                assert!(digests.insert((stage, style, key.rules)));
            }
        }
    }
    assert_eq!(keys.len(), 16); // two modes × two signed styles × four stages
    Ok(())
}

#[test]
fn successor_distinguishes_the_legacy_cross_mode_collision() -> Result<()> {
    use std::collections::HashSet;
    let (map, _) = fixture()?;
    let mut successors = HashSet::new();
    for revision in [SimRevision::V1, SimRevision::V2] {
        let cfg = Physics {
            revision,
            ..Physics::BHOP
        };
        let courses = Courses::compile(
            &map,
            cfg,
            Mode::Bhop,
            0,
            Source::Saved,
            courses::parse(GATES)?,
        )?;
        let course = &courses.tracks[0];
        // Intentionally reuse a single compiled course, right down to the
        // encoded start policies. Only the mode argument changes.
        for style in Style::ALL {
            let manifest = carve_sim::RulesManifest {
                style,
                ..course.manifest
            }
            .digest();
            for stage in 0..=course.stages + 1 {
                let legacy = |mode| Board {
                    sim_version: cfg.sim_version(),
                    stage,
                    style,
                    rules: course.board_rules(mode, stage, style),
                    ..board(&map, course)
                };
                let surf = legacy(Mode::Surf);
                let bhop = legacy(Mode::Bhop);
                assert_eq!(bhop.rules, manifest);
                if stage <= 1 {
                    assert_eq!(surf, bhop);
                } else {
                    assert_ne!(surf.rules, bhop.rules);
                }
                for mode in [Mode::Surf, Mode::Bhop] {
                    let next = course.successor_board_rules(mode, stage, style);
                    assert_ne!(next, legacy(mode).rules);
                    assert!(
                        successors.insert(next),
                        "{revision:?} {mode:?} {stage} {style:?}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn same_tick_sections_keep_their_own_splits_ghosts_and_terminal_proofs() -> Result<()> {
    let (map, courses) = fixture()?;
    let courses = std::sync::Arc::new(courses);
    let signed = crate::CertifiedRules::for_layout(
        Mode::Bhop,
        Physics::BHOP,
        map.collision.content,
        courses.clone(),
        false,
        crate::IdentityScope::Signed,
    );
    let course = &courses.tracks[0];
    let cfg = Physics::BHOP;
    let mut player = course.spawn.spawn();
    let mut io = MapState::default();
    let mut stream = cin::Stream::new(cfg);
    let mut trial = TrialState::new(cfg, true);
    trial.reset(course, cfg, &player, 0)?;
    let mut events = TrialEvents::default();
    let input = UserCmd {
        forward: 400.,
        buttons: buttons::FORWARD,
        ..Default::default()
    };
    for clock in 1..=200 {
        stream.push(&player, &io, input)?;
        let before = player;
        let result = map.step_course(&cfg, Some(course), &mut player, &mut io, input);
        let movement = Movement {
            before,
            result,
            input,
        };
        trial.step(
            TrialFrame {
                mode: Mode::Bhop,
                cfg,
                course,
                board: board(&map, course),
                player_id: PlayerId(77),
                clock,
                player: &player,
                map: &map,
                io: &io,
                movement: &movement,
                starts_closed: false,
            },
            &mut events,
        )?;
        if events.finishes().next().is_some() {
            break;
        }
    }
    let stages = events
        .finishes()
        .map(|(f, splits)| {
            (
                f.run.board.stage,
                splits.iter().map(|s| s.number).collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        stages,
        [
            (1, vec![1]),
            (2, vec![3]),
            (3, vec![5]),
            (0, vec![1, 2, 3, 4, 5])
        ]
    );
    let manifest = cin::VerificationManifest::new(cfg, Mode::Bhop, 0, course, &player, &io)?;
    let mut total = 0;
    for (fact, splits) in events.finishes() {
        let run = fact.run;
        if run.board.stage != 0 {
            total += run.elapsed_ns;
        } else {
            assert_eq!(run.elapsed_ns, total);
        }
        let tape = Ghost::open(fact.replay.clone().context("missing ghost")?)?;
        assert_eq!(tape.frames(), run.ticks + 1);
        let verify = |stream: &cin::Stream, expected: &[Split]| {
            let raw = stream.seal(&manifest, course, run, expected)?;
            cin::verify(&map, &pack_inputs(&raw)?)
        };
        let verified = verify(&stream, splits)?;
        assert_eq!(verified.run, run);
        assert_eq!(verified.splits, splits);
        assert_eq!(verified.signals.samples, u64::from(verified.applied));
        let expected = signed.expected(run.board)?;
        let mut attempt = carve_db::Submission {
            run,
            splits: splits.into(),
            replay: None,
            inputs: Some(stream.seal(&manifest, course, run, splits)?),
            expected_course: expected.course_sha256,
            ticket: Default::default(),
            verifier: None,
            retention: signed.proof().retention(),
        };
        cin::verify_submission(&map, &signed, expected, &attempt)?;
        let mut wrong_stage = expected;
        wrong_stage.rules_sha256[0] ^= 0x80;
        attempt.run.board.rules = wrong_stage.rules_sha256;
        assert!(cin::verify_submission(&map, &signed, wrong_stage, &attempt).is_err());
        attempt.run = run;
        let mut wrong_layout = expected;
        wrong_layout.course_sha256[0] ^= 0x80;
        attempt.expected_course = wrong_layout.course_sha256;
        assert!(cin::verify_submission(&map, &signed, wrong_layout, &attempt).is_err());
        attempt.expected_course = expected.course_sha256;
        attempt.run.player = PlayerId::LOCAL;
        assert!(cin::verify_submission(&map, &signed, expected, &attempt).is_err());
        attempt.run = run;
        attempt.run.board.style = Style::WOnly;
        assert!(cin::verify_submission(&map, &signed, expected, &attempt).is_err());
        let mut wrong = splits.to_vec();
        wrong[0].elapsed_ns = run.elapsed_ns + 1;
        assert!(carve_db::validate_attempt(&run, &wrong, None).is_err());
        assert!(verify(&stream, &wrong).is_err());
        if run.board.stage == 0 {
            let mut reordered = splits.to_vec();
            reordered.swap(0, 1);
            assert!(verify(&stream, &reordered).is_err());
            // Keep times sorted but replace a gate. The slice itself is authoritative.
            let mut replaced = splits.to_vec();
            replaced[0].number = 123;
            assert!(verify(&stream, &replaced).is_err());
            stream.push(&player, &io, input)?;
            assert!(
                verify(&stream, splits)
                    .err()
                    .context("accepted early finish")?
                    .to_string()
                    .contains("before last command")
            );
        }
    }
    Ok(())
}

#[test]
fn ten_thousand_steady_trial_steps_do_not_allocate() -> Result<()> {
    let (map, courses) = fixture()?;
    let course = &courses.tracks[0];
    let cfg = Physics::BHOP;
    let player = course.spawn.spawn();
    let io = MapState::default();
    let movement = Movement {
        before: player,
        input: player.look(),
        result: Default::default(),
    };
    let mut trial = TrialState::new(cfg, true);
    trial.reset(course, cfg, &player, 0)?;
    let mut events = TrialEvents::default();
    let board = board(&map, course);
    let stats = allocation_counter::measure(|| {
        for clock in 1..=10_000 {
            trial
                .step(
                    TrialFrame {
                        mode: Mode::Bhop,
                        cfg,
                        course,
                        board,
                        player_id: PlayerId(42),
                        clock,
                        player: &player,
                        map: &map,
                        io: &io,
                        movement: &movement,
                        starts_closed: false,
                    },
                    &mut events,
                )
                .unwrap();
        }
    });
    assert_eq!(stats.count_total, 0);
    Ok(())
}

#[test]
fn practice_exit_finish_and_teleport_back_to_start_share_one_tick() -> Result<()> {
    let (map, courses) = fixture()?;
    let course = &courses.tracks[0];
    let cfg = Physics::BHOP;
    let player = course.spawn.spawn();
    let mut trial = TrialState::new(cfg, false);
    trial.reset(course, cfg, &player, 0)?;
    trial.practice();
    trial.restore_practice(Some(0));
    trial.main.stats.jumps = 7;
    let mut movement = Movement {
        before: player,
        input: player.look(),
        result: Default::default(),
    };
    movement.result.teleported = true;
    movement.result.before_teleport = Some(player.position + Vec3::X * 150.);
    let mut events = TrialEvents::default();
    trial.step(
        TrialFrame {
            mode: Mode::Bhop,
            cfg,
            course,
            board: board(&map, course),
            player_id: PlayerId(7),
            clock: 1,
            player: &player,
            map: &map,
            io: &MapState::default(),
            movement: &movement,
            starts_closed: false,
        },
        &mut events,
    )?;
    let [
        TrialEdge::PracticeStart,
        TrialEdge::PracticeFinish(Some(ns), stats),
    ] = events.edges()
    else {
        bail!("missing ordered exit and finish");
    };
    assert!((3_400_000..3_500_000).contains(ns));
    assert_eq!(stats.jumps, 7);
    assert!(trial.in_start);
    assert_eq!((trial.main.stats.jumps, trial.practice_elapsed_ns), (0, 0));
    Ok(())
}
