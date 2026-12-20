use anyhow::{Context, Result};
use carve_db::{AdminPort, Sqlite, ZoneKind};
use carve_plugins::{Host, Phase, courses::Source};
use carve_server::Arena;
use carve_sim::{
    Bounds, Physics, Player, TickRate, UserCmd, Vec3, buttons,
    game::{Gate, Pose},
};
use std::{path::PathBuf, sync::Arc};

fn staged_map() -> Result<Arc<Arena>> {
    let path = PathBuf::from(std::env::var_os("MAPS").context("MAPS")?).join("surf_4am.bsp");
    Arena::open(&path, None)
}

// Recreate a legacy pair of editor marks without touching the player's
// database. A checkpoint and the NEXT stage occupied one box in stage 2.
fn recovered(arena: &Arena, physics: Physics) -> Result<Host> {
    let build = |db| {
        Host::new(
            &arena.map,
            physics,
            Box::new(db),
            &arena.name,
            arena.identity.directory,
            arena.identity.supplement,
        )
    };
    let mut native = build(Sqlite::memory()?)?;
    let layout = native.courses().track(0).context("native")?.digest();
    let mut zones = native.courses().zones();
    let point = Vec3::new(3728.354, -3952.414, -4799.9688);
    let bounds = Bounds::point(point + Vec3::Z * 48.).expand(Vec3::splat(64.));
    let stage = zones
        .iter_mut()
        .find(|z| z.track == 0 && z.kind == ZoneKind::Stage && z.number == 3)
        .context("stage 3")?;
    stage.bounds = bounds;
    stage.spawn = Some(Pose {
        position: point,
        ..Default::default()
    });
    let mut duplicate = *stage;
    duplicate.kind = ZoneKind::Checkpoint;
    duplicate.spawn = None;
    duplicate.number = 2;
    zones.push(duplicate);
    let mut db = Sqlite::memory()?;
    let map = db.map(&arena.name, arena.identity.directory)?;
    db.replace_zones(map, &zones)?;
    let mut host = build(db)?;
    assert_eq!(host.courses().source, Source::Recovered);
    assert_eq!(
        host.courses().track(0).context("recovered")?.digest(),
        layout
    );
    assert_eq!(host.storage().zones(map)?.len(), zones.len());
    let mut editor = native.join(&arena.map, "Editor", true)?;
    editor.player.position = point;
    native.command(&arena.map, &mut editor, "!zone cp 2")?;
    let before = native.courses().layout_digest();
    assert!(
        native
            .command(&arena.map, &mut editor, "!zone stage 3")
            .is_err()
    );
    assert_eq!(native.courses().layout_digest(), before);
    Ok(host)
}

#[test]
#[ignore = "read-only surf_4am BSP, set MAPS"]
fn surf_4am_full_run() -> Result<()> {
    let arena = staged_map()?;
    let map = &arena.map;
    for rate in TickRate::ALL {
        let physics = Physics {
            rate,
            ..Physics::SURF
        };
        let mut host = recovered(&arena, physics)?;
        let c = host.courses().track(0).context("main")?.clone();
        assert_eq!(c.zones[0].meta.phys_clamp, 350.);
        let second = c.gates[0];
        let mut r = host.join(map, "Runner", false)?;
        for ducked in [false, true] {
            host.command(map, &mut r, "!r")?;
            let mut clamped = false;
            for tick in 0..rate.ticks(5.) {
                // Hold an airborne diagonal start above the authored limit.
                let jump = rate.ticks(1.6);
                if (jump + 2..jump + 12).contains(&tick) {
                    r.player.velocity = Vec3::new(-225., -389.71, r.player.velocity.z);
                }
                let cmd = UserCmd {
                    forward: 400.,
                    yaw: 240.,
                    buttons: buttons::FORWARD | if tick == jump { buttons::JUMP } else { 0 },
                    ..r.player.look()
                };
                let step = host.step(map, &mut r, cmd)?;
                assert!(!step.teleported && !step.overflow && !r.context().invalid_prespeed);
                assert!(r.player.speed() <= 350.);
                if tick == jump + 5 {
                    println!(
                        "launch {tick} pos={:?} speed={} velocity={:?}",
                        r.player.position,
                        r.player.speed(),
                        r.player.velocity
                    );
                }
                clamped |= r.player.speed() > 349.99;
                if r.phase() == Phase::Running {
                    break;
                }
                assert_eq!(r.phase(), Phase::Ready);
            }
            assert!(clamped);
            assert_eq!(r.phase(), Phase::Running);
            assert_eq!(r.hud_facts().stage, 1);
            // Stage only the physical approaches. The map executes both
            // teleports, including every authored stage-2 failure return.
            let mut stage2 = None;
            for id in [2444, 2469, 2470, 2471, 2472, 2473, 2474, 2475, 2204] {
                let source = map.restart_source(id).context("missing trigger")?;
                let next = if id == 2204 { 3 } else { 2 };
                r.player = Player {
                    position: source.center(),
                    velocity: Vec3::new(900., 0., -180.),
                    ducked,
                    ..Default::default()
                };
                let mut departed = false;
                for tick in 0..rate.ticks(2.5) {
                    let before = r.hud_facts();
                    let cmd = UserCmd {
                        buttons: if ducked && tick < 3 {
                            buttons::DUCK
                        } else {
                            buttons::FORWARD
                        },
                        forward: if tick < 3 { 0. } else { 400. },
                        ..r.player.look()
                    };
                    let step = host.step(map, &mut r, cmd)?;
                    assert!(!step.overflow && !r.context().invalid_prespeed);
                    let hud = r.hud_facts();
                    assert_eq!(hud.phase, Phase::Running, "portal {id} t={tick}");
                    assert!(hud.elapsed_ns > before.elapsed_ns);
                    if tick < 2 {
                        assert!(
                            step.teleported && step.before_teleport.is_some(),
                            "trigger {id} step {tick}"
                        );
                        assert_eq!(r.player.ducked, ducked);
                        println!(
                            "surf_4am {} Hz trigger={id} t={tick} duck={ducked} end={:?} arrival={:?} stage={} split={} overflow={} phase={:?}",
                            rate.label(),
                            step.before_teleport,
                            r.player.position,
                            hud.stage,
                            hud.split_ns,
                            step.overflow,
                            hud.phase
                        );
                    }
                    if tick == 0 {
                        assert_eq!(hud.stage, before.stage);
                        continue;
                    }
                    assert_eq!(hud.stage, next);
                    assert_eq!(hud.comparison.context("split")?.gate, Gate::Stage(next));
                    if next == 3 {
                        assert!(hud.split_ns > stage2.context("prior split")?);
                        break;
                    }
                    assert_eq!(hud.split_ns, *stage2.get_or_insert(hud.split_ns));
                    let hull = physics.body.hull(r.player.ducked);
                    if tick == 1 {
                        // This BSP targets the trigger centre plus offset.
                        assert_eq!(r.player.position, Vec3::new(3424., -4000., -4780.));
                        assert!(c.contains(second, r.player.position, hull));
                        assert!(c.contains(second, Vec3::new(3424., -4000., -4808.), hull));
                        assert_eq!(r.player.speed(), 0.);
                    }
                    if !c.contains(second, r.player.position, hull) {
                        departed = true;
                        break;
                    }
                }
                assert!(next == 3 || departed, "stage 2 exit after {id}");
            }
            assert_eq!(r.hud_facts().stage, 3);
            // A genuine skip still fails at the very same destination.
            host.command(map, &mut r, "!r")?;
            for _ in 0..rate.ticks(5.) {
                host.step(
                    map,
                    &mut r,
                    UserCmd {
                        forward: 400.,
                        yaw: 240.,
                        buttons: buttons::FORWARD,
                        ..Default::default()
                    },
                )?;
                if r.phase() == Phase::Running {
                    break;
                }
            }
            assert_eq!(r.phase(), Phase::Running);
            r.player.position = map
                .restart_source(2204)
                .context("stage 3 trigger")?
                .center();
            for _ in 0..2 {
                host.step(map, &mut r, UserCmd::default())?;
            }
            assert_eq!(r.phase(), Phase::Invalid);
        }
    }
    Ok(())
}

#[test]
#[ignore = "read-only surf_4am BSP and retained full-run proof, set MAPS and CARVE_SURF_RUN"]
fn surf_4am_recorded_commands() -> Result<()> {
    let path = PathBuf::from(std::env::var_os("CARVE_SURF_LEVEL").context("CARVE_SURF_LEVEL")?);
    let mut arena = Arena::open(&path, None)?;
    Arc::get_mut(&mut arena).context("new arena")?.name = "surf_4am".into();
    let bytes = std::fs::read(std::env::var_os("CARVE_SURF_RUN").context("CARVE_SURF_RUN")?)?;
    let (proof, commands) = carve_plugins::cin::applied_commands(&arena.map, &bytes)?;
    assert_eq!((proof.run.board.stage, proof.run.board.track), (0, 0));
    let mut host = recovered(&arena, proof.manifest.physics)?;
    let mut r = host.join(&arena.map, "Runner", false)?;
    let mut stage = 1;
    for (i, cmd) in commands.into_iter().enumerate() {
        let step = host.step(&arena.map, &mut r, cmd)?;
        assert!(
            !step.overflow && r.phase() != Phase::Invalid,
            "invalid at {i}"
        );
        let hud = r.hud_facts();
        if hud.stage != stage {
            assert_eq!(hud.stage, stage + 1);
            stage = hud.stage;
            println!(
                "surf_4am cmd={} stage={stage} elapsed={} phase={:?}",
                i + 1,
                hud.elapsed_ns,
                hud.phase
            );
        }
    }
    println!(
        "full run {} Hz phase={:?} elapsed={} original={} position={:?}",
        proof.manifest.physics.rate.label(),
        r.phase(),
        r.hud_facts().elapsed_ns,
        proof.run.elapsed_ns,
        r.player.position
    );
    assert_eq!(r.phase(), Phase::Finished);
    assert_eq!(r.hud_facts().elapsed_ns, proof.run.elapsed_ns);
    Ok(())
}

fn lego2_runup() -> Result<(Arc<Arena>, Host, carve_plugins::Runner)> {
    use carve_sim::game::StartPolicy;
    let path = PathBuf::from(std::env::var_os("MAPS").context("MAPS")?).join("bhop_lego2.bsp");
    let arena = Arena::open(&path, None)?;
    let map = &arena.map;
    let cfg = Physics::BHOP;
    let mut host = Host::new(
        map,
        cfg,
        Box::new(Sqlite::memory()?),
        &arena.name,
        arena.identity.directory,
        arena.identity.supplement,
    )?;
    assert_eq!(host.courses().source, Source::Local);
    let mut r = host.join(map, "Runner", false)?;
    for track in [0, 1] {
        let c = host.courses().track(track).context("track")?;
        assert_eq!(c.start_policy(0), StartPolicy::SingleLaunchNoBhop);
        assert!(!c.floorless(0));
    }
    host.command(map, &mut r, "!r")?;
    for _ in 0..cfg.rate.ticks(2.) {
        assert_eq!(r.phase(), Phase::Idle);
        let cmd = r.player.look();
        host.step(map, &mut r, cmd)?;
        if r.player.grounded() {
            break;
        }
    }
    assert!(r.io.start_land_lock && r.player.grounded());
    // Build straight-line speed along the long side of the Start slab.
    let cap = r.player.style.ground_start_cap(cfg.run_speed);
    let origin = r.player.position;
    for _ in 0..50 {
        assert_eq!(r.phase(), Phase::Ready);
        if r.player.position.y <= origin.y - 65. {
            break;
        }
        let cmd = UserCmd {
            yaw: -90.,
            forward: 400.,
            buttons: buttons::FORWARD,
            ..r.player.look()
        };
        host.step(map, &mut r, cmd)?;
        assert!(r.player.grounded() && r.player.speed() <= cap);
    }
    // With no turn the run-up still stops just short of full run speed.
    assert!((cfg.run_speed - 1.0..=cfg.run_speed).contains(&r.player.speed()));
    Ok((arena, host, r))
}

#[test]
#[ignore = "read-only bhop_lego2 BSP, set MAPS"]
fn bhop_lego2_circle_prestrafe_before_first_jump() -> Result<()> {
    let (arena, mut host, mut r) = lego2_runup()?;
    let map = &arena.map;
    let cfg = Physics::BHOP;
    let cap = r.player.style.ground_start_cap(cfg.run_speed);
    // Curve right with W+D, keeping the wish direction 28 degrees
    // inside the turn. No spawn or velocity overrides.
    for _ in 0..48 {
        let v = r.player.velocity;
        let cmd = UserCmd {
            yaw: v.y.atan2(v.x).to_degrees() + 17.,
            forward: 400.,
            side: 400.,
            buttons: buttons::FORWARD | buttons::RIGHT,
            ..r.player.look()
        };
        assert!(!host.step(map, &mut r, cmd)?.movement.jumped);
        assert!(r.player.grounded() && r.player.speed() <= cap);
        assert_eq!((r.phase(), r.hud_facts().jumps), (Phase::Ready, 0));
    }
    let ground = r.player.speed();
    assert!(ground > 280.);
    for tick in 0..cfg.rate.ticks(1.) {
        let cmd = UserCmd {
            buttons: buttons::JUMP,
            ..r.player.look()
        };
        assert_eq!(host.step(map, &mut r, cmd)?.movement.jumped, tick == 0);
        assert!(!r.player.grounded() && r.player.speed() > 280.);
        assert_eq!(r.hud_facts().jumps, 1);
        if r.phase() == Phase::Running {
            println!(
                "bhop_lego2 {} Hz ground={ground:.3} exit={:.3} J1 ticks={}",
                cfg.rate.label(),
                r.player.speed(),
                tick + 1
            );
            assert!(!r.context().invalid_prespeed);
            return Ok(());
        }
        assert_eq!(r.phase(), Phase::Ready);
    }
    anyhow::bail!("no Start exit on the circle jump")
}

#[test]
#[ignore = "read-only bhop_lego2 BSP, set MAPS"]
fn bhop_lego2_first_strafe_from_spawn() -> Result<()> {
    let (arena, mut host, mut r) = lego2_runup()?;
    let map = &arena.map;
    let cfg = Physics::BHOP;
    let (mut reference, mut io) = (r.player, r.io.clone());
    let runup = r.player.speed();
    let mut first = None;
    for i in 0..cfg.rate.ticks(1.) {
        let v = r.player.velocity;
        let right = i % 2 == 0;
        let cmd = UserCmd {
            yaw: v.y.atan2(v.x).to_degrees(),
            side: if right { 400. } else { -400. },
            buttons: if right { buttons::RIGHT } else { buttons::LEFT }
                | if i == 0 { buttons::JUMP } else { 0 },
            ..r.player.look()
        };
        map.step(&cfg, &mut reference, &mut io, cmd);
        let step = host.step(map, &mut r, cmd)?;
        assert_eq!(step.movement.jumped, i == 0);
        assert_eq!(reference.words(), r.player.words(), "tick {i}");
        assert!(
            !r.player.grounded() && r.hud_facts().jumps == 1,
            "tick {i} {:?} speed {}",
            r.player.position,
            r.player.speed()
        );
        first.get_or_insert(r.player.speed());
        if r.phase() == Phase::Running {
            println!(
                "bhop_lego2 {} Hz runup={} first={} exit={} airborne_ticks={} elapsed_ns={}",
                cfg.rate.label(),
                runup,
                first.context("takeoff")?,
                r.player.speed(),
                i + 1,
                r.hud_facts().elapsed_ns
            );
            assert!(first.context("takeoff")? > cfg.run_speed && r.player.speed() > 350.);
            assert!(!r.context().invalid_prespeed);
            return Ok(());
        }
        assert_eq!(r.phase(), Phase::Ready);
    }
    anyhow::bail!("no Start exit on jump 1")
}
