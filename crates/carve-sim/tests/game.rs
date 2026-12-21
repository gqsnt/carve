use anyhow::Result;
use carve_bsp::{
    Entities,
    collision::{CollisionBuilder, EPSILON, Level, PLAYER_SOLID, SOLID, TRIGGER},
};
use carve_sim::{game::*, *};

fn test_map(source: &str, items: &[(u32, u32, Bounds)]) -> Result<Map> {
    let mut b = CollisionBuilder::default();
    for &(entity, contents, bounds) in items {
        b.cuboid(bounds, contents, entity)?;
    }
    Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(source.as_bytes().to_vec())?,
        models: vec![],
    })
}

fn slab(z: f32, top: f32) -> Bounds {
    Bounds::new(Vec3::new(-100., -100., z), Vec3::new(100., 100., top))
}

fn runner() -> Player {
    Player {
        position: Vec3::Z * EPSILON,
        ground: Some(0),
        ..Player::default()
    }
}

#[test]
fn filter_window_only_resets_a_lingering_runner_and_allocates_nothing() -> Result<()> {
    let map = test_map(
        r#"
        { "classname" "worldspawn" }
        { "classname" "trigger_multiple" "spawnflags" "1" "wait" "0.01"
          "OnTrigger" "!activator,AddOutput,targetname late,0.09,-1"
          "OnTrigger" "!activator,AddOutput,targetname clear,0.10,-1" }
        { "classname" "trigger_teleport" "spawnflags" "1" "filtername" "window" "target" "back" }
        { "classname" "filter_activator_name" "targetname" "window" "filtername" "late" }
        { "classname" "info_teleport_destination" "targetname" "back" "origin" "300 0 32" "angles" "0 120 0" }
    "#,
        &[
            (0, SOLID, slab(-64., 0.)),
            (1, TRIGGER, slab(2., 4.)),
            (2, TRIGGER, slab(0., 2.)),
        ],
    )?;
    assert_eq!(map.stats.actions, 2);
    let mut stall = runner();
    let mut jump = runner();
    let mut a = MapState::default();
    let mut b = a.clone();
    let info = allocation_counter::measure(|| {
        for tick in 0..2000 {
            let r = map.step(&Physics::BHOP, &mut stall, &mut a, UserCmd::default());
            if tick <= 9 {
                assert_eq!(r.teleported, tick == 9);
            }
            if tick == 9 {
                assert!(r.reset_view);
                assert_eq!(stall.yaw, 120.);
                assert_eq!(stall.position.x, 300.);
            }
            let cmd = UserCmd {
                buttons: buttons::JUMP,
                ..UserCmd::default()
            };
            let r = map.step(&Physics::BHOP, &mut jump, &mut b, cmd);
            assert!(!r.teleported && !r.overflow);
            assert_eq!(jump.position.x, 0.);
        }
    });
    assert_eq!(info.count_total, 0);
    assert_eq!(a.overflows + b.overflows, 0);
    assert_eq!(a.targetname(&map), "clear");
    Ok(())
}

#[test]
fn boost_gravity_transient_crossing_and_activator_switches() -> Result<()> {
    // The thin trigger must be completely traversed in one command at 4000 u/s.
    let fast = Physics {
        max_velocity: 10000.,
        ..Physics::SURF
    };
    let map = test_map(
        r#"
        { "classname" "worldspawn" }
        { "classname" "trigger_multiple" "spawnflags" "1"
          "OnStartTouch" "!activator,AddOutput,basevelocity 200 0 0,0,-1"
          "OnEndTouch" "!activator,AddOutput,gravity 0.25,0,-1"
          "OnTrigger" "gate,Enable,,0,1" }
        { "classname" "func_brush" "targetname" "gate" "StartDisabled" "1" }
    "#,
        &[
            (
                1,
                TRIGGER,
                Bounds::point(Vec3::ZERO).expand(Vec3::new(1., 50., 50.)),
            ),
            (
                2,
                SOLID,
                Bounds::point(Vec3::new(180., 0., 0.)).expand(Vec3::splat(1.)),
            ),
        ],
    )?;
    let mut p = Player {
        position: -Vec3::X * 30.,
        velocity: Vec3::X * 4000.,
        ..Player::default()
    };
    let mut a = MapState::default();
    let b = MapState::default();
    map.step(&fast, &mut p, &mut a, UserCmd::default());
    assert_eq!(p.gravity, 0.25);
    assert_eq!(p.velocity.x, 4000.);
    let wall = |s: &MapState| {
        map.world(s)
            .trace(
                Vec3::ZERO,
                Vec3::X * 200.,
                Physics::SURF.body.hull(false),
                PLAYER_SOLID,
            )
            .hit()
    };
    assert!(wall(&a) && !wall(&b));
    map.step(&fast, &mut p, &mut a, UserCmd::default());
    assert_eq!(p.velocity.x, 4201.5);
    assert_eq!(p.velocity.z, -15.);
    Ok(())
}

#[test]
fn landmark_and_angle_preservation_retain_velocity() -> Result<()> {
    for (flags, landmark, expected, yaw) in [
        (1, "", 500., 45.),
        (33, "", 500., 10.),
        (1, "relative", 502., 10.),
    ] {
        let map = test_map(
            &format!(
                r#"
        {{ "classname" "worldspawn" }}
        {{ "classname" "trigger_teleport" "spawnflags" "{flags}" "target" "goal" "landmark" "{landmark}" }}
        {{ "classname" "info_teleport_destination" "targetname" "goal" "origin" "500 0 0" "angles" "0 45 0" }}
        {{ "classname" "info_landmark" "targetname" "relative" "origin" "-1 0 0" }}
        "#
            ),
            &[(1, TRIGGER, slab(-8., 8.))],
        )?;
        let mut p = Player {
            velocity: Vec3::X * 100.,
            ..Player::default()
        };
        let r = map.step(
            &Physics::BHOP,
            &mut p,
            &mut MapState::default(),
            UserCmd::look(0., 10.),
        );
        assert!(r.teleported);
        assert_eq!(p.yaw, yaw);
        assert_eq!(p.position.x, expected);
        assert_eq!(p.velocity, Vec3::new(100., 0., -8.));
    }
    Ok(())
}

#[test]
fn separate_door_grace_double_landing_and_button() -> Result<()> {
    for class in ["func_door", "func_button"] {
        let map = test_map(
            &format!(
                r#"
            {{"classname" "worldspawn"}}
            {{"classname" "{class}" "origin" "0 0 -4" "spawnflags" "1024" "movedir" "90 0 0"}}
            {{"classname" "trigger_teleport" "spawnflags" "1" "target" "back"}}
            {{"classname" "info_teleport_destination" "targetname" "back" "origin" "400 0 16"}}
        "#
            ),
            &[(1, SOLID, slab(-8., 0.)), (2, TRIGGER, slab(-60., -10.))],
        )?;
        assert!(map.block(1));
        let cfg = Physics::BHOP;
        let mut a = MapState::default();
        let mut b = MapState::default();
        let mut p = Player {
            ground: Some(1),
            ..runner()
        };
        let mut q = p;
        for i in 0..14 {
            let r = map.step(&cfg, &mut p, &mut a, UserCmd::default());
            assert_eq!(r.block_reset, i == 13);
            let cmd = UserCmd {
                buttons: if i > 0 { buttons::JUMP } else { 0 },
                ..UserCmd::default()
            };
            assert!(!map.step(&cfg, &mut q, &mut b, cmd).teleported);
        }
        assert_eq!(p.position.x, 400.);
        assert_eq!(p.velocity.z, 0., "a dwell reset starts at rest");
        assert_eq!(q.position.x, 0.);
        // After the grace window, a second approach reaches the two-unit
        // support probe at z=1.1 without colliding with the block face.
        for (z, vz) in [(4., -286.), (4.080_001, -294.)] {
            let mut falling = Player {
                position: Vec3::Z * z,
                velocity: Vec3::Z * vz,
                ..q
            };
            let step = map.step(&cfg, &mut falling, &mut b.clone(), UserCmd::default());
            assert!(step.block_reset);
            assert_eq!(falling.position, Vec3::new(400., 0., 16.));
            assert_eq!(falling.velocity, Vec3::Z * (vz - 8.));
            assert!(!falling.grounded());
        }
        let mut repeated = false;
        for _ in 0..75 {
            if map
                .step(&cfg, &mut q, &mut b, UserCmd::default())
                .block_reset
            {
                repeated = true;
                break;
            }
        }
        assert!(repeated);
        assert_eq!(q.position.x, 400.);
    }
    Ok(())
}

#[test]
fn recursive_relays_are_bounded_and_reported() -> Result<()> {
    let map = test_map(
        r#"
        { "classname" "worldspawn" }
        { "classname" "trigger_multiple" "spawnflags" "1" "OnTrigger" "loop,Trigger,,0,-1" }
        { "classname" "logic_relay" "targetname" "loop" "OnTrigger" "!self,Trigger,,0,-1" }
    "#,
        &[(1, TRIGGER, slab(-2., 2.))],
    )?;
    let mut io = MapState::default();
    let r = map.step(&Physics::BHOP, &mut runner(), &mut io, UserCmd::default());
    assert!(r.overflow && r.fired <= 512 && io.overflows > 0);
    Ok(())
}

#[test]
fn push_ledge_retains_the_vector_then_folds_before_clamp() -> Result<()> {
    let map = test_map(
        r#"{ "classname" "worldspawn" }
        { "classname" "trigger_push" "speed" "5000" "pushdir" "0 0 0" "spawnflags" "1" }"#,
        &[
            (0, SOLID, slab(-32., 0.)),
            (
                1,
                TRIGGER,
                Bounds::new(Vec3::new(16., -64., 0.), Vec3::new(92., 64., 96.)),
            ),
        ],
    )?;
    let cfg = Physics {
        run_speed: 250.,
        ..Physics::SURF
    };
    let mut p = Player {
        velocity: Vec3::X * 250.,
        position: Vec3::new(-2., 0., EPSILON),
        ..runner()
    };
    let cmd = UserCmd {
        forward: 400.,
        ..UserCmd::default()
    };
    let mut io = MapState::default();
    for _ in 0..2 {
        map.step(&cfg, &mut p, &mut io, cmd);
        assert!(p.grounded() && p.base_active);
        assert_eq!(p.base_velocity.x, 5000.);
        assert_eq!(p.velocity.x, 250.);
    }
    map.step(&cfg, &mut p, &mut io, cmd);
    assert!(!p.grounded() && !p.base_active);
    assert_eq!(p.base_velocity.x, 5000.);
    assert_eq!(p.velocity, Vec3::new(250., 0., -6.));
    let exit = p;
    let mut fast = Player::from_words(p.words()).unwrap();
    let mut fast_io = io.clone();
    map.step(&cfg, &mut p, &mut io, cmd);
    assert_eq!(p.base_velocity, Vec3::ZERO);
    assert_eq!(p.velocity, Vec3::new(3500., 0., -18.));
    assert_eq!(p.position.x - exit.position.x, 52.5);
    map.step(
        &Physics {
            max_velocity: 10000.,
            ..cfg
        },
        &mut fast,
        &mut fast_io,
        cmd,
    );
    assert_eq!(fast.velocity.x, 250. + 5000. * (1. + 0.5 * cfg.rate.dt()));
    map.step(&cfg, &mut p, &mut io, cmd);
    assert_eq!(p.velocity, Vec3::new(3500., 0., -30.));
    Ok(())
}

#[test]
fn push_lifts_off_ground_and_hurt_respects_cooldown() -> Result<()> {
    let map = test_map(
        r#"
        { "classname" "worldspawn" }
        { "classname" "trigger_push" "spawnflags" "1" "speed" "1000" "pushdir" "-90 0 0" }
        { "classname" "trigger_hurt" "spawnflags" "1" "damage" "80" }
        { "classname" "trigger_gravity" "spawnflags" "1" "gravity" "0.5" }
    "#,
        &[
            (0, SOLID, slab(-40., 0.)),
            (1, TRIGGER, slab(0., 2.)),
            (2, TRIGGER, slab(0., 2.)),
            (3, TRIGGER, slab(0., 2.)),
        ],
    )?;
    let mut p = runner();
    let mut io = MapState::default();
    map.step(&Physics::BHOP, &mut p, &mut io, UserCmd::default());
    assert_eq!(p.base_velocity.z, 1000.);
    assert_eq!(p.position.z, 1. + EPSILON);
    assert_eq!(io.health, 60.);
    assert!(!p.grounded());
    assert_eq!(p.gravity, 0.5);
    map.step(&Physics::BHOP, &mut p, &mut io, UserCmd::default());
    assert_eq!(io.health, 60.);
    Ok(())
}

#[test]
fn observed_arrivals_need_a_unique_absolute_destination() -> Result<()> {
    for duplicate in [false, true] {
        let source = r#"{ "classname" "worldspawn" }
            { "classname" "info_teleport_destination" "targetname" "exit" "origin" "2 4 200" }
            { "classname" "trigger_teleport" "spawnflags" "1" "target" "exit"
              "OnEndTouch" "!activator,AddOutput,basevelocity 0 200 0,0,-1" }"#;
        let second = r#"{ "classname" "trigger_teleport" "target" "exit" "spawnflags" "1" }"#;
        let map = test_map(
            &format!("{source}{}", if duplicate { second } else { "" }),
            &[],
        )?;
        let mut p = Player {
            position: Vec3::new(2., 4., 200.),
            ..Player::default()
        };
        let mut io = MapState::default();
        assert_eq!(map.observe_arrival(&Physics::BHOP, &mut io, p), !duplicate);
        map.step(&Physics::BHOP, &mut p, &mut io, UserCmd::default());
        assert_eq!(p.velocity.y, if duplicate { 0. } else { 201. });
        p.position.z += 1000.;
        assert!(!map.observe_arrival(&Physics::BHOP, &mut io, p));
    }
    Ok(())
}

#[test]
fn relative_teleport_uses_trigger_center_and_stops_every_entrant() -> Result<()> {
    let source = br#"
    { "classname" "worldspawn" }
    { "classname" "trigger_teleport_relative" "spawnflags" "1" "model" "*1"
      "origin" "20 30 180" "teleportoffset" "0 0 -232" }
    "#;
    // The trigger origin is not necessarily the center of the solid.
    let contact = Bounds::point(Vec3::new(47., 28., 240.)).expand(Vec3::new(80., 64., 4.));
    let mut b = CollisionBuilder::default();
    b.cuboid(contact, TRIGGER, 1)?;
    let model = |entity| carve_bsp::Model {
        bounds: contact,
        origin: Vec3::new(20., 30., 180.),
        entity: Some(entity),
        rotation: Default::default(),
        head: 0,
        faces: 0..0,
    };
    let map = Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(source.to_vec())?,
        models: vec![model(0), model(1)],
    })?;
    for dx in [-34., 0., 11., 70.] {
        let mut p = Player {
            position: Vec3::new(47. + dx, 28., 178.),
            velocity: Vec3::new(85., 140., -120.),
            ..Player::default()
        };
        let res = map.step(
            &Physics::SURF,
            &mut p,
            &mut MapState::default(),
            UserCmd::look(-15., 34.),
        );
        assert!(res.teleported && !res.reset_view);
        assert_eq!(p.position, Vec3::new(47., 28., 8.));
        assert_eq!(p.velocity, Vec3::ZERO);
        assert_eq!((p.pitch, p.yaw), (-15., 34.));
    }
    Ok(())
}

#[test]
fn surf_autohop_is_local_filtered_and_rewinds_with_contacts() -> Result<()> {
    let map = test_map(
        r#"
          { "classname" "worldspawn" }
          { "classname" "trigger_multiple" "targetname" "AutoHop-Zone" "spawnflags" "1"
            "OnTrigger" "!activator,AddOutput,targetname seen,0,-1" }
          { "classname" "trigger_multiple" "targetname" "zone_autobhop" "spawnflags" "1"
            "filtername" "none" }
          { "classname" "filter_activator_name" "targetname" "none" "filtername" "unknown" }
          { "classname" "trigger_multiple" "targetname" "tp_bhop" "spawnflags" "1" }
        "#,
        &[
            (0, SOLID, slab(-64., 0.)),
            (
                1,
                TRIGGER,
                Bounds::new(Vec3::new(-100., -40., 0.), Vec3::new(-20., 40., 18.)),
            ),
            (2, TRIGGER, slab(0., 18.)),
            (3, TRIGGER, slab(0., 18.)),
        ],
    )?;
    assert_eq!(map.stats.autohop_zones, 2);
    let cfg = Physics::SURF;
    assert!(!cfg.autobhop);
    for (x, style, should) in [
        (-50., Style::Normal, true),
        (50., Style::Normal, false),
        (-50., Style::Scroll, false),
    ] {
        let mut p = runner();
        p.position.x = x;
        p.style = style;
        let mut io = MapState::default();
        map.step(&cfg, &mut p, &mut io, UserCmd::default());
        if x < 0. {
            assert_eq!(io.targetname(&map), "seen");
        }
        let mut checkpoint = vec![];
        io.write_checkpoint(&mut checkpoint)?;
        let mut other = map
            .read_checkpoint(&mut checkpoint.as_slice())
            .ok_or_else(|| anyhow::anyhow!("contact round trip"))?;
        p.old_buttons |= buttons::JUMP;
        let mut q = p;
        let cmd = UserCmd {
            buttons: buttons::JUMP,
            ..p.look()
        };
        let result = map.step(&cfg, &mut p, &mut io, cmd);
        assert_eq!(result.movement.jumped, should);
        assert_eq!(map.step(&cfg, &mut q, &mut other, cmd), result);
        assert_eq!(q, p);
        assert_eq!(io, other);
    }
    Ok(())
}

#[test]
fn momentum_prespeed_caps_horizontal_only_and_only_on_flagged_exit() -> Result<()> {
    for flags in [1, 8193] {
        let map = test_map(
            &format!(
                r#"
            {{ "classname" "worldspawn" }}
            {{ "classname" "trigger_momentum_timer_start" "speed_limit" "350" "spawnflags" "{flags}" }}
            "#
            ),
            &[(1, TRIGGER, slab(-200., 200.))],
        )?;
        let limit = flags == 8193;
        assert_eq!(map.stats.speed_limits, usize::from(limit));
        assert_eq!(map.markers[0].speed_limit, if limit { 350. } else { 0. });
        for rate in TickRate::ALL {
            let cfg = Physics {
                rate,
                ..Physics::SURF
            };
            let mut p = Player {
                velocity: Vec3::new(600., 800., 300.),
                ..Player::default()
            };
            let mut io = MapState::default();
            let mut z = p.velocity.z;
            let mut left = false;
            for _ in 0..20 {
                map.step(&cfg, &mut p, &mut io, UserCmd::default());
                z -= cfg.gravity * rate.dt();
                if p.position.y > 116. {
                    left = true;
                    break;
                }
                assert_eq!(p.speed(), 1000.);
            }
            assert!(left);
            assert_eq!(p.velocity.z, z);
            if limit {
                assert!(p.speed() <= 350.);
                assert!(
                    (p.velocity.truncate() - Vec3::new(210., 280., 0.).truncate()).length()
                        < 0.0001
                );
            } else {
                assert_eq!(p.speed(), 1000.);
            }
        }
    }
    Ok(())
}

#[test]
fn use_opens_only_reachable_fragile_panes_and_is_per_runner() -> Result<()> {
    for (flags, health, material, x, opens) in [
        (0, 1, 0, 66., true),
        (0, 1, 0, 88., false),
        (1, 1, 0, 66., false),
        (0, 2, 0, 66., false),
        (0, 1, 1, 66., false),
    ] {
        let map = test_map(
            &format!(
                r#"
                {{ "classname" "worldspawn" }}
                {{ "classname" "func_breakable" "material" "{material}" "health" "{health}" "spawnflags" "{flags}"
                   "OnBreak" "!activator,AddOutput,targetname open,0,-1" }}
            "#
            ),
            &[
                (0, SOLID, slab(-60., 0.)),
                (
                    1,
                    SOLID,
                    Bounds::new(Vec3::new(x, -24., 16.), Vec3::new(x + 2., 24., 100.)),
                ),
            ],
        )?;
        let mut p = runner();
        let other = MapState::default();
        let mut a = other.clone();
        let hit = |io: &MapState| {
            map.world(io)
                .trace(
                    Vec3::Z,
                    Vec3::new(120., 0., 1.),
                    Body::Css.hull(false),
                    PLAYER_SOLID,
                )
                .hit()
        };
        assert!(hit(&a));
        map.step(
            &Physics::BHOP,
            &mut p,
            &mut a,
            UserCmd {
                buttons: buttons::USE,
                ..UserCmd::default()
            },
        );
        assert_eq!(hit(&a), !opens);
        assert!(hit(&other));
        assert_eq!(a.targetname(&map) == "open", opens);
        let mut state = Vec::new();
        a.write_checkpoint(&mut state)?;
        let b = map
            .read_checkpoint(&mut state.as_slice())
            .ok_or_else(|| anyhow::anyhow!("invalid checkpoint"))?;
        assert_eq!(hit(&b), !opens);
        assert_eq!(map.brush_changes(&b).next(), opens.then_some((1, false)));
    }
    Ok(())
}

#[test]
fn no_jump_and_speed_are_private_restorable_and_leave_the_clock_alone() -> Result<()> {
    for value in [0.999999, 0.5, 3.] {
        let map = test_map(
            &format!(
                r#"
            {{"classname" "worldspawn"}}
            {{"classname" "trigger_multiple" "spawnflags" "4097"
              "OnStartTouch" "nojump,modifyspeed,{value},0,-1"
              "OnStartTouch" "!activator,AddOutput,targetname test,0.02,-1"
              "OnEndTouch" "nojump,modifyspeed,1,0,-1"}}
            {{"classname" "player_speedmod" "spawnflags" "4" "targetname" "nojump"}}
            {{"classname" "trigger_multiple" "targetname" "nojump"}}
        "#
            ),
            &[(0, SOLID, slab(-10., 0.)), (1, TRIGGER, slab(0., 2.))],
        )?;
        assert_eq!(map.stats.speed_modifiers, 2);
        let mut io = MapState::default();
        let mut p = runner();
        let cfg = Physics::BHOP;
        let cmd = UserCmd {
            buttons: buttons::JUMP | buttons::FORWARD,
            forward: 400.,
            ..UserCmd::default()
        };
        map.step(&cfg, &mut p, &mut io, UserCmd::default());
        assert_eq!(io.speed_scale(), value);
        assert_eq!(io.suppressed(), buttons::JUMP);
        let mut blob = vec![];
        io.write_checkpoint(&mut blob)?;
        let mut replay = map
            .read_checkpoint(&mut &blob[..])
            .ok_or_else(|| anyhow::anyhow!("lost speed state"))?;
        let mut q = p;
        assert!(
            map.step(&cfg, &mut runner(), &mut MapState::default(), cmd)
                .movement
                .jumped
        );
        let result = map.step(&cfg, &mut p, &mut io, cmd);
        assert!(!result.movement.jumped);
        assert_ne!(p.old_buttons & buttons::JUMP, 0);
        assert_eq!(result, map.step(&cfg, &mut q, &mut replay, cmd));
        assert_eq!(p, q);
        assert_eq!(p.velocity.x, 5. * (0.01 * value) * 260.);
        assert_ne!(io.targetname(&map), "test");
        map.step(&cfg, &mut p, &mut io, cmd);
        assert_eq!(io.targetname(&map), "test");
        // EndTouch restores both the movement rate and the button mask.
        p.position.x = 150.;
        map.step(&cfg, &mut p, &mut io, UserCmd::default());
        assert_eq!(io.speed_scale(), 1.);
        assert_eq!(io.suppressed(), 0);
    }
    Ok(())
}

#[test]
fn movement_triggers_force_crouch_and_can_disable_step_up() -> Result<()> {
    let make = |flags| {
        test_map(
            &format!(
                r#"
        {{"classname" "worldspawn"}}
        {{"classname" "trigger_playermovement" "spawnflags" "{flags}"}}
    "#
            ),
            &[
                (0, SOLID, slab(-10., 0.)),
                (1, TRIGGER, slab(0., 2.)),
                (
                    0,
                    SOLID,
                    Bounds::new(Vec3::new(17., -30., -10.), Vec3::new(30., 30., 12.)),
                ),
            ],
        )
    };
    for flags in [1, 129, 2177] {
        let map = make(flags)?;
        let cfg = Physics::BHOP;
        let mut io = MapState::default();
        let mut p = runner();
        for _ in 0..50 {
            map.step(&cfg, &mut p, &mut io, UserCmd::default());
        }
        assert_eq!(p.ducked, flags == 2177);
        p.velocity.x = 250.;
        let result = map.step(&cfg, &mut p, &mut io, UserCmd::default());
        assert_eq!(result.movement.step_height > 11., flags == 1);
        assert_eq!(p.position.z > 11., flags == 1);
        p.position.x = -150.;
        p.velocity = Vec3::ZERO;
        for _ in 0..40 {
            map.step(&cfg, &mut p, &mut io, UserCmd::default());
        }
        assert!(!p.ducked);
    }
    Ok(())
}

#[test]
fn css_eye_clearance_changes_the_view_but_not_the_physical_hull() -> Result<()> {
    for rate in TickRate::ALL {
        let cfg = Physics {
            rate,
            ..Physics::BHOP
        };
        for (crouch, roof) in [(false, 70.), (true, 54.)] {
            let map = test_map(
                r#"{ "classname" "worldspawn" }"#,
                &[(0, SOLID, slab(-128., 0.)), (0, SOLID, slab(roof, 96.))],
            )?;
            let height = if crouch { 47. } else { 64. };
            let cmd = UserCmd {
                buttons: if crouch { buttons::DUCK } else { 0 },
                ..Default::default()
            };
            let mut p = Player {
                ducked: crouch,
                eye_height: height,
                old_buttons: cmd.buttons,
                ..runner()
            };
            let mut io = MapState::default();
            let start = p.position;
            map.step(&cfg, &mut p, &mut io, cmd);
            assert_eq!(p.position, start);
            assert_eq!(p.eye_height, roof - 12. - 2. * EPSILON);
            assert_eq!(p.ducked, crouch);
            assert_eq!(
                Body::Standard.view_limit(&map.world(&io), start, crouch, height),
                if crouch { 46. } else { 64. }
            );
            p.mode = MoveMode::Noclip;
            map.step(&cfg, &mut p, &mut io, cmd);
            assert_eq!(p.eye_height, height);

            let top = cfg.body.hull(crouch).max.z;
            let against = Vec3::Z * (roof - top - EPSILON);
            let world = map.world(&io);
            assert_eq!(
                cfg.body.view_limit(&world, against, crouch, height),
                top - 12.
            );
            assert_eq!(
                cfg.body.view_limit(&world, against, crouch, top - 5.),
                top - 5.
            );
            assert_eq!(
                cfg.body
                    .view_limit(&world, against + Vec3::Z, crouch, height),
                top - 12.
            );
        }
    }
    Ok(())
}

fn elevator(high: f32, ceiling: f32) -> Result<Map> {
    test_map(
        &format!(
            r#"
       {{ "classname" "worldspawn" }}
       {{ "classname" "trigger_multiple" "spawnflags" "1"
          "OnStartTouch" "lift,Open,,0.05,1"
          "OnStartTouch" "lift,Close,,0.45,1" }}
       {{ "classname" "func_movelinear" "targetname" "lift"
          "movedir" "-90 0 0" "movedistance" "{high}" "speed" "100"
          "OnFullyOpen" "!activator,AddOutput,targetname at_top,0,-1"
          "OnFullyClosed" "!activator,AddOutput,targetname back,0,-1" }}
    "#
        ),
        &[
            (0, SOLID, slab(ceiling, ceiling + 32.)),
            (1, TRIGGER, slab(1., 2.)),
            (2, SOLID, slab(-8., 0.)),
        ],
    )
}

#[test]
fn elevator_rides_are_independent_reversible_and_allocation_free() -> Result<()> {
    let map = elevator(16., 128.)?;
    assert_eq!(map.stats.linear_movers, 1);
    let mut rider = runner();
    let mut state = MapState::default();
    let waiting = state.clone();
    let mut checkpoint = Vec::with_capacity(MapState::MAX_CHECKPOINT);
    let (mut correction, mut rewound) = (rider, waiting.clone());
    // Compare the entire moving trace with a world built at the exact
    // target height. On the 74-unit ray the input fraction can round.
    let mut reference = Vec::new();
    for z in 0..=16 {
        let mut b = CollisionBuilder::default();
        b.cuboid(slab(z as f32 - 8., z as f32), SOLID, 2)?;
        reference.push(b.finish().trace(
            Vec3::Z * 64.,
            -Vec3::Z * 10.,
            Bounds::point(Vec3::ZERO),
            PLAYER_SOLID,
        ));
    }
    let info = allocation_counter::measure(|| {
        for t in 1..=90 {
            let out = map.step(&Physics::BHOP, &mut rider, &mut state, UserCmd::default());
            assert!(!out.overflow);
            let z = match t {
                1..=5 => 0,
                6..=21 => t - 5,
                22..=45 => 16,
                46..=61 => 61 - t,
                _ => 0,
            } as f32;
            assert_eq!(rider.position, Vec3::Z * (z + EPSILON), "tick {t}");
            assert_eq!(rider.ground, Some(2));
            assert_eq!(
                state.targetname(&map),
                match t {
                    1..=20 => "",
                    21..=60 => "at_top",
                    _ => "back",
                }
            );
            let probe = |s: &MapState| {
                map.world(s).trace(
                    Vec3::Z * 64.,
                    -Vec3::Z * 10.,
                    Bounds::point(Vec3::ZERO),
                    PLAYER_SOLID,
                )
            };
            assert_eq!(probe(&state), reference[z as usize]);
            assert_eq!(probe(&waiting), reference[0]);
            let vertical = map.world(&state).trace(
                Vec3::Z * 64.,
                -Vec3::Z * 64.,
                Bounds::point(Vec3::ZERO),
                PLAYER_SOLID,
            );
            assert_eq!(vertical.end.z, z + EPSILON);
            assert_eq!(
                map.brush_offsets(&state).next(),
                (z != 0.).then_some((2, Vec3::Z * z))
            );
            if t == 12 {
                correction = rider;
                state.write_checkpoint(&mut checkpoint).unwrap();
                rewound = map.read_checkpoint(&mut checkpoint.as_slice()).unwrap();
            } else if t > 12 {
                map.step(
                    &Physics::BHOP,
                    &mut correction,
                    &mut rewound,
                    UserCmd::default(),
                );
                assert_eq!(correction, rider);
                assert_eq!(state, rewound);
            }
        }
    });
    assert_eq!(info.count_total, 0);
    Ok(())
}

#[test]
fn a_blocked_platform_can_reverse_without_crushing_the_rider() -> Result<()> {
    for (ceiling, peak) in [(71., 8.), (160., 40.)] {
        let map = elevator(75., ceiling)?;
        let mut rider = runner();
        let mut io = MapState::default();
        for t in 1..=85 {
            map.step(&Physics::BHOP, &mut rider, &mut io, UserCmd::default());
            let expected = ((t - 5) as f32).clamp(0., peak) - ((t - 45) as f32).clamp(0., peak);
            assert_eq!(rider.position.z, expected + EPSILON, "tick {t}");
            assert_eq!(rider.ground, Some(2));
            assert!(rider.position.z + 62. < ceiling);
            assert_ne!(io.targetname(&map), "at_top");
        }
        assert_eq!(io.targetname(&map), "back");
    }
    Ok(())
}

#[test]
fn a_horizontal_brush_pushes_a_standing_player_off_the_swept_path() -> Result<()> {
    let map = test_map(
        r#"
       { "classname" "worldspawn" }
       { "classname" "trigger_multiple" "spawnflags" "1" "OnStartTouch" "gate,Open,,0,1" }
       { "classname" "func_movelinear" "targetname" "gate"
          "movedir" "0 0 0" "movedistance" "64" "speed" "100" }
    "#,
        &[
            (0, SOLID, slab(-20., 0.)),
            (1, TRIGGER, slab(20., 24.)),
            (
                2,
                SOLID,
                Bounds::new(Vec3::new(-48., -32., 0.), Vec3::new(-32., 32., 80.)),
            ),
        ],
    )?;
    let mut io = MapState::default();
    let mut player = runner();
    for t in 1..=66 {
        map.step(&Physics::BHOP, &mut player, &mut io, UserCmd::default());
        let x = player.position.x;
        assert!(
            x >= ((t - 17) as f32).clamp(0., 48.) && x <= ((t - 16) as f32).clamp(0., 49.),
            "t={t} x={x}"
        );
        assert_eq!(player.velocity, Vec3::ZERO);
    }
    let h = map.world(&io).trace(
        Vec3::new(-70., 0., 12.),
        Vec3::new(80., 0., 12.),
        Bounds::point(Vec3::ZERO),
        PLAYER_SOLID,
    );
    assert_eq!(h.entity, 2);
    assert!((h.end.x - (16. - EPSILON)).abs() < 0.00001);
    Ok(())
}

#[test]
fn conveyor_refreshes_support_then_hands_off_momentum_once_even_after_rewind() -> Result<()> {
    let map = test_map(
        r#"
        { "classname" "worldspawn" }
        { "classname" "func_conveyor" "speed" "400" "movedir" "0 0 0" }
    "#,
        &[(1, SOLID, slab(-16., 0.))],
    )?;
    assert_eq!(map.stats.conveyors, 1);
    for rate in TickRate::ALL {
        let cfg = Physics {
            rate,
            ..Physics::SURF
        };
        let mut io = MapState::default();
        let mut p = Player {
            ground: Some(1),
            ..runner()
        };
        let mut x = 0.;
        let info = allocation_counter::measure(|| {
            for _ in 0..64 {
                x += 400. * rate.dt();
                map.step(&cfg, &mut p, &mut io, UserCmd::default());
                assert_eq!(p.position.x, x);
                assert_eq!(p.velocity.x, 0.);
                if !p.grounded() {
                    break;
                }
                assert_eq!(p.ground, Some(1));
            }
        });
        assert_eq!(info.count_total, 0);
        assert!(x >= 116. && !p.grounded());
        let mut blob = vec![];
        io.write_checkpoint(&mut blob)?;
        let mut corrected = map
            .read_checkpoint(&mut blob.as_slice())
            .ok_or_else(|| anyhow::anyhow!("belt impulse missing"))?;
        let mut other = p;
        for _ in 0..64 {
            let input = UserCmd::default();
            let a = map.step(&cfg, &mut p, &mut io, input);
            let b = map.step(&cfg, &mut other, &mut corrected, input);
            assert_eq!(a, b);
            assert_eq!(io, corrected);
            assert_eq!(p, other);
            assert_eq!(p.velocity.x, 400. * (1. + 0.5 * rate.dt()));
        }
    }
    Ok(())
}

#[test]
fn conveyors_accept_an_active_push_and_respect_visual_and_default_speeds() -> Result<()> {
    for (flags, speed) in [(0, 100.), (1, 0.)] {
        let map = test_map(
            &format!(
                r#"
            {{ "classname" "worldspawn" }}
            {{ "classname" "func_conveyor" "speed" "0" "movedir" "0 90 0" "spawnflags" "{flags}" }}
            {{ "classname" "trigger_push" "speed" "50" "pushdir" "0 0 0" "spawnflags" "1" }}
        "#
            ),
            &[(1, SOLID, slab(-16., 0.)), (2, TRIGGER, slab(4., 12.))],
        )?;
        let mut p = Player {
            ground: Some(1),
            ..runner()
        };
        let mut io = MapState::default();
        for n in 1..=12 {
            map.step(&Physics::BHOP, &mut p, &mut io, UserCmd::default());
            assert_eq!(p.ground, Some(1));
            assert_eq!(p.base_velocity, Vec3::X * 50.);
            assert!((p.position.x - (n - 1) as f32 * 0.5).abs() < 0.0001);
            assert!((p.position.y - n as f32 * speed * 0.01).abs() < 0.0001);
            assert_eq!(p.velocity, Vec3::ZERO);
        }
    }
    Ok(())
}

#[test]
fn pressure_delay_survives_rewind_and_releases_only_one_runner() -> Result<()> {
    let map = test_map(
        r#"
        { "classname" "worldspawn" }
        { "classname" "func_breakable" "material" "1" "health" "1" "spawnflags" "4"
          "pressuredelay" "0.10" "OnBreak" "!activator,AddOutput,gravity 0.25,0,-1" }
    "#,
        &[(1, SOLID, slab(-16., 0.))],
    )?;
    assert_eq!(map.stats.contact_panels, 1);
    for rate in TickRate::ALL {
        let cfg = Physics {
            rate,
            ..Physics::BHOP
        };
        let mut p = Player {
            ground: Some(1),
            ..runner()
        };
        let mut io = MapState::default();
        for _ in 0..rate.ticks(0.10) {
            let step = map.step(&cfg, &mut p, &mut io, UserCmd::default());
            assert_eq!(step.fired, 0);
            assert_eq!(p.ground, Some(1));
        }
        let mut data = vec![];
        io.write_checkpoint(&mut data)?;
        let mut corrected = map
            .read_checkpoint(&mut data.as_slice())
            .ok_or_else(|| anyhow::anyhow!("pressure checkpoint"))?;
        let mut other = p;
        let info = allocation_counter::measure(|| {
            for i in 0..48 {
                let cmd = UserCmd::default();
                let a = map.step(&cfg, &mut p, &mut io, cmd);
                let b = map.step(&cfg, &mut other, &mut corrected, cmd);
                assert_eq!(a, b);
                assert_eq!(a.fired, if i == 0 { 2 } else { 0 });
                assert_eq!(io, corrected);
                assert_eq!(p, other);
                assert_eq!(p.gravity, 0.25);
                assert_eq!(p.ground, None);
            }
        });
        assert_eq!(info.count_total, 0);
        assert!(p.position.z < -1.);
        assert_eq!(map.brush_changes(&io).next(), Some((1, false)));
        let separate = MapState::default();
        assert_eq!(map.brush_changes(&separate).next(), None);
        assert!(
            map.world(&separate)
                .trace(Vec3::Z, -Vec3::Z, cfg.body.hull(false), PLAYER_SOLID)
                .hit()
        );
    }
    Ok(())
}

#[test]
fn break_touch_uses_only_the_chosen_slide_and_preclip_speed() -> Result<()> {
    for (flags, health, height, speed, opens) in [
        (2, 1, 80., 260., true),
        (2, 2, 80., 260., true),
        (2, 1, 80., 70., false),
        (2, 3, 80., 260., false),
        (3, 1, 80., 260., false),
        (4, 1, 80., 260., false),
        // A step landing on the breakable itself counts as a touch.
        (2, 1, 12., 260., true),
    ] {
        let map = test_map(
            &format!(
                r#"
            {{ "classname" "worldspawn" }}
            {{ "classname" "func_breakable" "material" "1" "health" "{health}" "spawnflags" "{flags}" }}
        "#
            ),
            &[
                (0, SOLID, slab(-16., 0.)),
                (
                    1,
                    SOLID,
                    Bounds::new(Vec3::new(17., -90., 0.), Vec3::new(21., 90., height)),
                ),
            ],
        )?;
        let mut io = MapState::default();
        let mut p = Player {
            velocity: Vec3::X * speed,
            ..runner()
        };
        for _ in 0..3 {
            map.step(&Physics::BHOP, &mut p, &mut io, UserCmd::default());
        }
        assert_eq!(
            map.brush_changes(&io).next().is_some(),
            opens,
            "{flags} {health} {height} {speed}"
        );
    }
    // Low path hits the panel, high path lands on a taller solid behind
    // it. Neither the final hull nor the successful path touches the panel.
    let m = test_map(
        r#"
        { "classname" "worldspawn" }
        { "classname" "func_breakable" "material" "1" "health" "1" "spawnflags" "2" }
        "#,
        &[
            (0, SOLID, slab(-16., 0.)),
            (
                1,
                SOLID,
                Bounds::new(Vec3::new(17., -90., 0.), Vec3::new(18., 90., 12.)),
            ),
            (
                0,
                SOLID,
                Bounds::new(Vec3::new(18., -90., 0.), Vec3::new(64., 90., 14.)),
            ),
        ],
    )?;
    let mut p = Player {
        velocity: Vec3::X * 260.,
        ..runner()
    };
    let mut io = MapState::default();
    let step = m.step(&Physics::BHOP, &mut p, &mut io, UserCmd::default());
    assert!(p.position.z >= 14. && p.position.x >= 2.);
    assert_eq!(step.movement.impact.entity, 0);
    assert_eq!(m.brush_changes(&io).next(), None);
    Ok(())
}

fn gate(flags: u32) -> Result<Map> {
    test_map(
        &format!(
            r#"
    {{"classname" "worldspawn"}}
    {{"classname" "func_door_rotating" "origin" "0 -40 0" "spawnflags" "{flags}"
      "speed" "500" "distance" "90" "wait" "0.12"
      "OnOpen" "!activator,AddOutput,targetname opening,0,-1"
      "OnFullyOpen" "!activator,AddOutput,targetname open,0,-1"
      "OnClose" "!activator,AddOutput,targetname closing,0,-1"
      "OnFullyClosed" "!activator,AddOutput,targetname shut,0,-1" }}
    "#
        ),
        &[
            (0, SOLID, slab(-8., 0.)),
            (
                1,
                SOLID,
                Bounds::new(Vec3::new(-1., -40., 0.), Vec3::new(1., 40., 80.)),
            ),
        ],
    )
}
#[test]
fn doors_swing_away_from_either_side_then_return_with_exact_rewind() -> Result<()> {
    let map = gate(1024)?;
    assert_eq!(map.stats.rotating_doors, 1);
    let mut buffer = Vec::with_capacity(MapState::MAX_CHECKPOINT);
    for side in [-1., 1.] {
        let mut p = Player {
            position: Vec3::new(side * 17.125, 0., EPSILON),
            velocity: Vec3::X * (-200. * side),
            ..runner()
        };
        let mut state = MapState::default();
        let other = state.clone();
        let ray = |s: &MapState| {
            map.world(s).trace(
                Vec3::new(-64., 0., 42.),
                Vec3::new(64., 0., 42.),
                Bounds::point(Vec3::ZERO),
                PLAYER_SOLID,
            )
        };
        assert_eq!(ray(&state).entity, 1);
        let info = allocation_counter::measure(|| {
            for t in 0..=50 {
                let step = map.step(&Physics::BHOP, &mut p, &mut state, UserCmd::default());
                assert!(!step.overflow);
                let angle = match t {
                    0..=18 => 5. * t as f32,
                    19..=29 => 90.,
                    30..=47 => 5. * (47 - t) as f32,
                    _ => 0.,
                } * side;
                assert_eq!(
                    map.moved_brushes(&state).next(),
                    (angle != 0.).then_some((1, angle)),
                    "t {t}"
                );
                assert_eq!(
                    state.targetname(&map),
                    match t {
                        0..=17 => "opening",
                        18..=29 => "open",
                        30..=46 => "closing",
                        _ => "shut",
                    },
                    "t {t}"
                );
                if t == 18 {
                    assert_eq!(ray(&state).fraction, 1.);
                    let (r, shift) = map.brush_pose(1, None, &state, 1.);
                    assert!(
                        (r * Vec3::new(0., 40., 0.) + shift - Vec3::new(-80. * side, -40., 0.))
                            .length()
                            < 0.0001
                    );
                    let (r, shift) = map.brush_pose(1, None, &state, 0.5);
                    let tip = r * Vec3::new(0., 40., 0.) + shift;
                    assert!((tip.distance(Vec3::new(0., -40., 0.)) - 80.).abs() < 0.0001);
                    assert_eq!(
                        map.world(&state)
                            .trace(
                                Vec3::new(-40. * side, -80., 42.),
                                Vec3::new(-40. * side, 0., 42.),
                                Bounds::point(Vec3::ZERO),
                                PLAYER_SOLID
                            )
                            .entity,
                        1
                    );
                }
                assert_eq!(ray(&other).entity, 1);
                buffer.clear();
                state.write_checkpoint(&mut buffer).unwrap();
                let restored = map.read_checkpoint(&mut buffer.as_slice()).unwrap();
                assert_eq!(restored, state);
                state = restored;
            }
        });
        assert_eq!(info.count_total, 0);
        assert_eq!(ray(&state), ray(&other));
    }
    Ok(())
}

#[test]
fn use_only_gates_reopen_on_obstruction_and_reject_invalid_ghost_angles() -> Result<()> {
    let map = gate(256)?;
    let mut state = MapState::default();
    let mut p = Player {
        position: Vec3::new(-23., 0., EPSILON),
        velocity: Vec3::X * 200.,
        ..runner()
    };
    for _ in 0..30 {
        map.step(
            &Physics::BHOP,
            &mut p,
            &mut state,
            UserCmd {
                forward: 400.,
                ..UserCmd::default()
            },
        );
    }
    assert!(p.position.x < -17.);
    assert_eq!(state.targetname(&map), "");
    let activate = UserCmd {
        buttons: buttons::USE,
        ..UserCmd::default()
    };
    map.step(&Physics::BHOP, &mut p, &mut state, activate);
    assert_eq!(state.targetname(&map), "opening");
    for _ in 0..18 {
        map.step(&Physics::BHOP, &mut p, &mut state, UserCmd::default());
    }
    assert_eq!(map.moved_brushes(&state).next(), Some((1, -90.)));
    p.position.x = 0.;
    let mut reopened = false;
    for _ in 0..70 {
        map.step(&Physics::BHOP, &mut p, &mut state, UserCmd::default());
        let overlap = map.world(&state).trace(
            p.position,
            p.position,
            Physics::BHOP.body.hull(false),
            PLAYER_SOLID,
        );
        assert!(!overlap.start_solid);
        reopened |= state.targetname(&map) == "opening";
    }
    assert!(reopened);
    p.position.x = -61.;
    for _ in 0..70 {
        map.step(&Physics::BHOP, &mut p, &mut state, UserCmd::default());
    }
    assert_eq!(state.targetname(&map), "shut");
    map.replay_offsets(&mut state, &[(1, -90.)])?;
    assert_eq!(map.moved_brushes(&state).next(), Some((1, -90.)));
    for angle in [91., -90.1, f32::NAN] {
        assert!(map.replay_offsets(&mut state, &[(1, angle)]).is_err());
    }
    assert!(
        gate(256 | 16)?
            .replay_offsets(&mut state, &[(1, -45.)])
            .is_err()
    );
    assert!(
        elevator(100., 180.)?
            .replay_offsets(&mut state, &[(2, -45.)])
            .is_err()
    );
    Ok(())
}

#[test]
fn movement_rule_priority_takeoff_cap_and_overlap() -> Result<()> {
    use ZoneKind::*;
    use buttons::{DUCK, JUMP};
    let map = test_map(
        r#"{ "classname" "worldspawn" }"#,
        &[(0, SOLID, slab(-16., 0.))],
    )?;
    let zone = |kind, number| Zone {
        track: 0,
        kind,
        number,
        branch: 0,
        meta: Default::default(),
        brush: 0,
        bounds: slab(-4., 100.),
        spawn: None,
        speed_limit: 0.,
    };
    let compile = |zones| CourseRules::compile(&map, 0, Pose::default(), false, zones);
    let mut start = zone(Start, 0);
    start.speed_limit = 350.;
    let timer_start = compile(vec![start])?;
    start.meta.phys_clamp = 350.;
    let launch = compile(vec![start])?;
    assert_ne!(timer_start.digest(), launch.digest());
    for (revision, rules, expected) in [
        (SimRevision::V1, &launch, 800.),
        (SimRevision::V2, &timer_start, 800.),
        (SimRevision::V2, &launch, 350.),
    ] {
        let cfg = Physics {
            revision,
            ..Physics::SURF
        };
        let mut p = Player {
            position: Vec3::Z * 32.,
            velocity: Vec3::X * 800.,
            ..Default::default()
        };
        let counts = allocation_counter::measure(|| {
            map.step_course(
                &cfg,
                Some(rules),
                &mut p,
                &mut MapState::default(),
                UserCmd::default(),
            );
        });
        assert_eq!(counts.count_total, 0);
        assert_eq!(p.speed(), expected);
    }
    let auto = compile(vec![
        zone(AutoBhop, 1),
        zone(AutoBhop, 2),
        zone(Stage, 2),
        zone(Start, 0),
        zone(Start, 1),
    ])?;
    let mut over = auto.zones.clone();
    over.push(zone(NoBhop, 1));
    let denied = compile(over)?;
    assert_ne!(auto.digest(), denied.digest());
    let enc = denied.encode();
    assert_eq!(
        CourseRules::decode(&map, &enc).map(|r| r.digest()),
        Some(denied.digest())
    );
    for i in 0..enc.len() {
        assert!(CourseRules::decode(&map, &enc[..i]).is_none());
    }
    assert!(compile(vec![zone(AutoBhop, 1); 2]).is_err());
    let mut timer = zone(AntiPrespeed, 3);
    timer.speed_limit = 100.;
    let timer_only = compile(vec![timer])?;
    timer.meta.phys_clamp = 175.;
    let clamp = compile(vec![timer])?;
    assert_ne!(timer_only.digest(), clamp.digest());
    for rate in TickRate::ALL {
        let cfg = Physics {
            rate,
            ..Physics::SURF
        };
        for (rules, style, held, duck, jump, speed) in [
            (None, Style::Normal, false, false, true, 312.),
            (None, Style::Normal, true, false, false, 0.),
            (Some(&auto), Style::Normal, true, false, true, 800.),
            (Some(&auto), Style::Normal, true, true, true, 800.),
            (Some(&auto), Style::Scroll, true, false, false, 0.),
            (Some(&auto), Style::Scroll, false, false, true, 300.),
            (Some(&denied), Style::Normal, true, true, false, 0.),
            (Some(&denied), Style::Normal, false, false, true, 312.),
            (Some(&timer_only), Style::Normal, false, false, true, 312.),
            (Some(&clamp), Style::Normal, false, false, true, 175.),
        ] {
            let cmd = UserCmd {
                buttons: JUMP | if duck { DUCK } else { 0 },
                ..Default::default()
            };
            let mut p = Player {
                old_buttons: if held { cmd.buttons } else { 0 },
                style,
                ducked: duck,
                velocity: Vec3::X * 800.,
                ..runner()
            };
            let mut state = MapState::default();
            let counts = allocation_counter::measure(|| {
                let r = map.step_course(&cfg, rules, &mut p, &mut state, cmd);
                assert_eq!(r.movement.jumped, jump, "{style:?} {held} {duck}");
                assert_ne!(p.old_buttons & JUMP, 0);
                if jump {
                    // Source clamps the full vector after StartGravity.
                    let len = Vec3::new(800., 0., -400. * cfg.rate.dt()).length();
                    let expected = if speed == 312. || speed == 300. {
                        800. * (speed / len)
                    } else {
                        speed
                    };
                    assert_eq!(p.speed(), expected);
                } else {
                    assert!(p.speed() < 312.)
                }
            });
            assert_eq!(counts.count_total, 0);
        }
        let mut p = Player {
            ground: None,
            position: Vec3::Z * 32.,
            velocity: Vec3::X * 800.,
            ..runner()
        };
        let r = map.step_course(
            &cfg,
            Some(&auto),
            &mut p,
            &mut MapState::default(),
            UserCmd {
                buttons: JUMP,
                ..Default::default()
            },
        );
        assert!(!r.movement.jumped);
        assert_eq!(p.speed(), 800.);
    }
    Ok(())
}

#[test]
fn switching_tools_changes_ground_speed_and_preserves_cooldown() -> Result<()> {
    let floor = Bounds::new(Vec3::splat(-8000.), Vec3::new(8000., 8000., 0.));
    let map = test_map(r#"{ "classname" "worldspawn" }"#, &[(0, SOLID, floor)])?;
    for rate in TickRate::ALL {
        for equalize_weapon_speed in [false, true] {
            let physics = Physics {
                rate,
                equalize_weapon_speed,
                ..Physics::BHOP
            };
            let mut p = runner();
            let mut io = MapState::default();
            for (selection, active, expected) in [
                (0, Weapon::Empty, 260.),
                (Equip::Knife.bits(), Weapon::Knife, 250.),
                (Equip::Scout.bits(), Weapon::Scout, 260.),
                (Equip::Glock.bits(), Weapon::Glock, 250.),
                (Equip::Usp.bits(), Weapon::Usp, 250.),
                (Equip::Drop.bits(), Weapon::Empty, 260.),
                (Equip::Secondary.bits(), Weapon::Usp, 250.),
                (Equip::Last.bits(), Weapon::Empty, 260.),
            ] {
                for tick in 0..rate.ticks(0.5) {
                    let cmd = UserCmd {
                        forward: 400.,
                        buttons: if tick == 0 { selection } else { 0 },
                        ..Default::default()
                    };
                    map.step(&physics, &mut p, &mut io, cmd);
                    assert_eq!(p.equipment.active, active);
                    assert_eq!(Player::from_words(p.words()), Some(p));
                }
                let target = if equalize_weapon_speed {
                    260.
                } else {
                    expected
                };
                assert!(
                    (p.velocity.x - target).abs() < 0.001,
                    "{rate:?} {active:?} {:?}",
                    p.velocity
                );
            }
            for i in 0..=rate.ticks(1.25) {
                let cmd = UserCmd {
                    buttons: buttons::ATTACK
                        | match i {
                            0 => Equip::Scout.bits(),
                            1 => Equip::Knife.bits(),
                            _ => 0,
                        },
                    ..Default::default()
                };
                let attack = map.step(&physics, &mut p, &mut io, cmd).movement.attack;
                assert_eq!(
                    attack,
                    if i == 0 {
                        Weapon::Scout
                    } else if i == rate.ticks(1.25) {
                        Weapon::Knife
                    } else {
                        Weapon::Empty
                    }
                );
                assert_eq!(Player::from_words(p.words()), Some(p));
            }
        }
    }
    Ok(())
}

const CRASH: &str = r#"
    {"classname" "worldspawn"}
    {"classname" "func_door" "origin" "0 0 -4" "spawnflags" "1024" "movedir" "90 0 0"}
    {"classname" "trigger_teleport" "spawnflags" "1" "target" "back"}
    {"classname" "info_teleport_destination" "targetname" "back" "origin" "400 0 16"}
"#;

#[test]
fn static_wall_contact_preserves_the_archived_planes_and_moving_brush_inset() -> Result<()> {
    use carve_bsp::collision::Plane;
    for (class, inset) in [("func_wall", 0.5), ("func_wall", 0.), ("func_brush", 0.5)] {
        let extent = Vec3::splat(32.);
        let planes =
            [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z].map(|normal| Plane {
                normal,
                distance: 32. - inset,
            });
        let mut b = CollisionBuilder::default();
        b.convex(Bounds::new(-extent, extent), &planes, SOLID, 1)?;
        let text = format!(r#"{{"classname" "worldspawn"}} {{"classname" "{class}"}}"#);
        let current = Map::compile(Level {
            collision: b.finish(),
            entities: Entities::parse(text.into_bytes())?,
            models: vec![],
        })?;
        let old = current.replay_program(SimRevision::V1)?.unwrap();
        let state = MapState::default();
        let near = |map: &Map| {
            map.world(&state)
                .trace(
                    Vec3::Y * 80.,
                    Vec3::ZERO,
                    Body::Css.hull(false),
                    PLAYER_SOLID,
                )
                .end
                .y
        };
        let authored = 48. + EPSILON;
        assert_eq!(near(&old), authored - inset);
        assert_eq!(
            near(&current),
            if class == "func_wall" {
                authored
            } else {
                authored - inset
            }
        );
        assert_eq!(current.collision.content, old.collision.content);
    }
    Ok(())
}

fn tilted_block(normal: Vec3) -> Result<Map> {
    use carve_bsp::collision::Plane;
    let mut b = CollisionBuilder::default();
    let mut planes = [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z]
        .map(|normal| Plane {
            normal,
            distance: 48.,
        })
        .to_vec();
    planes.push(Plane {
        normal,
        distance: 0.,
    });
    b.convex(slab(-48., 48.), &planes, SOLID, 1)?;
    b.cuboid(slab(-80., -55.), TRIGGER, 2)?;
    Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(CRASH.as_bytes().to_vec())?,
        models: vec![],
    })
}

#[test]
fn uphill_block_retains_lateral_speed_and_grants_one_clean_takeoff() -> Result<()> {
    let n = Vec3::new(-0.28, 0., 0.96);
    let map = tilted_block(n)?;
    let start = Player {
        position: Vec3::new(-18., 0., 0.),
        velocity: Vec3::new(600., 0., -140.),
        ..Default::default()
    };
    let mut p = start;
    let mut io = MapState::default();
    let cmd = UserCmd {
        buttons: buttons::JUMP,
        ..Default::default()
    };
    let land = map.step(&Physics::BHOP, &mut p, &mut io, cmd);
    assert_eq!(land.movement.impact.normal, n);
    assert!(p.grounded() && land.movement.landed && !land.teleported);
    assert_eq!(p.velocity, Vec3::X * 600.);
    let at_contact = p.position - Vec3::Z * 0.1 + Vec3::X * 16.;
    assert!((n.dot(at_contact) - EPSILON).abs() < 0.00001);
    let leave = map.step(&Physics::BHOP, &mut p, &mut io, cmd);
    assert!(leave.movement.jumped && !p.grounded() && !leave.teleported);
    assert_eq!(p.velocity.x, 600.);

    // Non-aligned profiles keep ordinary slide projection.
    let mut unaligned = start;
    let physics = Physics {
        jump_align: false,
        ..Physics::BHOP
    };
    map.step(&physics, &mut unaligned, &mut MapState::default(), cmd);
    assert!(unaligned.velocity.x < 600.);

    // A downward support probe ends just inside the clearance band,
    // a glancing lateral sweep stopping there never crosses the plane.
    let io = MapState::default();
    let view = map.world(&io);
    let hull = physics.body.hull(false);
    let end = Vec3::new(-16., 0., EPSILON * 0.5 / n.z);
    assert!(
        view.trace(end + Vec3::Z * 2., end, hull, PLAYER_SOLID)
            .hit()
    );
    assert!(!view.trace(end - Vec3::X, end, hull, PLAYER_SOLID).hit());
    Ok(())
}

#[test]
fn crashing_into_a_tilted_door_without_ground_resets_the_runner() -> Result<()> {
    for normal in [Vec3::new(-1., 0., 1.).normalize(), Vec3::new(-0.8, 0., 0.6)] {
        let map = tilted_block(normal)?;
        let mut p = Player {
            position: Vec3::new(-18., 0., 0.),
            velocity: Vec3::new(600., 0., -140.),
            ..Default::default()
        };
        let result = map.step(
            &Physics::BHOP,
            &mut p,
            &mut MapState::default(),
            UserCmd::default(),
        );
        assert_eq!(result.movement.impact.entity, 1);
        assert_eq!(result.movement.impact.normal, normal);
        assert!(!result.movement.landed);
        assert!(result.block_reset && result.teleported, "{result:?}");
        assert_eq!(p.position, Vec3::new(400., 0., 16.));
        assert_eq!(p.velocity, Vec3::new(600., 0., -148.));
    }
    Ok(())
}

#[test]
fn rising_wall_arms_the_pit_for_a_later_support_probe_only_for_that_runner() -> Result<()> {
    let wall = Bounds::new(Vec3::new(0., -48., -48.), Vec3::new(48., 48., 10.));
    let map = test_map(CRASH, &[(1, SOLID, wall), (2, TRIGGER, slab(-80., -55.))])?;
    let mut p = Player {
        position: Vec3::new(-18., 0., 0.),
        velocity: Vec3::new(500., 0., 280.),
        ..Default::default()
    };
    let mut io = MapState::default();
    for i in 0..15 {
        let r = map.step(&Physics::BHOP, &mut p, &mut io, UserCmd::default());
        assert!(!r.teleported && !p.grounded());
        if i == 0 {
            assert_eq!(r.movement.impact.entity, 1);
            assert_eq!(p.velocity.x, 0.);
        }
    }
    let mut falling = Player {
        position: Vec3::new(2., 0., 14.),
        velocity: Vec3::new(23., 0., -286.),
        ..p
    };
    let mut clean = falling;
    let r = map.step(&Physics::BHOP, &mut falling, &mut io, UserCmd::default());
    assert!(r.block_reset);
    assert_eq!(falling.velocity, Vec3::new(23., 0., -294.));
    let r = map.step(
        &Physics::BHOP,
        &mut clean,
        &mut MapState::default(),
        UserCmd::default(),
    );
    assert!(!r.teleported && clean.grounded());
    Ok(())
}

fn panel(x: f32, y: f32) -> Bounds {
    Bounds::new(Vec3::new(x, y - 3., 32.), Vec3::new(x + 2., y + 3., 96.))
}

#[test]
fn utility_hitscan_obeys_reach_occlusion_flags_and_per_runner_state() -> Result<()> {
    for (select, x, blocked, breaks) in [
        (Equip::Glock, 500., false, true),
        (Equip::Usp, 4095., false, true),
        (Equip::Scout, 4097., false, false),
        (Equip::Glock, 500., true, false),
        (Equip::Knife, 63., false, true),
        (Equip::Knife, 65., false, false),
        (Equip::Drop, 38., false, false),
    ] {
        let map = test_map(
            r#"
            {"classname" "worldspawn"}
            {"classname" "func_breakable" "material" "0" "health" "1"
             "OnBreak" "!activator,AddOutput,targetname clear,0,-1"}
        "#,
            &[
                (0, SOLID, slab(-60., 0.)),
                (1, SOLID, panel(x, 0.)),
                (0, SOLID, panel(32., if blocked { 0. } else { 60. })),
            ],
        )?;
        let mut io = MapState::default();
        let mut p = runner();
        let cmd = UserCmd {
            buttons: buttons::ATTACK | select.bits(),
            ..Default::default()
        };
        let alloc = allocation_counter::measure(|| {
            let r = map.step(&Physics::BHOP, &mut p, &mut io, cmd);
            assert_eq!(r.glass_broken, breaks);
            assert!(!r.overflow);
        });
        assert_eq!(alloc.count_total, 0);
        assert_eq!(io.targetname(&map) == "clear", breaks);
        assert_eq!(map.brush_changes(&io).next() == Some((1, false)), breaks);
        assert_eq!(map.brush_changes(&MapState::default()).count(), 0);
    }
    Ok(())
}

#[test]
fn button_use_sweep_damage_touch_and_cooldown_are_distinct() -> Result<()> {
    for (flags, x, y, action, cover, press, damaged) in [
        (1024, 92., 0., buttons::USE, false, true, false),
        (1025, 84., 11., buttons::USE, false, true, false),
        (1024, 84., 11., buttons::USE, true, false, false),
        (1024, 108., 0., buttons::USE, false, false, false),
        (512, 60., 0., buttons::USE, false, false, false),
        (512, 500., 0., buttons::ATTACK, false, true, true),
        (1024, 60., 0., buttons::ATTACK, false, false, true),
        (256, 60., 0., buttons::USE, false, false, false),
        (256, 18., 0., 0, false, true, false),
        (1024, 18., 0., 0, false, false, false),
    ] {
        let map = test_map(
            &format!(
                r#"
            {{"classname" "worldspawn"}}
            {{"classname" "func_button" "spawnflags" "{flags}" "wait" "1"
            "OnDamaged" "!activator,AddOutput,gravity 0.5,0,-1"
            "OnPressed" "!activator,AddOutput,targetname pressed,0,-1"}}
        "#
            ),
            &[
                (0, SOLID, slab(-60., 0.)),
                (1, SOLID, panel(x, y)),
                (0, SOLID, panel(44., if cover { 0. } else { 64. })),
            ],
        )?;
        let mut p = runner();
        if action == 0 {
            p.velocity.x = 500.;
        }
        let mut io = MapState::default();
        let cmd = UserCmd {
            buttons: action | Equip::Glock.bits(),
            ..Default::default()
        };
        let r = map.step(&Physics::BHOP, &mut p, &mut io, cmd);
        assert_eq!(
            r.button_pressed == 1,
            press,
            "flags={flags} x={x} y={y} action={action} cover={cover}"
        );
        assert_eq!(io.targetname(&map) == "pressed", press);
        assert_eq!(p.gravity == 0.5, damaged);
        for i in 0..20 {
            let s = map.step(
                &Physics::BHOP,
                &mut p,
                &mut io,
                if i == 0 { UserCmd::default() } else { cmd },
            );
            assert_eq!(s.button_pressed, 0);
        }
    }
    Ok(())
}

#[test]
fn invisible_player_clip_guards_a_recessed_switch_but_does_not_absorb_use_or_shots() -> Result<()> {
    let map = test_map(
        r#"
        {"classname" "worldspawn"}
        {"classname" "func_button" "spawnflags" "1536"}
    "#,
        &[
            (0, carve_bsp::collision::PLAYERCLIP, panel(40., 0.)),
            (1, SOLID, panel(68., 0.)),
        ],
    )?;
    assert_eq!(
        map.world(&MapState::default())
            .trace(
                runner().eye(),
                runner().eye() + Vec3::X * 90.,
                Bounds::point(Vec3::ZERO),
                PLAYER_SOLID
            )
            .entity,
        0
    );
    for buttons in [buttons::USE, buttons::ATTACK | Equip::Usp.bits()] {
        let r = map.step(
            &Physics::BHOP,
            &mut runner(),
            &mut MapState::default(),
            UserCmd {
                buttons,
                ..Default::default()
            },
        );
        assert_eq!(r.button_pressed, 1);
    }
    Ok(())
}

#[test]
fn ambient_outputs_follow_regular_delay_and_fire_limits() -> Result<()> {
    let map = test_map(
        r#"
          {"classname" "worldspawn"}
          {"classname" "trigger_multiple" "spawnflags" "1" "wait" "0.01"
           "OnStartTouch" "hall,PlaySound,,0,-1"
           "OnTrigger" "hall,ToggleSound,,0.03,1"
           "OnStartTouch" "hall,StopSound,,0.03,-1"}
          {"classname" "ambient_generic" "targetname" "hall" "spawnflags" "16" "message" "local.wav"}
          {"classname" "func_brush" "targetname" "hall"}
        "#,
        &[(0, SOLID, slab(-64., 0.)), (1, TRIGGER, slab(2., 6.))],
    )?;
    let mut p = runner();
    let mut io = MapState::default();
    let cue = |action| Some(MapSound { entity: 2, action });
    let count = allocation_counter::measure(|| {
        for tick in 0..10 {
            let step = map.step(&Physics::BHOP, &mut p, &mut io, UserCmd::default());
            assert!(!step.overflow);
            let mut expected = [None; 8];
            match tick {
                0 => expected[0] = cue(SoundAction::Play),
                3 => {
                    expected[0] = cue(SoundAction::Stop);
                    expected[1] = cue(SoundAction::Toggle);
                }
                _ => {}
            }
            assert_eq!(step.sounds, expected, "tick {tick}");
        }
    });
    assert_eq!(count.count_total, 0);
    Ok(())
}

#[test]
fn noclip_reacts_to_triggers_by_default_and_honors_ignore_toggle() -> Result<()> {
    let map = test_map(
        r#"
          {"classname" "worldspawn"}
          {"classname" "trigger_multiple" "spawnflags" "1" "wait" "0"
           "OnStartTouch" "!activator,AddOutput,targetname tagged,0,-1"}
          {"classname" "trigger_hurt" "spawnflags" "1" "damage" "999"}
          {"classname" "trigger_teleport" "spawnflags" "1" "target" "dest"}
          {"classname" "info_teleport_destination" "targetname" "dest" "origin" "0 500 80"}
        "#,
        &[
            (0, SOLID, slab(-64., 0.)),
            (
                1,
                TRIGGER,
                Bounds::new(Vec3::new(96., -64., 0.), Vec3::new(160., 64., 128.)),
            ),
            (
                2,
                TRIGGER,
                Bounds::new(Vec3::new(192., -64., 0.), Vec3::new(256., 64., 128.)),
            ),
            (
                3,
                TRIGGER,
                Bounds::new(Vec3::new(288., -64., 0.), Vec3::new(352., 64., 128.)),
            ),
        ],
    )?;
    let fly = UserCmd {
        forward: 450.,
        ..Default::default()
    };
    let mut p = Player {
        position: Vec3::new(0., 0., 16.),
        mode: MoveMode::Noclip,
        ..runner()
    };
    let mut io = MapState::default();
    let mut teleported = false;
    for _ in 0..40 {
        let step = map.step(&Physics::SURF, &mut p, &mut io, fly);
        assert!(!step.died, "noclip should ignore trigger_hurt");
        assert_eq!(io.health, 100.);
        if step.teleported {
            teleported = true;
            break;
        }
    }
    assert_eq!(io.targetname(&map), "tagged");
    assert!(teleported, "default noclip must trigger map teleports");
    assert_eq!(p.position, Vec3::new(0., 500., 80.));

    // With noclip triggers toggled off, the same flight passes straight through.
    let mut p_off = Player {
        position: Vec3::new(0., 0., 16.),
        mode: MoveMode::Noclip,
        ..runner()
    };
    let mut io_off = MapState::default();
    io_off.set_noclip_triggers(true, false);
    assert!(io_off.noclip_ignore_triggers);
    for _ in 0..40 {
        let step = map.step(&Physics::SURF, &mut p_off, &mut io_off, fly);
        assert!(!step.died && !step.teleported);
    }
    assert_eq!(io_off.targetname(&map), "");
    assert!(p_off.position.x > 360.);
    Ok(())
}

#[test]
fn disabling_noclip_triggers_flushes_end_touch_and_v1_ignores_noclip_triggers() -> Result<()> {
    let map = test_map(
        r#"
          {"classname" "worldspawn"}
          {"classname" "trigger_multiple" "spawnflags" "4097"
           "OnStartTouch" "nojump,modifyspeed,0.5,0,-1"
           "OnEndTouch" "nojump,modifyspeed,1,0,-1"}
          {"classname" "player_speedmod" "spawnflags" "4" "targetname" "nojump"}
          {"classname" "trigger_push" "spawnflags" "1" "movedir" "0 0 0" "speed" "600"}
        "#,
        &[
            (0, SOLID, slab(-64., 0.)),
            (1, TRIGGER, slab(0., 32.)),
            (3, TRIGGER, slab(0., 32.)),
        ],
    )?;
    let mut p = Player {
        position: Vec3::new(0., 0., 16.),
        mode: MoveMode::Noclip,
        ..runner()
    };
    let mut io = MapState::default();
    let start_x = p.position.x;
    for _ in 0..10 {
        map.step(&Physics::BHOP, &mut p, &mut io, UserCmd::default());
    }
    assert_eq!(io.speed_scale(), 0.5);
    assert_eq!(io.suppressed(), buttons::JUMP);
    assert!(
        p.position.x - start_x >= 50.,
        "continuous trigger_push must displace stationary noclip player even with noclip friction"
    );

    // Toggling noclip triggers off while still inside the volume must run OnEndTouch.
    io.set_noclip_triggers(true, false);
    map.step(&Physics::BHOP, &mut p, &mut io, UserCmd::default());
    assert_eq!(io.speed_scale(), 1.);
    assert_eq!(io.suppressed(), 0);

    // SimRevision::V1 must preserve legacy noclip behavior exactly:
    // entering noclip while inside a modifyspeed trigger clears contacts without
    // firing OnEndTouch, and ignores trigger_push.
    let mut v1 = Physics::BHOP;
    v1.revision = SimRevision::V1;
    let mut p1 = runner();
    let mut io1 = MapState::default();
    map.step(&v1, &mut p1, &mut io1, UserCmd::default());
    assert_eq!(io1.speed_scale(), 0.5);
    p1.mode = MoveMode::Noclip;
    let x1 = p1.position.x;
    map.step(&v1, &mut p1, &mut io1, UserCmd::default());
    assert_eq!(
        io1.speed_scale(),
        0.5,
        "V1 noclip clears contacts without firing OnEndTouch"
    );
    assert_eq!(p1.position.x, x1);
    Ok(())
}
