//! Release captures use the same Play, world streaming and instanced actor
//! pipeline as the window. All race positions come from real movement on
//! the start platform. Only the test commands and camera angle are staged.
use super::*;
use anyhow::Context;
use carve_net::{Input, TickInput};
use carve_sim::{UserCmd, game::Phase};
use std::path::PathBuf;

fn outfit(tag: &str, map: &str, game: bool) -> Result<Options> {
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../artifacts/wave1/renders");
    let path = PathBuf::from(std::env::var("MAPS")?).join(format!("{map}.bsp"));
    let mut args = vec![
        "--no-config".into(),
        "--no-cfg".into(),
        path.into(),
        "--no-cache".into(),
        "--size".into(),
        "1920x1080".into(),
        "--render".into(),
        out.join(format!("{tag}.png")).into(),
    ];
    if game {
        args.extend(["--game".into(), std::env::var_os("CSS").context("CSS")?])
    } else {
        args.extend(["--no-game".into(), "--no-props".into()])
    }
    Options::parse(args)?.context("missing options")
}
fn stage(o: Options, gpu: &Gpu, target: &Target) -> Result<Play> {
    let mut play = settle(o, gpu, &mut None, Instant::now())?;
    let t = Instant::now();
    while play.world.pending() {
        play.draw(gpu, &target.color, &target.depth, None)?;
        gpu.drain()?;
        ensure!(
            t.elapsed() < Duration::from_secs(180),
            "stream did not settle"
        );
    }
    Ok(play)
}
fn grid(play: &mut Play) -> Result<(f32, u32)> {
    let l = play.game.fixture_local()?;
    l.server.enable_event("race")?;
    let me = l.id();
    assert_eq!(me, 0);
    for i in 1..32 {
        l.server.join(&format!("Runner {i:02}"), false)?;
    }
    for i in 0..32 {
        l.server.command(i, "!race")?;
    }
    l.server.command(me, "!race start")?;
    for _ in 0..500 {
        l.server.tick(&[]);
        if l.server
            .standings(me)
            .is_some_and(|g| g.phase == carve_net::group::Stage::Running)
        {
            break;
        }
    }
    ensure!(
        l.server
            .standings(me)
            .is_some_and(|g| g.rows.len() == 32 && g.phase == carve_net::group::Stage::Running),
        "grid synchronization"
    );
    let yaw = l.view()?.player.yaw;
    let rate = l.server.host.physics().rate;
    Ok((yaw, rate.ticks(1.95)))
}
fn movement(play: &mut Play, yaw: f32, tick: u32) -> Result<()> {
    let l = play.game.fixture_local()?;
    let cmd: [_; 32] = std::array::from_fn(|i| {
        let p = l.server.session(i)?;
        let column = ((i * 13) % 31) as f32 - 15.;
        let wait = if i == 0 { 112 } else { 44 + (i * 7 % 5) * 8 };
        Some(TickInput {
            tick,
            missing: false,
            line: None,
            input: Input {
                view_epoch: p.runner.view_epoch,
                cmd: UserCmd {
                    yaw: if i == 0 || tick > wait as u32 + 49 {
                        yaw
                    } else {
                        yaw + column * 2.35
                    },
                    buttons: if i % 5 == 1 && tick == wait as u32 + 34 {
                        carve_sim::buttons::JUMP
                    } else {
                        0
                    },
                    forward: if tick > wait as u32 { 400. } else { 0. },
                    ..Default::default()
                },
            },
        })
    });
    let stats = l.server.tick(&cmd);
    assert_eq!((stats.players, stats.errors, stats.overflows), (32, 0, 0));
    let view = l.view()?;
    let pos = view.player.eye();
    play.eye = Some([pos.x, pos.y, pos.z + 20., 15., yaw]);
    play.game.view = view;
    play.game.ticks += 1;
    Ok(())
}
#[test]
#[ignore = "W1-M19/B03. Requires MAPS, CSS and Vulkan. Set CARVE_GHOST_BENCH=1 for the timed run."]
fn wave1_ghosts() -> Result<()> {
    let gpu = Gpu::new(&Instance::default(), None, true)?;
    let target = Target::new(&gpu, 1920, 1080)?;
    let o = outfit("06-race", "surf_me", true)?;
    let mut play = stage(o.clone(), &gpu, &target)?;
    let (yaw, base) = grid(&mut play)?;
    for tick in 1..=base {
        movement(&mut play, yaw, tick)?;
        play.actors.sample(&play.game);
    }
    let draw = |play: &mut Play| -> Result<_> {
        let id = play.draw(&gpu, &target.color, &target.depth, None)?;
        ensure!(
            play.actors.ghost_draws() == 1 && play.actors.ghost_count == 31,
            "frame {}: {} ghosts in {} draws",
            play.game.ticks,
            play.actors.ghost_count,
            play.actors.ghost_draws()
        );
        Ok(id)
    };
    draw(&mut play)?;
    gpu.drain()?;
    save(&o, &target, &gpu)?;
    let info = gpu.adapter.get_info();
    println!(
        "W1-M19 {} {} 1920x1080 textured surf_me {} Hz, phase {:?}, {} active ghosts in {} instanced draw, {} total, errors {}",
        info.name,
        info.driver_info,
        play.game.physics.rate.label(),
        play.game.view.hud.phase,
        play.actors.ghost_count,
        play.actors.ghost_draws(),
        play.ui.draws,
        gpu.errors()
    );
    assert_ne!(play.game.view.hud.phase, Phase::Practice);
    if std::env::var("CARVE_GHOST_BENCH").as_deref() == Ok("1") {
        for _ in 0..48 {
            draw(&mut play)?;
        }
        gpu.drain()?;
        let mut prior = None;
        let mut tick = 0;
        let mut samples = Vec::with_capacity(360);
        let dt = play.game.physics.rate.interval().as_nanos() as u64;
        let start = Instant::now();
        for n in 1..=360 {
            let before = Instant::now();
            let elapsed = n * 1_000_000_000u64 / 360;
            while (tick + 1) * dt <= elapsed {
                tick += 1;
                movement(&mut play, yaw, base + tick as u32)?;
            }
            let id = draw(&mut play)?;
            if let Some(prev) = prior.replace(id) {
                gpu.device.poll(PollType::Wait {
                    submission_index: Some(prev),
                    timeout: None,
                })?;
            }
            samples.push(before.elapsed());
        }
        gpu.drain()?;
        let wall = start.elapsed().as_secs_f64();
        samples.sort_unstable();
        println!(
            "W1-B03 360 frames in {wall:.6} s, {:.2} FPS incl {tick} × 32 local simulation steps, p50 {:.3} ms p99 {:.3} ms, errors {}",
            360. / wall,
            samples[179].as_secs_f64() * 1000.,
            samples[356].as_secs_f64() * 1000.,
            gpu.errors()
        );
    }
    Ok(())
}
