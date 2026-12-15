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

#[test]
fn discovery_never_reserves_a_slot_or_starts_the_clock() -> Result<()> {
    use carve_net::{Browser, query};
    let mut server = common::server()?;
    server.set_capacity(1)?;
    let mut d = Dedicated::named(server, "127.0.0.1:0".parse()?, "Carve test • sprint")?;
    let addr = d.local_addr()?;
    let mut browser = Browser::default();
    for _ in 0..96 {
        browser.refresh([addr])?;
        let mut reply = None;
        let start = Instant::now();
        while reply.is_none() && start.elapsed() < Duration::from_secs(2) {
            d.poll()?;
            browser.poll(|v| reply = Some(v))?;
            std::thread::yield_now();
        }
        let reply = reply.context("missing info")?;
        assert_eq!(reply.info, d.info());
        assert_eq!(reply.address, addr);
    }
    assert_eq!(d.traffic().queries, 96);
    assert_eq!(d.traffic().joined, 0);
    assert_eq!(d.traffic().ticks, 0);
    assert_eq!(d.server.online(), 0);
    let r = connect(&mut d, "player", false)?;
    assert_eq!(r.info.players, 0);
    assert_eq!(r.info.capacity, 1);
    assert_eq!(r.info.name.as_str(), "Carve test • sprint");
    assert!(connect(&mut d, "full", false).is_err());
    let reply = std::thread::scope(|s| -> Result<_> {
        let q = s.spawn(|| query(addr, Duration::from_secs(2)));
        while !q.is_finished() {
            d.poll()?;
            std::thread::yield_now();
        }
        q.join().ok().context("query thread failed")?
    })?;
    assert_eq!(reply.info, d.info());
    assert_eq!(reply.info.players, 1);
    assert_eq!(d.traffic().ticks, 0);
    Ok(())
}

#[test]
fn changelevel_validates_before_swap_and_recovers_a_lost_notice() -> Result<()> {
    use carve_db::Sqlite;
    use carve_server::Server;
    use carve_sim::{Mode, Physics};
    use std::sync::Arc;
    let mut d = Dedicated::bind(common::server()?, "127.0.0.1:0".parse()?)?;
    let original = d.server.arena.clone();
    let mut a = connect(&mut d, "alpha", false)?;
    let mut b = connect(&mut d, "beta", false)?;
    let mut invalid = common::server()?;
    invalid.join("local", true)?;
    assert!(d.changelevel(invalid).is_err());
    assert_eq!(d.server.online(), 2);
    let mut next = common::arena()?;
    let new = Arc::get_mut(&mut next).context("unique arena")?;
    new.name = "surf_horizon".into();
    new.identity.gameplay += 1;
    let next = Server::new(next, Physics::SURF, Box::new(Sqlite::memory()?))?;
    d.changelevel(next)?;
    assert_eq!(d.traffic().levels, 1);
    assert_eq!(d.server.online(), 0);
    a.poll(&original.map)?;
    b.poll(&original.map)?;
    assert_eq!(a.change, Some(d.info()));
    let lost = b.change.take().context("missing Level")?;
    assert_eq!(lost.mode, Mode::Surf);
    assert_eq!(lost.map.as_str(), "surf_horizon");
    assert_eq!(lost.physics, Physics::SURF);
    std::thread::sleep(Duration::from_millis(110));
    b.step(
        &original.map,
        UserCmd::default(),
        Some(Text::from("!noclip").unwrap()),
    )?;
    d.poll()?;
    b.poll(&original.map)?;
    assert_eq!(b.change, Some(lost));
    assert_eq!(d.server.clock(), 0);
    assert_eq!(d.server.online(), 0);
    drop((a, b));
    d.poll()?;
    let next = connect(&mut d, "alpha", false)?;
    assert_eq!(next.info, lost);
    assert_eq!(d.server.online(), 1);
    assert_eq!(d.traffic().invalid, 0);
    Ok(())
}
