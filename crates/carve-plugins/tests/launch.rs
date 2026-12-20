//! Exercise the same course bytes through authority, prediction and CIN.
use anyhow::{Context, Result};
use carve_bsp::{
    Entities,
    collision::{CollisionBuilder, Level, SOLID, TRIGGER, cooked},
};
use carve_db::{Sqlite, Storage};
use carve_plugins::{Host, Phase, Runner, cin, courses::parse};
use carve_sim::{
    Bounds, Equipment, Mode, Physics, Style, TickRate, UserCmd, Vec3, Weapon,
    buttons::*,
    game::{CourseRules, Map, StartPolicy},
};

const TRACK: &str = "0 start 0 -500 -500 -16 500 500 256 350 0 0 6 0 0
0 end 0 720 -500 -16 740 500 256 0
0 start 1 -1500 -500 -16 -1200 500 256 350 -1300 0 6 0 0
1 start 0 -500 -500 -16 500 500 256 350 0 0 6 0 0
1 end 0 720 -500 -16 740 500 256 0";

fn fixture(floor_end: f32, roof: f32) -> Result<Map> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-2000.), Vec3::new(floor_end, 2000., 0.)),
        SOLID,
        0,
    )?;
    b.cuboid(
        Bounds::new(Vec3::new(-2000., -2000., roof), Vec3::splat(2000.)),
        SOLID,
        0,
    )?;
    b.cuboid(
        Bounds::point(Vec3::new(610., 200., 40.)).expand(Vec3::new(4., 40., 80.)),
        TRIGGER,
        1,
    )?;
    Map::compile(Level {
        collision: b.finish(),
        models: vec![carve_bsp::Model {
            bounds: Bounds::new(Vec3::splat(-2000.), Vec3::splat(2000.)),
            entity: Some(0),
            origin: Vec3::ZERO,
            rotation: carve_bsp::Mat3::IDENTITY,
            head: 0,
            faces: 0..0,
        }],
        entities: Entities::parse(
            br#"
        { "classname" "worldspawn" }
        { "classname" "trigger_teleport" "spawnflags" "1" "target" "back" }
        { "classname" "info_teleport_destination" "targetname" "back" "origin" "0 0 18" }
        { "classname" "info_player_terrorist" "origin" "0 0 6" }
    "#
            .to_vec(),
        )?,
    })
}

fn host(map: &Map, mode: Mode, cfg: Physics, zones: &str) -> Result<Host> {
    let mut db = Sqlite::memory()?;
    let name = match mode {
        Mode::Surf => "surf_test",
        Mode::Bhop => "bhop_test",
    };
    let id = db.map(name, 3)?;
    db.replace_zones(id, &parse(zones)?)?;
    Host::new(map, cfg, Box::new(db), name, 3, 0)
}
fn keys(buttons: u32) -> UserCmd {
    UserCmd {
        buttons,
        ..Default::default()
    }
}

fn land(h: &mut Host, m: &Map, r: &mut Runner, cap: f32, held: u32) -> Result<()> {
    for _ in 0..250 {
        let step = h.step(m, r, keys(held))?;
        assert!(!step.movement.jumped);
        if r.player.grounded() {
            break;
        }
    }
    assert!(r.player.grounded() && r.io.start_land_lock && r.player.speed() <= cap);
    assert_eq!((r.phase(), r.readout().jumps), (Phase::Ready, 0));
    let mut bytes = vec![];
    r.io.write_checkpoint(&mut bytes)?;
    assert_eq!(bytes.len(), 6);
    assert_eq!(m.read_checkpoint(&mut &bytes[..]), Some(r.io.clone()));
    for _ in 0..4 {
        assert!(!h.step(m, r, keys(JUMP))?.movement.jumped);
        assert!(r.io.start_land_lock);
    }
    h.step(m, r, keys(0))?;
    assert!(!r.io.start_land_lock);
    Ok(())
}

#[test]
fn ground_circle_prestrafe_reaches_j1_but_a_fast_landing_still_locks_jump() -> Result<()> {
    let map = fixture(2000., 500.)?;
    let cfg = Physics::BHOP;
    let cap = Style::Normal.ground_start_cap(cfg.run_speed);
    assert!((cap - 290.).abs() < 0.001);
    assert!((Style::Scroll.ground_start_cap(250.) - 278.846).abs() < 0.001);
    let mut h = host(&map, Mode::Bhop, cfg, TRACK)?;
    let mut r = h.join(&map, "Prestrafe", false)?;
    r.player.equipment = Equipment::holding(Weapon::Scout);
    land(&mut h, &map, &mut r, cap, 0)?;
    assert_eq!(r.player.speed(), 0.);
    // W+A puts the wish direction 45 degrees left of the view. Follow
    // the velocity with a 17 degree offset to keep accelerating on ground.
    for _ in 0..160 {
        let v = r.player.velocity;
        h.step(
            &map,
            &mut r,
            UserCmd {
                yaw: v.y.atan2(v.x).to_degrees() - 17.,
                forward: 400.,
                side: -400.,
                ..keys(FORWARD | LEFT)
            },
        )?;
        assert!(r.player.grounded() && r.player.speed() <= cap);
        assert_eq!((r.phase(), r.readout().jumps), (Phase::Ready, 0));
    }
    let takeoff = r.player.speed();
    assert!(takeoff > 280., "ground speed {takeoff}");
    assert!(h.step(&map, &mut r, keys(JUMP))?.movement.jumped);
    assert!(!r.player.grounded() && r.player.speed() > 280.);
    assert_eq!(r.readout().jumps, 1);

    // Supply a fast incoming flight, then strafe perpendicularly to 450.
    // The ground ceiling must only return on landing.
    r.player.velocity = Vec3::new(449., 0., r.player.velocity.z);
    h.step(
        &map,
        &mut r,
        UserCmd {
            side: 400.,
            ..keys(RIGHT | JUMP)
        },
    )?;
    let incoming = r.player.speed();
    assert!((450.0..450.1).contains(&incoming));
    for _ in 0..100 {
        assert!(!h.step(&map, &mut r, keys(JUMP))?.movement.jumped);
        if r.player.grounded() {
            break;
        }
        assert!(r.player.speed() >= 450.);
    }
    assert!(r.player.grounded() && r.io.start_land_lock);
    assert_eq!(r.phase(), Phase::Ready);
    assert!(r.player.speed() <= cap && r.player.speed() > 280.);
    println!(
        "100 Hz ground={takeoff:.3} incoming={incoming:.3} landed={:.3} locked=true",
        r.player.speed()
    );
    assert!(!h.step(&map, &mut r, keys(JUMP))?.movement.jumped);
    assert!(r.io.start_land_lock);
    h.step(&map, &mut r, keys(0))?;
    assert!(!r.io.start_land_lock);
    assert!(h.step(&map, &mut r, keys(JUMP))?.movement.jumped);
    Ok(())
}

#[test]
fn archived_single_launch_and_new_boards_select_different_ground_caps() -> Result<()> {
    use sha2::{Digest, Sha256};

    let map = fixture(2000., 500.)?;
    let cfg = Physics::BHOP;
    let mut h = host(&map, Mode::Bhop, cfg, TRACK)?;
    let mut r = h.join(&map, "Test", false)?;
    r.player.equipment = Equipment::holding(Weapon::Scout);
    land(&mut h, &map, &mut r, 260., 0)?;
    let course = r.active_course().context("single launch")?;
    let current = &*course.rules;
    let archived = current.clone().with_legacy_launch();
    // This course uses only boxes, so the historical hash covers just CRS2.
    let old: carve_sim::Hash = Sha256::digest(current.encode()).into();
    assert_eq!(current.wire_digest(), old);
    assert_eq!(archived.encode(), current.encode());
    assert_eq!(archived.digest(), old);
    assert_ne!(current.digest(), old);
    assert_ne!(
        r.board().rules,
        carve_sim::RulesManifest {
            course: old,
            ..course.manifest
        }
        .digest()
    );
    for (rules, cap) in [(&archived, 260.), (current, 290.)] {
        let mut player = r.player;
        player.velocity = Vec3::X * 300.;
        let mut io = r.io.clone();
        let step = map.step_course(&cfg, Some(rules), &mut player, &mut io, keys(JUMP));
        assert!(step.movement.jumped);
        assert!(
            (player.speed() - cap).abs() < 0.001,
            "takeoff {}",
            player.speed()
        );
    }
    Ok(())
}

#[test]
fn single_launch_matrix() -> Result<()> {
    let map = fixture(2000., 500.)?;
    let mut cases = 0;
    for rate in TickRate::ALL {
        for equalize_weapon_speed in [false, true] {
            let cfg = Physics {
                rate,
                equalize_weapon_speed,
                ..Physics::BHOP
            };
            let mut h = host(&map, Mode::Bhop, cfg, TRACK)?;
            let mut r = h.join(&map, "Test", false)?;
            for style in Style::ALL {
                let cap =
                    style.ground_start_cap(if !equalize_weapon_speed || style == Style::Scroll {
                        250.
                    } else {
                        260.
                    });
                h.command(&map, &mut r, &format!("!style {}", style.label()))?;
                assert_eq!(r.phase(), Phase::Idle);
                r.player.equipment = Equipment::holding(Weapon::Knife);
                land(&mut h, &map, &mut r, cap, JUMP)?;
                for held in [0, JUMP] {
                    r.player.position.x = -240.;
                    r.player.velocity = Vec3::X * cap;
                    let mut reference = r.player;
                    let mut io = r.io.clone();
                    let mut peak = 0_f32;
                    for i in 0..250 {
                        let v = r.player.velocity;
                        let sign = if i % 2 == 0 { 1. } else { -1. };
                        let diagonal = style == Style::HalfSideways;
                        let cmd = UserCmd {
                            buttons: if i == 0 { JUMP } else { held },
                            forward: 400.,
                            side: if diagonal { 400. * sign } else { 0. },
                            yaw: v.y.atan2(v.x).to_degrees()
                                + sign * if diagonal { 135. } else { 90. },
                            ..Default::default()
                        };
                        map.step(&cfg, &mut reference, &mut io, cmd);
                        let step = h.step(&map, &mut r, cmd)?;
                        assert_eq!(step.movement.jumped, i == 0);
                        if reference.grounded() {
                            assert!(r.player.speed() <= cap);
                            assert_eq!(r.readout().jumps, 0);
                            assert!(r.io.start_land_lock);
                            break;
                        }
                        assert_eq!(
                            r.player.words(),
                            reference.words(),
                            "{style:?} {rate:?} {i}"
                        );
                        assert_eq!(r.readout().jumps, 1);
                        peak = peak.max(r.player.speed());
                    }
                    assert!(peak > cap + 20. && r.player.grounded());
                    // Both a one-command pulse and a continuous hold fail.
                    for _ in 0..if held == 0 { 1 } else { 8 } {
                        assert!(!h.step(&map, &mut r, keys(JUMP))?.movement.jumped);
                    }
                    h.step(&map, &mut r, keys(0))?;
                }
                // A duck tap alone cannot arm a second launch. Switch to
                // knife on the jump command to check selection before trim.
                assert!(!h.step(&map, &mut r, keys(DUCK))?.movement.jumped);
                h.step(&map, &mut r, keys(0))?;
                assert_eq!((r.phase(), r.readout().jumps), (Phase::Ready, 0));
                r.player.position.x = 0.;
                r.player.equipment = Equipment::holding(Weapon::Scout);
                r.player.velocity = Vec3::X * 1200.;
                let launch = keys(JUMP | DUCK | carve_sim::Equip::Knife.bits());
                assert!(h.step(&map, &mut r, launch)?.movement.jumped);
                assert_eq!(r.player.equipment.active, Weapon::Knife);
                assert_eq!(r.player.speed(), cap);
                h.step(&map, &mut r, keys(0))?;
                assert!(!r.player.grounded());
                // Cross at a known high speed, independent of how many
                // strafe ticks a given gravity/rate combination permits.
                r.player.position.x = 515.;
                r.player.velocity.x = 410.;
                h.step(&map, &mut r, keys(0))?;
                assert_eq!(r.phase(), Phase::Running);
                assert!(!r.context().invalid_prespeed && r.player.speed() > 350.);
                assert_eq!(r.readout().jumps, 1);
                assert!(
                    r.readout().elapsed_ns > 0
                        && r.readout().elapsed_ns < rate.interval().as_nanos() as u64,
                    "{rate:?} {style:?} {:?} elapsed {}",
                    r.player.position,
                    r.readout().elapsed_ns
                );
                h.step(&map, &mut r, keys(TURN_RIGHT))?;
                assert_eq!(r.phase(), Phase::Invalid);
                h.command(&map, &mut r, "!r")?;
                land(&mut h, &map, &mut r, cap, 0)?;
                r.player.position.x = 515.;
                r.player.velocity.x = 250.;
                h.step(&map, &mut r, keys(TURN_LEFT))?;
                assert_eq!(r.phase(), Phase::Invalid);
                cases += 1;
            }
        }
    }
    assert_eq!(cases, 36);
    println!("single launch: {cases} combinations, airborne player words identical");
    Ok(())
}

#[test]
fn entry_drop_bonk_teleport_and_fresh_origin() -> Result<()> {
    let bonk = fixture(2000., 90.)?;
    let platform = fixture(35., 500.)?;
    let mut cases = 0;
    for rate in TickRate::ALL {
        for equalize_weapon_speed in [false, true] {
            let cfg = Physics {
                rate,
                equalize_weapon_speed,
                ..Physics::BHOP
            };
            for style in Style::ALL {
                let cap =
                    style.ground_start_cap(if !equalize_weapon_speed || style == Style::Scroll {
                        250.
                    } else {
                        260.
                    });
                let map = &bonk;
                let mut h = host(map, Mode::Bhop, cfg, TRACK)?;
                let mut r = h.join(map, "Test", false)?;
                h.command(map, &mut r, &format!("!style {}", style.label()))?;
                r.player.equipment = Equipment::holding(Weapon::Knife);
                land(&mut h, map, &mut r, cap, 0)?;
                assert!(h.step(map, &mut r, keys(JUMP))?.movement.jumped);
                for _ in 0..16 {
                    h.step(map, &mut r, keys(0))?;
                    if r.player.velocity.z <= 0. {
                        break;
                    }
                }
                assert!(r.player.velocity.z <= 0. && r.player.position.z < 29.);
                land(&mut h, map, &mut r, cap, JUMP)?;
                r.player.position.x = 515.;
                r.player.velocity.x = 260.;
                h.step(map, &mut r, keys(0))?;
                assert_eq!(r.phase(), Phase::Running);
                r.player.position = Vec3::new(590., 200., 10.);
                r.player.ground = None;
                r.player.velocity = Vec3::X * 1200.;
                let step = h.step(map, &mut r, keys(JUMP))?;
                assert!(step.teleported && r.player.speed() >= 1199.);
                assert_eq!(r.phase(), Phase::Invalid);
                land(&mut h, map, &mut r, cap, JUMP)?;
                r.player.position.x = 515.;
                r.player.velocity.x = 260.;
                h.step(map, &mut r, keys(0))?;
                assert_eq!(r.phase(), Phase::Running);
                // Entire start crossed within one airborne command.
                r.player.ground = None;
                r.player.position.z = 12.;
                r.player.velocity.x = -1100. / rate.dt();
                h.step(map, &mut r, keys(0))?;
                assert!(r.player.position.x < -516.);
                assert_eq!(r.phase(), Phase::Invalid);
                r.player.position = Vec3::new(-517., 0., 0.03125);
                r.player.velocity = Vec3::X * 260.;
                r.player.ground = Some(0);
                h.step(map, &mut r, keys(JUMP))?;
                assert!(r.player.position.x > -516.);
                assert_eq!(r.phase(), Phase::Invalid);
                r.player.velocity.x = 1100. / rate.dt();
                h.step(map, &mut r, keys(0))?;
                assert_eq!(r.phase(), Phase::Invalid);
                // Drop from a platform. No launch impulse and no air cap.
                let map = &platform;
                let mut h = host(map, Mode::Bhop, cfg, TRACK)?;
                let mut r = h.join(map, "Test", false)?;
                h.command(map, &mut r, &format!("!style {}", style.label()))?;
                r.player.equipment = Equipment::holding(Weapon::Knife);
                land(&mut h, map, &mut r, cap, 0)?;
                r.player.velocity = Vec3::X * 260.;
                for _ in 0..50 {
                    h.step(
                        map,
                        &mut r,
                        UserCmd {
                            forward: 400.,
                            ..keys(FORWARD)
                        },
                    )?;
                    if !r.player.grounded() {
                        break;
                    }
                }
                assert!(!r.player.grounded());
                r.player.velocity.x = 410.;
                h.step(map, &mut r, keys(0))?;
                assert_eq!(r.player.speed(), 410.);
                assert_eq!((r.phase(), r.readout().jumps), (Phase::Ready, 0));
                cases += 1;
            }
        }
    }
    assert_eq!(cases, 36);
    println!(
        "bonk, re-land, 1200 u/s teleport, fly-through, outside jump and platform drop: {cases} combinations"
    );
    Ok(())
}

#[test]
fn course_versions_alternates_bonus_and_floating_reset() -> Result<()> {
    let map = fixture(2000., 500.)?;
    let cfg = Physics::BHOP;
    let mut h = host(&map, Mode::Bhop, cfg, TRACK)?;
    let mut r = h.join(&map, "Test", false)?;
    for track in [0, 1] {
        let c = h.courses().track(track).context("track")?;
        let legacy = CourseRules::compile(&map, track, c.spawn, false, c.zones.clone())?;
        let old = legacy.encode();
        let data = c.encode();
        assert_eq!(&old[..4], b"CRS1");
        assert_eq!(&data[..4], b"CRS2");
        assert_ne!(legacy.digest(), c.digest());
        let decoded = CourseRules::decode(&map, &data).context("CRS2")?;
        assert_eq!(decoded.digest(), c.digest());
        let decoded_old = CourseRules::decode(&map, &old).context("CRS1")?;
        assert_eq!(decoded_old.digest(), legacy.digest());
        assert_eq!(decoded_old.digest(), decoded_old.wire_digest());
        for i in 0..if track == 0 { 2 } else { 1 } {
            assert_eq!(decoded.start_policy(i), StartPolicy::SingleLaunchNoBhop);
            assert!(!decoded.floorless(i));
            assert_eq!(decoded_old.start_policy(i), StartPolicy::Ceiling);
        }
        for i in 0..data.len() {
            assert!(CourseRules::decode(&map, &data[..i]).is_none());
        }
        let mut bad = data;
        *bad.last_mut().context("flag")? = 4;
        assert!(CourseRules::decode(&map, &bad).is_none());
    }
    h.command(&map, &mut r, "!b 1")?;
    land(&mut h, &map, &mut r, 260., 0)?;
    assert_eq!(r.context().prespeed_limit, None);
    let mut surf = host(
        &map,
        Mode::Surf,
        Physics::SURF,
        &TRACK.replace("350 ", "350/350 "),
    )?;
    let mut s = surf.join(&map, "Surf", false)?;
    assert_eq!(
        s.active_course().context("course")?.start_policy(0),
        StartPolicy::Ceiling
    );
    s.player.position.x = 515.;
    s.player.velocity.x = 500.;
    surf.step(&map, &mut s, keys(TURN_LEFT))?;
    assert_eq!(s.player.speed(), 350.);
    surf.step(&map, &mut s, keys(TURN_RIGHT))?;
    assert_eq!(s.phase(), Phase::Running);
    let mut floating = host(
        &map,
        Mode::Bhop,
        cfg,
        "0 start 0 -15 -15 100 15 15 140 350 0 0 120 0 0\n0 end 0 500 -20 0 510 20 100 0",
    )?;
    let mut f = floating.join(&map, "Test", false)?;
    assert!(f.active_course().context("floating")?.floorless(0));
    assert_eq!(f.phase(), Phase::Ready);
    for _ in 0..60 {
        floating.step(&map, &mut f, keys(0))?;
    }
    assert_eq!(f.phase(), Phase::Running);
    Ok(())
}

#[test]
fn free_strafe_finish_cooked_pair_and_turn_splice() -> Result<()> {
    let m = fixture(2000., 500.)?;
    let cooked = Map::compile(cooked::decode(&m.revision(3, 0).encode()?)?.0)?;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!("launch-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("trial.db");
    let mut db = Sqlite::open(&file)?;
    let id = db.map("bhop_test", 3)?;
    db.replace_zones(
        id,
        &parse(
            "0 start 0 -500 -500 -16 276 500 256 350 0 0 6 0 0\n0 end 0 370 -500 -16 385 500 256 0",
        )?,
    )?;
    let mut h = Host::new(&m, Physics::BHOP, Box::new(db), "bhop_test", 3, 0)?;
    let mut r = h.join(&m, "Test", false)?;
    let mut exit = None;
    for i in 0..200 {
        let v = r.player.velocity;
        let cmd = if i < 50 {
            UserCmd {
                forward: 400.,
                ..keys(FORWARD)
            }
        } else if exit.is_none() {
            UserCmd {
                yaw: v.y.atan2(v.x).to_degrees(),
                side: if i % 2 == 0 { 400. } else { -400. },
                ..keys(if i == 50 { JUMP } else { 0 })
            }
        } else {
            keys(0)
        };
        h.step(&m, &mut r, cmd)?;
        if r.phase() == Phase::Running && exit.is_none() {
            exit = Some(r.player.speed());
            assert_eq!(r.readout().jumps, 1);
        }
        if r.phase() == Phase::Finished {
            break;
        }
    }
    let speed = exit.context("valid launch")?;
    println!("100 Hz single jump exit {speed} u/s");
    assert!(speed > 350.);
    assert_eq!(r.phase(), Phase::Finished);
    let id = h.storage().best(r.board(), None)?.context("PB")?.id;
    drop(h);
    let (run, splits, bytes) = Sqlite::open(&file)?.stored_inputs(id)?;
    let proof = cin::verify_pair(&m, &cooked, &bytes)?;
    assert_eq!((proof.run, proof.splits), (run, splits));
    reject_turn_splices(&m, &bytes)?;
    reject_turn_splices(&cooked, &bytes)?;
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn command_only_launch_exit_and_next_hop_verify_at_every_rate() -> Result<()> {
    let m = fixture(2000., 500.)?;
    let cooked = Map::compile(cooked::decode(&m.revision(3, 0).encode()?)?.0)?;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-data")
        .join(format!("launch-matrix-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let mut cases = 0;
    for rate in TickRate::ALL {
        for equalize_weapon_speed in [false, true] {
            let path = dir.join(format!("case-{cases}.db"));
            let mut db = Sqlite::open(&path)?;
            let id = db.map("bhop_test", 3)?;
            db.replace_zones(id,&parse(
                "0 start 0 -500 -500 -16 140 500 256 350 0 0 6 0 0\n0 end 0 900 -500 -16 915 500 256 0",
            )?)?;
            let cfg = Physics {
                rate,
                equalize_weapon_speed,
                ..Physics::BHOP
            };
            let mut h = Host::new(&m, cfg, Box::new(db), "bhop_test", 3, 0)?;
            let mut r = h.join(&m, "Test", false)?;
            let mut ids = Vec::new();
            for style in Style::ALL {
                h.command(&m, &mut r, &format!("!style {}", style.label()))?;
                h.command(&m, &mut r, "!r")?;
                let mut jumps = 0;
                let mut armed = false;
                let mut observed_exit = false;
                let mut landing = false;
                // From this point on use player commands exclusively. Jump 2
                // must work immediately on the first landing outside Start.
                for tick in 0..600 {
                    let v = r.player.velocity;
                    let cmd = if r.player.position.x < 100. {
                        let weapon = if tick == 0 {
                            carve_sim::Equip::Knife.bits()
                        } else {
                            0
                        };
                        UserCmd {
                            forward: 400.,
                            ..keys(FORWARD | weapon)
                        }
                    } else if jumps == 0 || landing {
                        keys(JUMP)
                    } else if !observed_exit {
                        let diagonal = style == Style::HalfSideways;
                        let sign = if tick % 2 == 0 { 1. } else { -1. };
                        UserCmd {
                            forward: 400.,
                            side: if diagonal { 400. * sign } else { 0. },
                            yaw: v.y.atan2(v.x).to_degrees()
                                + sign * if diagonal { 135. } else { 90. },
                            ..keys(if style == Style::Scroll { 0 } else { JUMP })
                        }
                    } else {
                        if jumps == 2 {
                            UserCmd {
                                forward: 400.,
                                ..keys(FORWARD)
                            }
                        } else {
                            keys(if style == Style::Scroll { 0 } else { JUMP })
                        }
                    };
                    let step = h.step(&m, &mut r, cmd)?;
                    armed |= r.phase() == Phase::Ready;
                    if landing {
                        assert!(step.movement.jumped, "outside jump {style:?} {rate:?}");
                        landing = false;
                    }
                    if step.movement.jumped {
                        jumps += 1;
                        assert!(armed);
                        assert_eq!(
                            r.phase(),
                            if jumps == 1 {
                                Phase::Ready
                            } else {
                                Phase::Running
                            }
                        );
                    }
                    if !observed_exit && r.phase() == Phase::Running {
                        assert_eq!(jumps, 1);
                        assert!(!r.player.grounded() && r.player.speed() > 250.);
                        observed_exit = true;
                    }
                    if observed_exit && r.player.grounded() && jumps == 1 {
                        assert!(!r.io.start_land_lock);
                        landing = true;
                    }
                    if r.phase() == Phase::Finished {
                        break;
                    }
                }
                assert_eq!(
                    (r.phase(), jumps, r.readout().jumps),
                    (Phase::Finished, 2, 2),
                    "{rate:?} {style:?} {:?}",
                    r.player.position
                );
                assert!(observed_exit);
                ids.push(
                    h.storage()
                        .best(r.board(), None)?
                        .context("missing record")?
                        .id,
                );
            }
            drop(h);
            let db = Sqlite::open(&path)?;
            for id in ids {
                let (run, splits, bytes) = db.stored_inputs(id)?;
                let proof = cin::verify_pair(&m, &cooked, &bytes)?;
                assert_eq!((proof.run, proof.splits), (run, splits));
                reject_turn_splices(&m, &bytes)?;
                reject_turn_splices(&cooked, &bytes)?;
                cases += 1;
            }
        }
    }
    assert_eq!(cases, 36);
    println!(
        "full two-jump raw/cooked proofs={cases} turn-splices rejected={}",
        cases * 2
    );
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

fn reject_turn_splices(m: &Map, bytes: &[u8]) -> Result<()> {
    // The final coasting commands are identical. Add one delta and its
    // inverse, leaving both movement and final player words unchanged.
    let mut raw = carve_db::blob::unpack_inputs(bytes)?;
    let n = raw.len();
    assert_eq!(raw[n - 3..], [0, 0, 0]);
    raw.truncate(n - 3);
    for bit in [TURN_LEFT, TURN_RIGHT] {
        let mut spliced = raw.clone();
        for delta in [bit * 2, bit * 2 - 1] {
            spliced.push(32);
            let mut u = delta;
            while u >= 128 {
                spliced.push(u as u8 | 128);
                u >>= 7;
            }
            spliced.push(u as u8);
        }
        spliced.push(0);
        let forged = carve_db::blob::pack_inputs(&spliced)?;
        let error = cin::verify(m, &forged)
            .err()
            .context("unexpected turn approval")?;
        assert!(error.to_string().contains("did not finish"), "{error}");
    }
    Ok(())
}

#[test]
fn finish_teleport_keeps_result_until_new_approach() -> Result<()> {
    let map = fixture(2000., 500.)?;
    let layout = "0 start 0 -500 -500 -16 500 500 256 350 0 0 6 0 0
0 end 0 609 -500 -16 640 500 256 0";
    let mut h = host(&map, Mode::Bhop, Physics::BHOP, layout)?;
    let mut r = h.join(&map, "Return", false)?;
    land(&mut h, &map, &mut r, 260., 0)?;
    r.player.position.x = 515.;
    r.player.velocity.x = 260.;
    h.step(&map, &mut r, keys(0))?;
    assert_eq!(r.phase(), Phase::Running);
    r.player.position = Vec3::new(589., 200., 10.);
    r.player.ground = None;
    r.player.velocity = Vec3::X * 1200.;
    let crossing = h.step(&map, &mut r, keys(0))?;
    assert!(crossing.teleported);
    let at = r.readout();
    assert_eq!(at.phase, Phase::Finished);
    assert!(at.elapsed_ns > 0);
    for _ in 0..410 {
        h.step(&map, &mut r, keys(0))?;
    }
    assert_eq!(r.phase(), Phase::Finished);
    assert_eq!(at.elapsed_ns, r.readout().elapsed_ns);
    h.command(&map, &mut r, "!r")?;
    assert_eq!(r.readout().elapsed_ns, 0);
    assert!(r.context().finish.is_none());
    Ok(())
}
