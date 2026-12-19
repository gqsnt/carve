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

#[test]
fn tab_survives_two_real_commits_until_release_or_blur() -> Result<()> {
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
    let mut game = Game::remote(first.clone(), remote, Default::default());
    let mut ui = Interface::default();
    let tab = Key::code(Tab);
    for (id, blur) in [(2, false), (1, true)] {
        let dest = &maps[id - 1];
        game.navigate(Navigate::Channel(id as u16))?;
        let initial = game.view.world_epoch;
        let start = Instant::now();
        let mut ready = false;
        loop {
            ensure!(
                start.elapsed() < Duration::from_secs(5),
                "transfer to {id} stalled"
            );
            hub.step(Instant::now())?;
            if let Some(offer) = game.transition() {
                match offer.phase {
                    Phase::Prepare if !ready => {
                        assert_eq!(offer.info.identity, dest.identity);
                        game.controls.key(tab, true);
                        assert_eq!(game.controls.owner, InputOwner::Peek);
                        game.prepared(Prepared {
                            destination: offer.destination,
                            ready: true,
                        })?;
                        ready = true;
                    }
                    Phase::Commit => {
                        assert!(ready);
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
        assert!(game.controls.scores);
        assert_eq!(game.controls.owner, InputOwner::Peek);
        assert_eq!(ui.flow.peek(), 1.);
        if blur {
            game.controls.clear();
        } else {
            game.controls.key(tab, false);
        }
        ui.update(&game, Duration::from_millis(150));
        assert_eq!(game.controls.owner, InputOwner::Play);
        assert!(!game.controls.scores);
        assert_eq!(ui.flow.peek(), 0.);
    }
    assert_eq!(hub.traffic().transfers, 2);
    game.disconnect();
    drop(hub);
    fs::remove_dir_all(dir)?;
    Ok(())
}
