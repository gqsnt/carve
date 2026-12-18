//! Release captures use the same Play, world streaming and instanced actor
//! pipeline as the window. All race positions come from real movement on
//! the start platform. Only the test commands and camera angle are staged.
use super::*;
use anyhow::Context;
use carve_net::{Input, TickInput};
use carve_sim::{UserCmd, game::Phase};
use std::path::PathBuf;

fn outfit(tag: &str, map: &str, game: bool) -> Result<Options> {
    let out = capture_dir("wave1/renders");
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
    let mut play = settle(o, gpu, &mut None, Instant::now(), None)?;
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
mod feel;
#[cfg(feature = "audio")]
mod hands;
#[cfg(feature = "audio")]
mod qualification;

fn grid(play: &mut Play) -> Result<(f32, u32)> {
    grid_size(play, 32)
}
fn grid_size(play: &mut Play, runners: usize) -> Result<(f32, u32)> {
    let l = play.game.fixture_local()?;
    l.server.enable_event("race")?;
    let me = l.id();
    assert_eq!(me, 0);
    for i in 1..runners {
        l.server.join(&format!("Runner {i:02}"), false)?;
    }
    for i in 0..runners {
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
            .is_some_and(|g| g.rows.len() == runners && g.phase == carve_net::group::Stage::Running),
        "grid synchronization"
    );
    let yaw = l.view()?.player.yaw;
    let rate = l.server.host.physics().rate;
    Ok((yaw, rate.ticks(1.95)))
}
fn movement(play: &mut Play, yaw: f32, tick: u32) -> Result<()> {
    travel(play, yaw, tick, 400.)
}
fn travel(play: &mut Play, yaw: f32, tick: u32, forward: f32) -> Result<()> {
    let l = play.game.fixture_local()?;
    let runners = l.server.standings(l.id()).context("no grid")?.rows.len();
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
                    forward: if tick > wait as u32 { forward } else { 0. },
                    ..Default::default()
                },
            },
        })
    });
    let stats = l.server.tick(&cmd);
    assert_eq!(
        (stats.players, stats.errors, stats.overflows),
        (runners as u32, 0, 0)
    );
    let view = l.view()?;
    let result = l.server.session(l.id()).context("lost local player")?.last;
    #[cfg(feature = "audio")]
    if let Some(output) = &mut play.game.sound {
        output.step(view.tick, play.game.view, view, result, None);
    }
    play.game.last_step = result;
    if result.teleported || result.died || result.block_reset || result.reset_view {
        play.game.motion.cut(&view, &play.game.physics);
    } else {
        play.game
            .motion
            .tick(&view, &result, &play.game.physics, None);
    }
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
            gpu.wait(draw(&mut play)?)?;
        }
        gpu.drain()?;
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
            gpu.wait(id)?;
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

fn capture(o: &Options, play: &mut Play, gpu: &Gpu, target: &Target) -> Result<()> {
    play.draw(gpu, &target.color, &target.depth, None)?;
    gpu.drain()?;
    gpu.check()?;
    ensure!(
        play.hud.visible() && play.world.assets.errors == 0,
        "HUD or material check"
    );
    save(o, target, gpu)?;
    println!(
        "W1-M21  {}  {:?}  {} draws  opaque  {} validation errors",
        play.game.arena.name,
        play.game.camera_feed(),
        play.ui.draws,
        gpu.errors()
    );
    Ok(())
}

#[cfg(all(feature = "sdk-fixtures", target_arch = "x86_64"))]
#[test]
#[ignore = "W1-M21. CARVE_DRIVE_DB points at a private copy of the SDK bhop_lego2 drive and sibling .blobs directory."]
fn wave1_scrubber() -> Result<()> {
    use crate::game::{CameraFeed, Game};
    use carve_server::{Local, Server};
    let gpu = Gpu::new(&Instance::default(), None, true)?;
    let target = Target::new(&gpu, 1920, 1080)?;
    let mut o = outfit("03-replay", "bhop_lego2", true)?;
    o.auto_props = false;
    let mut play = stage(o.clone(), &gpu, &target)?;
    let db = PathBuf::from(std::env::var("CARVE_DRIVE_DB")?);
    ensure!(db.is_file(), "missing replay database");
    let server = Server::practice(
        play.game.arena.clone(),
        play.game.physics.intel_fixture(),
        play.game.mode(),
        Some(&db),
        None,
    )?;
    play.game = Game::local(Local::new(server, "review")?, o.binds.clone())?;
    let game = &mut play.game;
    let local = game.fixture_local()?;
    local.server.command(local.id(), "!spec wr")?;
    for _ in 0..250 {
        game.step(UserCmd::default())?;
        if game.view.playback.is_some_and(|p| p.cin) {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    ensure!(
        game.view.playback.is_some_and(|p| p.cin),
        "CIN input timeline unavailable"
    );
    for line in ["!seek tick 21515", "!seek speed 0.5"] {
        assert!(game.enqueue(line));
        game.step(UserCmd::default())?;
    }
    for _ in 0..6 {
        game.step(UserCmd::default())?;
    }
    assert!(
        matches!(game.camera_feed(),CameraFeed::ReplayTimeline(t) if t.cin&&t.tick>=21515&&t.quarters==2)
    );
    play.ui.update(game, Duration::ZERO);
    capture(&o, &mut play, &gpu, &target)
}

#[test]
#[ignore = "W1-M21. Real local maps, deterministic chat and directory data."]
fn wave1_studio_and_worlds() -> Result<()> {
    use carve_net::{SessionId, chat};
    let gpu = Gpu::new(&Instance::default(), None, true)?;
    let target = Target::new(&gpu, 1920, 1080)?;
    {
        let o = outfit("04-studio", "bhop_lego2", true)?;
        let mut play = stage(o.clone(), &gpu, &target)?;
        super::fixtures::trainer(&mut play)?;
        let ui = &mut play.ui;
        ui.mode_hud.show_keypresses = true;
        ui.message("Race grid open on bhop_lego2");
        for (author, channel, name, body) in [
            (2107, chat::HUB, "Nova", "Anyone up for a race?"),
            (1105, chat::PARTY, "Саша", "Готов!"),
            (2189, chat::WORLD, "André", "Meet you at the start."),
        ] {
            ui.tagged(
                &format!("{name}{}{body}", chat::SEPARATOR),
                chat::Span {
                    author: SessionId(author),
                    channel,
                    name_len: name.len() as u8,
                },
            );
        }
        ui.edit_hud();
        play.draw(&gpu, &target.color, &target.depth, None)?;
        use crate::interface::studio::Region;
        let keys = Region::Keys as usize;
        let [x, y, w, h] = play.hud.boxes[keys];
        let [chat_x, chat_y, chat_w, chat_h] = play.hud.boxes[Region::Chat as usize];
        assert!(w > 0. && h > 0. && chat_w > 0. && chat_h > 0.);
        assert!(chat_x + chat_w + 10. <= x, "stock HUD covers chat");
        assert!(y + h + 10. <= chat_y, "keys overlap the chat rows");
        let at = [x + w * 0.5, y + h * 0.5];
        let ui = &mut play.ui;
        ui.studio.press(&play.hud.boxes, ui.mode_hud.layout, at);
        ui.studio.drag(
            &mut ui.mode_hud.layout,
            play.hud.logical,
            [chat_x + chat_w + 32. + w * 0.525, at[1] - 45.],
        );
        ui.studio.release();
        ui.studio.scale(&mut ui.mode_hud.layout, 1.);
        assert_eq!(
            (ui.studio.selected, ui.mode_hud.layout.keys.percent),
            (keys, 105)
        );
        capture(&o, &mut play, &gpu, &target)?;
        assert!(
            play.hud.boxes[keys][0] >= chat_x + chat_w + 10.,
            "resized key overlay covers chat"
        );
    }
    let o = outfit("05-hub", "surf_me", true)?;
    let mut play = stage(o.clone(), &gpu, &target)?;
    directory(&mut play)?;
    let mut menu = Lobby::new(o.clone());
    menu.overlay(&mut play, crate::options::Page::Home);
    gpu.wait(play.draw(&gpu, &target.color, &target.depth, Some(&mut menu))?)?;
    assert!(play.hud.visible() && play.world.assets.errors == 0);
    save(&o, &target, &gpu)?;
    gpu.check()
}
fn directory(play: &mut Play) -> Result<()> {
    use carve_net::{
        SessionId,
        world::{
            CAN_CREATE_VIP, DirectoryRow, DirectoryState as State, HubSummary, Member, Personal,
            flags,
        },
    };
    let mut listing = HubSummary {
        landing: 1,
        hidden_rooms: 2,
        total: 183,
        recommended: "Coast".try_into()?,
        ..Default::default()
    };
    let here = play.game.view.world_epoch;
    for (channel_id, label, state, map, epoch, players, tier, bits) in [
        (
            1,
            "Beginner",
            State::Active,
            play.game.arena.name.as_str(),
            here,
            62,
            1,
            flags::CHANNEL,
        ),
        (
            2,
            "Intermediate",
            State::Active,
            "surf_ace",
            here + 2,
            24,
            3,
            flags::CHANNEL,
        ),
        (3, "Expert", State::Dormant, "", 0, 0, 5, flags::CHANNEL),
        (
            4,
            "Top 500",
            State::Dormant,
            "",
            0,
            0,
            6,
            flags::CHANNEL | flags::LOCKED,
        ),
        (
            1,
            "Beginner",
            State::Overtime,
            "surf_night",
            here + 1,
            8,
            2,
            flags::WATCH_ONLY,
        ),
    ] {
        listing.worlds.push(DirectoryRow {
            channel_id,
            label: label.try_into()?,
            state,
            flags: bits,
            epoch,
            players,
            capacity: 128,
            map: if map.is_empty() {
                None
            } else {
                Some(map.try_into().ok().context("directory map")?)
            },
            tier: Some(tier),
        });
    }
    let mut personal = Personal {
        viewer_caps: CAN_CREATE_VIP,
        ..Default::default()
    };
    personal.private_worlds.push(DirectoryRow {
        channel_id: 10,
        label: "Friends".try_into()?,
        state: State::Active,
        flags: flags::PRIVATE | flags::UNLISTED,
        epoch: here + 3,
        players: 2,
        capacity: 8,
        map: Some("surf_me".try_into()?),
        tier: Some(1),
    });
    for (id, name, epoch) in [
        (2107, "Nova", here + 2),
        (1105, "Саша", here + 1),
        (2189, "André", here),
    ] {
        personal.party.push(Member {
            session: SessionId(id),
            name: name.try_into()?,
            epoch,
        });
    }
    let raw = personal.encode().context("audience")?;
    play.game.test_personal = Some(Box::new(
        Personal::decode(&raw).context("personal round trip")?,
    ));
    let raw = listing.encode().context("world summary")?;
    play.game.test_hub = Some(Box::new(
        HubSummary::decode(&raw).context("summary round trip")?,
    ));
    Ok(())
}
