//! Exercise the real Commit, including the first frame's Peek state,
//! independently of the display or a Valve installation.
use crate::{
    game::Game,
    input::{InputOwner, Key},
    interface::Interface,
    test_level::{directory, floor},
};
use anyhow::{Context, Result, ensure};
use carve_net::{
    HubTrust, Remote,
    world::{Navigate, Phase, Prepared},
};
use carve_server::{Arena, ServerConfig, ServerRuntime, runtime::Pool};
use std::{
    fs, thread,
    time::{Duration, Instant},
};
use winit::keyboard::KeyCode::Tab;

struct Connected {
    dir: std::path::PathBuf,
    hub: ServerRuntime,
    maps: Vec<std::sync::Arc<Arena>>,
    game: Game,
}

fn connect() -> Result<Connected> {
    setup(false)
}
fn setup(rotation: bool) -> Result<Connected> {
    let dir = directory()?;
    let mut config: ServerConfig =
        toml::from_str(include_str!("../../../../../config/bhop-eu.toml"))?;
    config.database = dir.join("session.sqlite");
    config.hub.key_file = dir.join("hub.seed");
    config.maps_dir = dir.clone();
    config.cache_enabled = false;
    config.bind = "127.0.0.1:0".parse()?;
    config.mapcycle = vec!["bhop_first".into(), "bhop_second".into()];
    config.hub.capacity = 4;
    let mut maps = vec![];
    for (index, (channel, name)) in config
        .hub
        .channels
        .iter_mut()
        .zip(&config.mapcycle)
        .enumerate()
    {
        let mut bytes = floor();
        let spawn = bytes
            .windows(5)
            .position(|w| w == b"0 0 1")
            .context("spawn")?;
        bytes[spawn + 4] += index as u8;
        let path = dir.join(format!("{name}.bsp"));
        fs::write(&path, bytes)?;
        maps.push(Arena::open(&path, None)?);
        channel.pool = Pool::Fixed(name.clone());
        channel.capacity = 4;
    }
    if rotation {
        let mut next = floor();
        let spawn = next
            .windows(5)
            .position(|w| w == b"0 0 1")
            .context("spawn")?;
        next[spawn + 4] += 2;
        fs::write(dir.join("bhop_third.bsp"), next)?;
        config.mapcycle.push("bhop_third".into());
        // The initial runner stays on the first channel as a real live
        // Watch target for the incoming visitor.
        config.hub.channels[0].pool =
            Pool::NamedCycle(vec![config.mapcycle[0].clone(), config.mapcycle[2].clone()]);
    }
    let mut hub = ServerRuntime::bind(config.prepare(None, None)?)?;
    let addr = hub.local_addr()?;
    let trust = HubTrust::Pinned(vec![hub.public_key()]);
    let first = &maps[0];
    let remote = thread::scope(|scope| -> Result<_> {
        let join = scope.spawn(|| {
            Remote::connect(addr, "Runner", first.identity, &first.map, &trust).context("connect")
        });
        let start = Instant::now();
        while !join.is_finished() {
            hub.poll()?;
            ensure!(start.elapsed() < Duration::from_secs(6), "join timed out");
            thread::yield_now();
        }
        join.join().ok().context("client panicked")?
    })?;
    let game = Game::remote(first.clone(), remote, Default::default());
    Ok(Connected {
        dir,
        hub,
        maps,
        game,
    })
}

/// Drive both real SessionLinks through the public controller, including
/// the interval where the preference and checkpoint intentionally differ.
#[test]
fn local_and_udp_session_links_agree_on_practice_and_checkpoint_actions() -> Result<()> {
    use crate::interface::Intent;
    use carve_server::{Local, Server};
    use carve_sim::{
        Mode,
        MoveMode::{Noclip, Walk},
        Physics,
    };
    let Connected {
        dir,
        mut hub,
        maps,
        game: mut online,
    } = connect()?;
    let world = Server::practice(maps[0].clone(), Physics::BHOP, Mode::Bhop, None, None)?;
    let mut local = Game::local(Local::new(world, "Runner")?, Default::default())?;
    assert!(local.can_pause() && !online.can_pause());
    assert_eq!(local.mode(), online.mode());
    assert_eq!(local.physics, online.physics);

    let state = |g: &Game| {
        let v = g.view;
        (
            v.player.mode,
            v.hud.noclip_ignore_triggers,
            g.map_state().map(|io| io.noclip_ignore_triggers),
            v.hud.saved,
            v.hud.selection,
        )
    };
    for (line, mode, off, count) in [
        ("!noclip triggers off", Walk, true, 0),
        ("!noclip", Noclip, true, 0),
        ("!save", Noclip, true, 1),
        ("!tele 1", Walk, true, 1),
        ("!noclip triggers on", Walk, false, 1),
        ("!noclip", Noclip, false, 1),
        ("!delsave 1", Noclip, false, 0),
        ("!noclip", Walk, false, 0),
    ] {
        let intent = Intent::command(carve_net::Text::from(line)?);
        for g in [&mut local, &mut online] {
            let Intent::Command(command) = g.request(intent, None, Instant::now()) else {
                anyhow::bail!("command refused {line}")
            };
            assert!(g.enqueue(command.as_str()));
            g.tick()?;
        }
        let expected = (mode, off, Some(off && mode == Noclip), count, count);
        assert_eq!(state(&local), expected, "{line}");
        let start = Instant::now();
        loop {
            hub.step(Instant::now())?;
            online.advance(Duration::ZERO, false)?;
            if online.seek_ready() && state(&online) == expected {
                break;
            }
            ensure!(
                start.elapsed() < Duration::from_secs(3),
                "{line} expected {expected:?}, received {:?}",
                state(&online)
            );
            thread::sleep(online.physics.rate.interval());
            online.tick()?;
        }
        assert_eq!(online.stance(), local.stance(), "{line}");
        assert_eq!(online.view.hud.phase, local.view.hud.phase, "{line}");
        assert_eq!(online.view.hud.track, local.view.hud.track, "{line}");
        assert_eq!(online.view.hud.stage, local.view.hud.stage, "{line}");
        println!("SessionLink {line} {expected:?} {:?}", local.stance());
    }
    assert_eq!(hub.traffic().send_errors, 0);
    drop((online, local, hub));
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn tab_survives_two_real_commits_until_release_or_blur() -> Result<()> {
    let Connected {
        dir,
        mut hub,
        maps,
        mut game,
    } = connect()?;
    let addr = hub.local_addr()?;
    let mut ui = Interface::default();
    let tab = Key::code(Tab);
    assert!(!game.can_pause());
    let revision = game.motion.cadence.revision;
    ui.open(&mut game, crate::interface::ClientModal::Lobby);
    game.advance(Duration::ZERO, true)?;
    assert!(!game.motion.cadence.paused);
    assert_eq!(game.motion.cadence.revision, revision);
    ui.open(&mut game, crate::interface::ClientModal::Play);
    let mut options =
        crate::options::Options::parse(vec!["--no-config".into(), "--no-game".into()])?
            .context("options")?;
    options.maps_dir = dir.clone();
    options.cache = Some(dir.join("cache"));
    options.select_remote(addr);
    for (id, blur) in [(2, false), (1, true)] {
        let dest = &maps[id - 1];
        game.navigate(Navigate::Channel(id as u16))?;
        let initial = game.view.world_epoch;
        let start = Instant::now();
        let mut prepared = None;
        loop {
            ensure!(
                start.elapsed() < Duration::from_secs(5),
                "transfer to {id} stalled"
            );
            hub.step(Instant::now())?;
            if let Some(offer) = game.transition() {
                match offer.phase {
                    Phase::Prepare if prepared.is_none() => {
                        assert_eq!(offer.info.identity, dest.identity);
                        // No service pump here. A redundant catalog exchange
                        // cannot succeed, even when FastDL is advertised.
                        let mut hint = offer;
                        hint.info.features |= carve_net::ServerInfo::FASTDL;
                        let route = game.resume().context("grant")?.preflight(hint);
                        let mut level = options.resolve_world(Some(&route), || {
                            start.elapsed() < Duration::from_secs(2)
                        })?;
                        assert_eq!(level.expected, Some(dest.identity.content()));
                        assert_eq!(level.hub_key, Some(hub.public_key()));
                        let (_, arena, _) = crate::play::load(&options, &mut level)?;
                        assert_eq!(arena.identity.content(), dest.identity.content());
                        game.controls.key(tab, true);
                        assert_eq!(game.controls.owner(), InputOwner::Peek);
                        game.prepared(Prepared {
                            destination: offer.destination,
                            ready: true,
                        })?;
                        // A catalog can report a different live count from
                        // the original offer retained by this Hub.
                        let mut scene_info = offer.info;
                        scene_info.players += 1;
                        prepared = Some(scene_info);
                    }
                    Phase::Commit => {
                        let loaded = prepared.context("commit before ready")?;
                        assert_ne!(loaded.players, offer.info.players);
                        assert!(super::same_scene(&offer.info, &loaded));
                        let mut mismatch = loaded;
                        mismatch.identity.gameplay_sha256[0] ^= 1;
                        assert!(!super::same_scene(&offer.info, &mismatch));
                        if game.poll_commit(dest, offer)? {
                            break;
                        }
                        thread::yield_now();
                        continue;
                    }
                    Phase::Abort => anyhow::bail!("transfer aborted"),
                    _ => {}
                }
            }
            game.advance(Duration::ZERO, false)?;
            if game.transition().is_none_or(|o| o.phase != Phase::Commit) {
                game.tick()?;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_ne!(game.view.world_epoch, initial);
        assert_eq!(game.arena.name, dest.name);
        ui.configure_hud(&mut game, Default::default())?;
        assert!(game.controls.scores());
        assert_eq!(game.controls.owner(), InputOwner::Peek);
        assert_eq!(ui.flow.peek(), 1.);
        if blur {
            game.controls.clear();
        } else {
            game.controls.key(tab, false);
        }
        ui.update(&game, Duration::from_millis(150));
        assert_eq!(game.controls.owner(), InputOwner::Play);
        assert!(!game.controls.scores());
        assert_eq!(ui.flow.peek(), 0.);
    }
    assert_eq!(hub.traffic().transfers, 2);
    assert_eq!(hub.population(), 1);
    // The old scene still owns its socket while the offline menu is built.
    // The authenticated Bye must free the seat without a tick or Drop.
    game.disconnect();
    let start = Instant::now();
    while hub.population() != 0 {
        hub.poll()?;
        ensure!(start.elapsed() < Duration::from_secs(2), "seat still held");
        thread::yield_now();
    }
    assert_eq!(game.arena.name, maps[0].name);
    drop((game, hub));
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
#[ignore = "headless adapter, signed loopback"]
fn prewarmed_gpu_scene_commits_after_player_count_change() -> Result<()> {
    use super::{Gpu, Options, Play, Transfer};
    use crate::render::Target;
    let gpu = Gpu::new(&wgpu::Instance::default(), None, true)?;
    let target = Target::new(&gpu, 640, 360)?;
    let Connected {
        dir,
        mut hub,
        maps,
        game,
    } = connect()?;
    let mut options = Options::parse(vec![
        "--no-config".into(),
        "--no-cfg".into(),
        "--no-game".into(),
        "--no-cache".into(),
        "--render".into(),
        dir.join("frame.png").into(),
        dir.join("bhop_first.bsp").into(),
    ])?
    .context("options")?;
    options.maps_dir = dir.clone();
    let mut play = Play::new(&options, &gpu, Target::FORMAT, [640, 360])?;
    play.game = game;
    // Force the software loading pass even on hardware. Its probe must
    // neither enter the live actor list nor advance the network timeline.
    let ticks = play.game.ticks;
    let draws = play.hud.calls.get();
    gpu.wait(play.warm_frame(&gpu, &target.color, &target.depth)?)?;
    assert_eq!(play.game.ticks, ticks);
    assert_eq!(play.actors.draws(), 0);
    assert_eq!(play.hud.calls.get(), draws + 1);
    options.select_remote(hub.local_addr()?);
    let mut transfer = Transfer::default();
    for channel in [2, 1] {
        play.game.navigate(Navigate::Channel(channel))?;
        let start = Instant::now();
        let mut changed = false;
        loop {
            ensure!(start.elapsed() < Duration::from_secs(8), "prewarm stalled");
            hub.step(Instant::now())?;
            play.advance(Duration::from_millis(5), false)?;
            // Change only the two cached observations. The actual Commit
            // and its encrypted baseline must still come from the Hub.
            if let Some(w) = &mut transfer.warm {
                w.offer.info.players = 1;
                if !changed && let Some(scene) = w.scene.as_mut() {
                    let info = scene.level.info.as_mut().context("missing preload")?;
                    assert_eq!(info.players, 0);
                    info.players = 2;
                    changed = true;
                    if channel == 1 {
                        info.identity.gameplay_sha256[0] ^= 1;
                    }
                }
            }
            if let Some(offer) = play.game.transition().filter(|o| o.phase == Phase::Commit) {
                ensure!(
                    changed && offer.info.players == 0,
                    "missing count divergence"
                );
            }
            let poll = transfer.poll(&mut play, &options, &gpu, Target::FORMAT);
            if channel == 1
                && let Err(error) = &poll
            {
                assert_eq!(error.to_string(), "prepared scene changed");
                println!("new content cancelled at Commit, previous scene retained");
                transfer.cancel();
                assert!(transfer.take_when_idle(&mut Some(())).is_some());
                break;
            }
            if poll? {
                ensure!(changed && channel == 2, "unexpected scene activation");
                gpu.wait(play.frame(&gpu, &target.color, &target.depth)?)?;
                println!("prepared players 1, cached scene 2, signed Commit 0, first frame ready");
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            play.game.arena.identity.content(),
            maps[1].identity.content()
        );
    }
    assert_eq!(hub.traffic().transfers, 1);
    play.game.disconnect();
    drop((play, hub));
    fs::remove_dir_all(dir)?;
    gpu.check()
}

#[test]
fn hub_directory_connection_and_catalog_need_no_local_map() -> Result<()> {
    let Connected {
        dir, mut hub, game, ..
    } = connect()?;
    let mut options = crate::options::Options::parse(vec![
        "--no-config".into(),
        "--no-cfg".into(),
        "--no-game".into(),
    ])?
    .context("options")?;
    options.name = "Reader".into();
    options.maps_dir = dir.join("empty");
    options.select_remote(hub.local_addr()?);
    let mut visitor = visit(&mut hub, &options)?;
    let mut m = crate::lobby::Lobby::new(options);
    m.sync_visitor(&mut visitor);
    assert!(!m.has_session() && m.live.current_hub);
    assert_eq!(m.live.worlds.len(), 2);
    m.action(crate::lobby::Action::Open(crate::options::Page::HubMaps));
    let start = Instant::now();
    loop {
        visitor.poll_lobby()?;
        m.sync_visitor(&mut visitor);
        hub.step(Instant::now())?;
        if let Some(c) = &m.browse.catalog {
            assert_eq!(c.total, 2);
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(4),
            "Missing catalog, {:?}",
            m.note
        );
        thread::sleep(Duration::from_millis(1));
    }
    assert!(m.browse.channel.is_none());
    assert_eq!(hub.worlds().map(|(_, _, _, n)| n).sum::<usize>(), 1);
    drop((visitor, game, hub));
    fs::remove_dir_all(dir)?;
    Ok(())
}

fn visit(hub: &mut ServerRuntime, options: &super::Options) -> Result<Remote> {
    let visitor = thread::scope(|scope| -> Result<_> {
        let worker = scope.spawn(|| options.enter_lobby(|| true));
        let start = Instant::now();
        while !worker.is_finished() {
            hub.step(Instant::now())?;
            ensure!(
                start.elapsed() < Duration::from_secs(6),
                "Lobby connect timed out"
            );
            thread::yield_now()
        }
        worker.join().ok().context("Worker stopped")?
    })?;
    assert_eq!(
        visitor.resume().context("lease")?.server(),
        hub.public_key()
    );
    Ok(visitor)
}

#[test]
#[ignore = "Signed loopback through the production GPU lobby preloader"]
fn rendered_hub_roundtrip() -> Result<()> {
    use carve_plugins::Stance;
    // A stance change can invalidate the attempt on the server. Give
    // each prewarm a fresh signed session and its own countdown.
    for stance in [Stance::Practice, Stance::Run, Stance::Spectate] {
        roundtrip(stance)?;
    }
    Ok(())
}

fn roundtrip(stance: carve_plugins::Stance) -> Result<()> {
    use super::{Gpu, Options, Play, Transfer};
    use crate::{
        interface::{ClientModal, Intent},
        lobby::{Action, BrowseAction, Lobby},
        options::Page,
        render::Target,
    };
    use carve_net::browse::{Ask, Place};
    use carve_plugins::Stance;
    let gpu = Gpu::new(&wgpu::Instance::default(), None, true)?;
    let target = Target::new(&gpu, 1280, 720)?;
    let Connected {
        dir,
        mut hub,
        mut game,
        maps,
    } = setup(true)?;
    let mut o = Options::parse(vec![
        "--no-config".into(),
        "--no-cfg".into(),
        "--no-game".into(),
        "--no-cache".into(),
        "--render".into(),
        dir.join("visitor.png").into(),
    ])?
    .context("options")?;
    o.maps_dir = dir.clone();
    o.name = "Rider".into();
    o.select_remote(hub.local_addr()?);
    let mut remote = visit(&mut hub, &o)?;
    let sid = remote
        .resume()
        .and_then(|r| r.session_id())
        .context("initial session")?;
    let mut transfer = Transfer::default();
    let mut m = Lobby::new(o);
    for id in [2, 1] {
        assert!(remote.in_lobby());
        m.live = Default::default();
        m.browse = Default::default();
        m.sync_visitor(&mut remote);
        m.open(Page::Home);
        assert!(m.live.current_hub && !m.has_session());
        m.selected = id - 1;
        let Intent::Navigate(to) = m.action(Action::Go) else {
            anyhow::bail!("missing public channel")
        };
        assert_eq!(to, Navigate::Channel(id as u16));
        if id == 2 {
            use crate::{loading::LoadScope, lobby::SystemDialog};
            use winit::keyboard::KeyCode::{Enter, Escape};
            // Cancel one offer while the worker still belongs to Prepare,
            // then miss the map on the next offer. Both refusals must reach
            // the server before navigation can succeed on the same seat.
            let mut last = None;
            for cancel in [true, false] {
                m.options.maps_dir = dir.join("absent");
                remote.navigate(to)?;
                let mut visitor = Some(Box::new(remote));
                let start = Instant::now();
                let mut declined = false;
                loop {
                    ensure!(
                        start.elapsed() < Duration::from_secs(8),
                        "missing withdrawal"
                    );
                    hub.step(Instant::now())?;
                    assert!(
                        transfer
                            .poll_lobby(&mut visitor, &mut m, &gpu, Target::FORMAT, [1280, 720])?
                            .is_none()
                    );
                    let r = visitor.as_deref_mut().context("lost visitor")?;
                    if let Some((map, dest, progress, locked)) = transfer.progress() {
                        assert!(!declined && !locked);
                        if m.dialog.is_none() {
                            assert_ne!(last, Some(dest));
                            last = Some(dest);
                            m.loading(LoadScope::Transfer, map.to_owned());
                        }
                        m.progress(progress, locked, Instant::now());
                        if cancel {
                            assert_eq!(
                                m.key(Escape, None, false),
                                Intent::CancelLoad(LoadScope::Transfer)
                            );
                            let refusal = transfer.cancel_pending().context("refusal")?;
                            assert!(!refusal.ready && refusal.destination == dest);
                            r.prepared(refusal)?;
                            declined = true;
                        }
                    }
                    if let Some(error) = transfer.take_failure() {
                        assert!(!cancel);
                        m.load_error(error);
                        assert!(matches!(m.dialog, Some(SystemDialog::MapIssue(_))));
                        declined = true;
                    }
                    r.poll_lobby()?;
                    m.sync_visitor(r);
                    assert!(r.in_lobby() && m.live.current_hub);
                    if declined && r.transition().is_none_or(|t| t.phase == Phase::Abort) {
                        if cancel {
                            assert!(matches!(
                                m.dialog,
                                Some(SystemDialog::Loading {
                                    cancelling: true,
                                    ..
                                })
                            ));
                            m.set_dialog(None);
                        } else {
                            m.options.maps_dir = dir.clone();
                            assert_eq!(m.key(Enter, None, false), Intent::Retry);
                            assert!(!m.maps.files().is_empty());
                        }
                        remote = *visitor.take().context("connection")?;
                        assert_eq!(remote.resume().and_then(|r| r.session_id()), Some(sid));
                        break;
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            }
        }
        remote.navigate(to)?;
        let mut visitor = Some(Box::new(remote));
        let start = Instant::now();
        let mut readiness_locked = false;
        let mut play = loop {
            ensure!(
                start.elapsed() < Duration::from_secs(8),
                "entry stalled {:?}",
                m.note
            );
            hub.step(Instant::now())?;
            if let Some(p) =
                transfer.poll_lobby(&mut visitor, &mut m, &gpu, Target::FORMAT, [1280, 720])?
            {
                break p;
            }
            if transfer.progress().is_some_and(|(_, _, _, locked)| locked) {
                readiness_locked = true;
                assert!(transfer.cancel_pending().is_none());
            }
            let r = visitor.as_deref_mut().context("lost visitor")?;
            r.poll_lobby()?;
            m.sync_visitor(r);
            thread::sleep(Duration::from_millis(2));
        };
        assert!(visitor.is_none() && readiness_locked);
        assert_eq!(
            play.game.arena.identity.content(),
            maps[id - 1].identity.content()
        );
        assert_eq!(play.game.resume().and_then(|r| r.session_id()), Some(sid));
        assert_eq!(play.game.controls.modal(), ClientModal::Play);
        assert_eq!(play.game.controls.owner(), InputOwner::Play);
        gpu.wait(play.frame(&gpu, &target.color, &target.depth)?)?;
        let start = Instant::now();
        while play.game.status().is_none() || play.game.hub().is_none() {
            ensure!(
                start.elapsed() < Duration::from_secs(4),
                "missing private channel status"
            );
            hub.step(Instant::now())?;
            play.advance(Duration::from_millis(2), false)?;
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            play.game.status().context("status")?.place,
            Place::Channel(id as u16)
        );
        if id == 1 {
            let runner = game
                .resume()
                .and_then(|r| r.session_id())
                .context("runner")?;
            let owner = match stance {
                Stance::Run => InputOwner::Play,
                Stance::Practice => {
                    assert!(play.game.enqueue("!p"));
                    InputOwner::Play
                }
                Stance::Spectate => {
                    let cmd = format!("!spec live {runner}");
                    play.ui.request_camera(
                        &play.game,
                        Intent::typed(carve_net::Text::from(&cmd).ok().context("Watch command")?),
                    );
                    assert!(play.game.enqueue(&cmd));
                    InputOwner::Watch
                }
            };
            let start = Instant::now();
            let delta = Duration::from_millis(3);
            while play.game.stance() != stance {
                ensure!(start.elapsed() < Duration::from_secs(3), "enter {stance:?}");
                hub.step(Instant::now())?;
                game.advance(delta, false)?;
                play.advance(delta, false)?;
                thread::sleep(delta);
            }
            if stance == Stance::Spectate {
                assert_eq!(play.game.view.focus, Some(runner));
            }
            hub.request_rotation("beginner", "bhop_third")?;
            let mut advance = |play: &mut Play, transfer: &mut Transfer| -> Result<()> {
                ensure!(
                    start.elapsed() < Duration::from_secs(12),
                    "automatic prewarm"
                );
                hub.step(Instant::now())?;
                game.advance(delta, false)?;
                play.advance(delta, false)?;
                assert!(!transfer.poll(play, &m.options, &gpu, Target::FORMAT)?);
                assert!(transfer.take_failure().is_none() && transfer.progress().is_none());
                assert!(m.dialog.is_none());
                assert_eq!(play.game.controls.modal(), ClientModal::Play);
                assert_eq!(play.game.controls.owner(), owner);
                thread::sleep(delta);
                Ok(())
            };
            let mut ready_frames = 0;
            while ready_frames < 40 {
                advance(&mut play, &mut transfer)?;
                assert_eq!(play.game.stance(), stance);
                if let Some(w) = &transfer.warm {
                    assert!(w.offer.destination.automatic());
                    assert_eq!(
                        play.game.transition().context("offer")?.phase,
                        Phase::Prepare
                    );
                    if w.committing {
                        assert!(w.scene.is_some());
                        // A modal or a stuck input owner would consume TAB.
                        play.game.controls.key(Key::code(Tab), true);
                        assert!(play.game.controls.scores());
                        play.game.controls.key(Key::code(Tab), false);
                        assert!(!play.game.controls.scores());
                        assert_eq!(play.game.controls.owner(), owner);
                        ready_frames += 1;
                    }
                }
            }
            println!("automatic prewarm {stance:?} ready_frames={ready_frames} owner={owner:?}");
            if stance == Stance::Practice {
                // Leaving Practice changes the attempt. The resulting
                // withdrawal must retire the worker without an error dialog.
                assert!(play.game.enqueue("!p"));
                while transfer.warm.is_some() || play.game.stance() != Stance::Run {
                    advance(&mut play, &mut transfer)?;
                }
                println!("automatic prewarm withdrawn without a dialog");
            }
            transfer.cancel();
        }
        m.overlay(&mut play, Page::Home);
        play.advance_menu(&mut m);
        assert_eq!(m.live.current_channel(), Some(id as u16));
        assert_eq!(
            m.action(Action::Browse(BrowseAction::Leave)),
            Intent::Browse(Ask::Leave)
        );
        play.game.browse(m.browse.request(Ask::Leave))?;
        let start = Instant::now();
        while play.game.status().is_none_or(|s| s.place != Place::Lobby) {
            ensure!(start.elapsed() < Duration::from_secs(4), "leave stalled");
            hub.step(Instant::now())?;
            play.advance(Duration::from_millis(3), true)?;
            thread::sleep(Duration::from_millis(3));
        }
        remote = play.game.into_remote().context("retained session")?;
        assert_eq!(remote.resume().and_then(|r| r.session_id()), Some(sid));
        assert_eq!(hub.worlds().map(|(_, _, _, n)| n).sum::<usize>(), 1);
    }
    assert_eq!(hub.traffic().transfers, 2);
    remote.disconnect();
    drop((remote, game, hub));
    fs::remove_dir_all(dir)?;
    gpu.check()
}

#[test]
fn signed_cross_channel_watch_resyncs_modal_peek_and_ordinary_play() -> Result<()> {
    use crate::interface::ClientModal;
    let Connected {
        dir,
        mut hub,
        maps,
        mut game,
    } = connect()?;
    let addr = hub.local_addr()?;
    let trust = HubTrust::Pinned(vec![hub.public_key()]);
    let first = &maps[0];
    let other = thread::scope(|s| -> Result<_> {
        let join = s.spawn(|| {
            Remote::connect(addr, "Target", first.identity, &first.map, &trust)
                .context("target join")
        });
        let start = Instant::now();
        while !join.is_finished() {
            hub.poll()?;
            ensure!(start.elapsed() < Duration::from_secs(5), "join timed out");
            thread::yield_now();
        }
        join.join().ok().context("client panicked")?
    })?;
    let sid = other
        .resume()
        .and_then(|r| r.session_id())
        .context("target id")?;
    let mut target = Game::remote(first.clone(), other, Default::default());
    let mut ui = Interface::default();
    let tab = Key::code(Tab);
    for (to, dest, modal, owner) in [
        (
            Navigate::Channel(2),
            &maps[1],
            ClientModal::Chat,
            InputOwner::Play,
        ),
        (
            Navigate::Watch(sid),
            &maps[0],
            ClientModal::Console,
            InputOwner::Watch,
        ),
        (
            Navigate::Channel(2),
            &maps[1],
            ClientModal::Studio,
            InputOwner::Peek,
        ),
    ] {
        game.navigate(to)?;
        let start = Instant::now();
        let mut prepared = false;
        loop {
            ensure!(
                start.elapsed() < Duration::from_secs(4),
                "stalled transfer to {to:?}"
            );
            hub.step(Instant::now())?;
            target.advance(Duration::from_millis(5), false)?;
            if let Some(offer) = game.transition() {
                match offer.phase {
                    Phase::Prepare if !prepared => {
                        if owner != InputOwner::Play {
                            game.controls.key(tab, true);
                            assert!(game.controls.scores());
                        }
                        ui.open(&mut game, modal);
                        ui.open(&mut game, ClientModal::Lobby);
                        game.prepared(Prepared {
                            destination: offer.destination,
                            ready: true,
                        })?;
                        prepared = true;
                    }
                    Phase::Commit => {
                        if game.poll_commit(dest, offer)? {
                            break;
                        }
                        continue;
                    }
                    Phase::Abort => anyhow::bail!("transfer aborted"),
                    _ => {}
                }
            }
            game.advance(Duration::from_millis(5), true)?;
            thread::sleep(Duration::from_millis(5));
        }
        ui.arrive(&mut game);
        ui.configure_hud(&mut game, Default::default())?;
        assert_eq!(game.controls.modal(), ClientModal::Play);
        assert!(!ui.in_studio());
        assert_eq!(game.controls.owner(), owner, "destination {to:?}");
        assert_eq!(game.controls.scores(), owner != InputOwner::Play);
        game.controls.key(tab, false);
        assert!(!game.controls.scores());
        if owner == InputOwner::Watch {
            assert_eq!(game.controls.owner(), owner);
        }
    }
    drop((target, game, hub));
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn deep_run_pointer_repeat_palette_and_board_lifecycle() -> Result<()> {
    use crate::{
        interface::{ClientModal, Confirmation, Intent},
        lobby::{Action, Lobby},
        options::Options,
    };
    use winit::keyboard::KeyCode::Enter;
    let Connected {
        dir, hub, mut game, ..
    } = connect()?;
    let mut ui = Interface::default();
    game.view.hud.phase = carve_sim::game::Phase::Running;
    game.view.hud.elapsed_ns = 7_000_000_000;
    let mut m = Lobby::new(
        Options::parse(vec!["--no-config".into(), "--no-game".into()])?.context("options")?,
    );
    m.live.sync(&game);
    m.palette(true);
    let at = Instant::now();
    let i = m
        .palette
        .as_ref()
        .context("palette")?
        .results
        .iter()
        .position(|r| r.action == Action::Command("!p"))
        .context("practice command")?;
    m.palette.as_mut().context("palette")?.selected = i;
    let action = m.key(Enter, None, false);
    assert_eq!(action, Intent::command(carve_net::Text::from("!p")?));
    assert_eq!(game.request(action, None, at), Intent::None);
    assert_eq!(game.controls.confirmation(at), Some(Confirmation::Repeat));
    assert!(m.palette.is_some());
    let repeat = m.key(Enter, None, false);
    assert_eq!(
        game.request(repeat, None, at + Duration::from_millis(320)),
        action
    );
    m.accept_palette();
    assert!(m.palette.is_none());

    let spec = Intent::command(carve_net::Text::from("!spec live 3")?);
    for released in [true, false] {
        game.controls.key(Key::code(Tab), true);
        game.controls.unlock_scores();
        assert_eq!(game.request(spec, None, at), Intent::None);
        assert_eq!(game.controls.confirmation(at), Some(Confirmation::Repeat));
        if released {
            game.controls.key(Key::code(Tab), false);
        } else {
            game.view.world_epoch += 1;
        }
        assert_eq!(game.poll_protection(at), Intent::None);
        assert_eq!(game.controls.confirmation(at), None);
        game.controls.clear();
    }
    ui.open(&mut game, ClientModal::Lobby);
    m.watch_requested(game.view.view_epoch);
    assert!(m.watch_pending());
    m.resume(&mut ui, &mut game);
    assert_eq!(game.controls.owner(), InputOwner::Watch);
    assert_eq!(game.controls.modal(), ClientModal::Play);
    assert!(!m.watch_pending());
    ui.open(&mut game, ClientModal::Lobby);
    m.resume(&mut ui, &mut game);
    assert_eq!(game.controls.owner(), InputOwner::Play);
    drop((game, hub));
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn signed_session_receives_run_status_without_a_browse_request() -> Result<()> {
    let Connected {
        dir,
        mut hub,
        mut game,
        ..
    } = connect()?;
    let start = Instant::now();
    loop {
        hub.poll()?;
        game.advance(Duration::ZERO, false)?;
        if let Some(status) = game.run_status() {
            assert_eq!(status.world_epoch, game.view.world_epoch);
            assert_eq!(status.view_epoch, game.view.view_epoch);
            assert!(!status.practice_clocked && status.completion.is_none());
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(3),
            "missing RunStatus"
        );
        game.tick()?;
        thread::sleep(Duration::from_millis(5));
    }
    drop((game, hub));
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn live_escape_and_editor_dismissals_are_synchronous_while_tab_retains_the_crossing() -> Result<()>
{
    use crate::interface::{ClientModal, Intent};
    use carve_net::results::{Completion, RunStatus};
    let Connected {
        dir, hub, mut game, ..
    } = connect()?;
    game.view.hud.phase = carve_sim::game::Phase::Finished;
    game.view.tick = 100;
    game.test_status = Some(RunStatus {
        in_end: true,
        completion: Some(Completion {
            serial: 1,
            tick: 98,
            elapsed_ns: Some(61_000_000_000),
            ..Default::default()
        }),
        ..Default::default()
    });
    let tab = Key::code(Tab);
    for modal in [
        ClientModal::Lobby,
        ClientModal::Console,
        ClientModal::Chat,
        ClientModal::Studio,
    ] {
        let mut ui = Interface::default();
        ui.update(&game, Duration::ZERO);
        assert!(ui.finish.centered(false).is_some());
        game.controls.key(tab, true);
        assert!(ui.finish.centered(game.controls.scores()).is_none());
        game.controls.key(tab, false);
        assert!(ui.finish.centered(game.controls.scores()).is_some());
        if modal == ClientModal::Lobby {
            game.controls.key(tab, true);
            let event = crate::input::Event::Pause;
            assert_eq!(ui.event(&mut game, event), Intent::Overlay);
        }
        ui.open(&mut game, modal);
        assert!(!game.controls.scores());
        assert!(ui.finish.centered(false).is_none());
        game.controls.key(tab, false);
        ui.open(&mut game, ClientModal::Play);
        ui.update(&game, Duration::from_millis(1));
        assert!(ui.finish.last.is_some() && ui.finish.centered(false).is_none());
    }
    for line in [
        "!r",
        "!p",
        "!spec live 3",
        "!tele",
        "!teleprev",
        "!telenext",
        "!prev",
        "!next",
    ] {
        let mut ui = Interface::default();
        ui.update(&game, Duration::ZERO);
        assert!(ui.finish.last.is_some());
        ui.dispatched(&mut game, &Intent::command(carve_net::Text::from(line)?));
        ui.update(&game, Duration::ZERO);
        assert!(ui.finish.centered(false).is_none(), "{line}");
        assert!(ui.finish.last.is_some(), "unconfirmed {line}");
        game.view.hud.phase = carve_sim::game::Phase::Running;
        ui.update(&game, Duration::ZERO);
        assert!(ui.finish.last.is_none(), "confirmed {line}");
        game.view.hud.phase = carve_sim::game::Phase::Finished;
    }
    drop((game, hub));
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn mid_session_steam_change_keeps_active_hub_preflight_bound() -> Result<()> {
    let dir = directory()?;
    let issuer = carve_net::auth::Issuer::generate()?;
    let mut config: ServerConfig =
        toml::from_str(include_str!("../../../../../config/bhop-eu.toml"))?;
    config.database = dir.join("session.sqlite");
    config.hub.key_file = dir.join("hub.seed");
    config.maps_dir = dir.clone();
    config.cache_enabled = false;
    config.bind = "127.0.0.1:0".parse()?;
    config.mapcycle = vec!["bhop_first".into(), "bhop_second".into()];
    config.hub.capacity = 4;
    config.auth.policy.issuer = issuer.public_key();
    config.auth.policy.allow_guest = true;
    for (index, (channel, name)) in config
        .hub
        .channels
        .iter_mut()
        .zip(&config.mapcycle)
        .enumerate()
    {
        let mut bytes = floor();
        let spawn = bytes
            .windows(5)
            .position(|w| w == b"0 0 1")
            .context("spawn")?;
        bytes[spawn + 4] += index as u8;
        fs::write(dir.join(format!("{name}.bsp")), bytes)?;
        channel.pool = Pool::Fixed(name.clone());
        channel.capacity = 4;
    }
    let mut hub = ServerRuntime::bind(config.prepare(None, None)?)?;
    let addr = hub.local_addr()?;
    let ticket_path = dir.join("operator.ticket");
    issuer
        .mint(
            77,
            "steam",
            "SignedRunner",
            "dev",
            "carve",
            carve_net::auth::now() + 300,
        )?
        .save(&ticket_path)?;

    let mut options =
        crate::options::Options::parse(vec!["--no-config".into(), "--no-game".into()])?
            .context("options")?;
    options.maps_dir = dir.clone();
    options.name = "GuestRunner".into();
    options.select_remote(addr);

    // 1. Connect as Guest, then install a Steam ticket mid-session.
    let mut guest = visit(&mut hub, &options)?;
    let guest_lease = guest.resume().context("guest lease")?.clone();
    assert!(guest_lease.ticket().is_none());
    assert_eq!(guest_lease.name(), "GuestRunner");
    guest.navigate(Navigate::Channel(1))?;
    let offer = loop {
        guest.poll_lobby()?;
        hub.step(Instant::now())?;
        if let Some(t) = guest.transition() {
            break t;
        }
        thread::sleep(Duration::from_millis(1));
    };
    options.profile.data.auth = Some(crate::config::ClientAuth {
        issuer_keys: vec![carve_net::auth::IssuerPin::new(
            "carve-dev",
            "dev",
            &issuer.public_key(),
        )],
    });
    options.profile.data.auth_ticket = Some(ticket_path.clone());
    let route = guest_lease.preflight(offer);
    let level = thread::scope(|scope| -> Result<_> {
        let worker = scope.spawn(|| options.select_world(Some(&route), || true, true));
        let start = Instant::now();
        while !worker.is_finished() {
            hub.step(Instant::now())?;
            ensure!(
                start.elapsed() < Duration::from_secs(6),
                "preflight stalled"
            );
            thread::yield_now();
        }
        worker.join().ok().context("worker panicked")?
    })?;
    assert_eq!(level.info.context("info")?.map.as_str(), "bhop_first");
    drop(guest);
    for _ in 0..20 {
        hub.step(Instant::now())?;
        thread::sleep(Duration::from_millis(1));
    }

    // 2. Reconnect with the installed ticket, then sign out and delete it mid-session.
    let mut signed = visit(&mut hub, &options)?;
    let signed_lease = signed.resume().context("signed lease")?.clone();
    assert!(signed_lease.ticket().is_some());
    assert_eq!(signed_lease.name(), "SignedRunner");
    signed.navigate(Navigate::Channel(2))?;
    let offer = loop {
        signed.poll_lobby()?;
        hub.step(Instant::now())?;
        if let Some(t) = signed.transition() {
            break t;
        }
        thread::sleep(Duration::from_millis(1));
    };
    options.profile.data.auth_ticket = None;
    fs::remove_file(&ticket_path)?;
    let route = signed_lease.preflight(offer);
    let level = thread::scope(|scope| -> Result<_> {
        let worker = scope.spawn(|| options.select_world(Some(&route), || true, true));
        let start = Instant::now();
        while !worker.is_finished() {
            hub.step(Instant::now())?;
            ensure!(
                start.elapsed() < Duration::from_secs(6),
                "preflight stalled"
            );
            thread::yield_now();
        }
        worker.join().ok().context("worker panicked")?
    })?;
    assert_eq!(level.info.context("info")?.map.as_str(), "bhop_second");
    let landing = signed_lease.landing();
    let fallback = thread::scope(|scope| -> Result<_> {
        let worker = scope.spawn(|| options.select_world(Some(&landing), || true, true));
        let start = Instant::now();
        while !worker.is_finished() {
            hub.step(Instant::now())?;
            ensure!(start.elapsed() < Duration::from_secs(6), "landing stalled");
            thread::yield_now();
        }
        worker.join().ok().context("worker panicked")?
    })?;
    assert_eq!(fallback.info.context("info")?.map.as_str(), "bhop_first");
    drop((signed, hub));
    fs::remove_dir_all(dir)?;
    Ok(())
}
