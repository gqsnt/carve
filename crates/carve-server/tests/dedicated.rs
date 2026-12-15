mod common;
use anyhow::{Context, Result, bail};
use carve_net::{Remote, Text};
use carve_server::Dedicated;
use carve_sim::{MoveMode, UserCmd, game::Phase};
use std::time::{Duration, Instant};

fn connect(service: &mut Dedicated, name: &str, wrong: bool) -> Result<Remote> {
    let addr = service.local_addr()?;
    let arena = service.server.arena.clone();
    let mut id = arena.identity;
    if wrong {
        id.supplement = 123;
    }
    std::thread::scope(|s| {
        let join = s.spawn(move || Remote::connect(addr, name, id, &arena.map));
        let start = Instant::now();
        while !join.is_finished() {
            service.poll()?;
            if start.elapsed() > Duration::from_secs(6) {
                bail!("loopback join timed out");
            }
            std::thread::yield_now();
        }
        join.join().ok().context("client panicked")?
    })
}

#[test]
fn two_players_actual_dedicated_sockets_chat_authority_and_timeout() -> Result<()> {
    let mut d = Dedicated::bind(common::server()?, "127.0.0.1:0".parse()?)?;
    assert!(connect(&mut d, "bad", true).is_err());
    let mut a = connect(&mut d, "alpha", false)?;
    assert!(connect(&mut d, "ALPHA", false).is_err());
    let mut b = connect(&mut d, "beta", false)?;
    let arena = d.server.arena.clone();
    assert_eq!(d.server.online(), 2);
    assert_eq!(a.physics, d.server.host.physics());
    for i in 1..=140 {
        let text = match i {
            10 => Some("say hi"),
            25 => Some("!zone start"),
            55 => Some("!noclip"),
            80 => Some("!saveloc"),
            115 => Some("!tele"),
            _ => None,
        }
        .map(|s| Text::from(s).unwrap());
        a.step(
            &arena.map,
            UserCmd {
                forward: 100.,
                yaw: 135.,
                ..UserCmd::default()
            },
            text,
        )?;
        b.step(
            &arena.map,
            UserCmd {
                forward: 200.,
                yaw: 0.,
                ..UserCmd::default()
            },
            None,
        )?;
        d.poll()?;
        let stats = d.tick(Instant::now());
        assert_eq!(stats.players, if i < 3 { 0 } else { 2 });
        a.poll(&arena.map)?;
        b.poll(&arena.map)?;
        if i == 20 {
            assert!(b.view().notice.unwrap().text.contains("alpha"));
            assert_eq!(a.peers().iter().flatten().count(), 1);
        }
        if i == 36 {
            assert!(a.view().notice.unwrap().text.contains("editors"));
        }
        if i == 65 {
            assert_eq!(a.view().player.mode, MoveMode::Noclip);
        }
    }
    assert!(a.stats().corrections > 0 && b.stats().snapshots > 100);
    assert_eq!(a.view().hud.phase, Phase::Practice);
    assert_eq!(b.view().hud.phase, Phase::Idle);
    assert_eq!(a.view().hud.saved, 1);
    assert_eq!(a.view().player.mode, MoveMode::Walk);
    assert_eq!(d.traffic().joined, 2);
    assert!(d.traffic().deltas > 200);
    assert_eq!(
        (
            d.traffic().plugin_errors,
            d.traffic().send_errors,
            d.traffic().gaps,
            d.traffic().invalid
        ),
        (0, 0, 0, 0)
    );
    drop(b);
    d.poll()?;
    assert_eq!(d.server.online(), 1);
    d.tick(Instant::now() + Duration::from_secs(11));
    assert_eq!(d.server.online(), 0);
    Ok(())
}

#[test]
fn idle_socket_wait_does_not_run_empty_ticks() -> Result<()> {
    let mut d = Dedicated::bind(common::server()?, "127.0.0.1:0".parse()?)?;
    let start = Instant::now();
    d.run(Some(Duration::from_millis(12)))?;
    assert!(start.elapsed() >= Duration::from_millis(12));
    assert_eq!(d.traffic().ticks, 0);
    Ok(())
}
