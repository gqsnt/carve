mod common;
mod fixtures;
use anyhow::{Context, Result, bail};
use carve_net::{Remote, Text};
use carve_server::ServerRuntime;
use carve_sim::{MoveMode, UserCmd, game::Phase};
use std::time::{Duration, Instant};

fn wait_until(label: &str, mut done: impl FnMut() -> Result<bool>) -> Result<()> {
    let start = Instant::now();
    while !done()? {
        if start.elapsed() > Duration::from_secs(2) {
            bail!("loopback {label} timed out");
        }
        std::thread::yield_now();
    }
    Ok(())
}
fn recv_server(service: &mut ServerRuntime, target: u64) -> Result<()> {
    wait_until("server receive", || {
        service.poll()?;
        Ok(service.traffic().received >= target)
    })
}
fn recv_snapshot(client: &mut Remote, map: &carve_sim::game::Map, target: u64) -> Result<()> {
    wait_until("client snapshot", || {
        client.poll(map)?;
        Ok(client.stats().snapshots >= target)
    })
}

fn connect(service: &mut ServerRuntime, name: &str, wrong: bool) -> Result<Remote> {
    connect_as(service, name, wrong, None)
}
fn connect_as(
    service: &mut ServerRuntime,
    name: &str,
    wrong: bool,
    ticket: Option<&carve_net::auth::Ticket>,
) -> Result<Remote> {
    let addr = service.local_addr()?;
    let arena = service.landing().context("missing world")?.arena.clone();
    let mut id = arena.identity;
    if wrong {
        id.supplement_sha256[0] ^= 1;
    }
    let trust = carve_net::HubTrust::Pinned(vec![service.public_key()]);
    std::thread::scope(|s| {
        let join = s.spawn(move || {
            Remote::connect_as(addr, name, id, &arena.map, ticket, &trust, || true)
                .map_err(anyhow::Error::from)
        });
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
    let mut d = ServerRuntime::single(common::server()?, "127.0.0.1:0".parse()?)?;
    assert!(connect(&mut d, "bad", true).is_err());
    let mut a = connect(&mut d, "alpha", false)?;
    assert!(connect(&mut d, "ALPHA", false).is_err());
    let mut b = connect(&mut d, "beta", false)?;
    let arena = d.landing().context("missing world")?.arena.clone();
    assert_eq!(d.landing().context("missing world")?.online(), 2);
    assert_eq!(
        a.physics,
        d.landing().context("missing world")?.host.physics()
    );
    let initial_view = a.view().view_epoch;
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
        let prev_srv = d.traffic().received;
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
        recv_server(&mut d, prev_srv + 2)?;
        let prev_snaps = d.traffic().snapshots;
        let prev_a = a.stats().snapshots;
        let prev_b = b.stats().snapshots;
        let stats = d.release(Instant::now())?;
        assert_eq!(stats.players, if i < 3 { 0 } else { 2 });
        if d.traffic().snapshots >= prev_snaps + 2 {
            recv_snapshot(&mut a, &arena.map, prev_a + 1)?;
            recv_snapshot(&mut b, &arena.map, prev_b + 1)?;
        } else {
            a.poll(&arena.map)?;
            b.poll(&arena.map)?;
        }
        if i == 20 {
            assert!(
                b.events()
                    .latest()
                    .context("event")?
                    .line
                    .text
                    .contains("alpha")
            );
            assert_eq!(a.peers().iter().flatten().count(), 1);
        }
        if i == 36 {
            assert!(
                a.events()
                    .latest()
                    .context("event")?
                    .line
                    .text
                    .contains("editors")
            );
        }
        if i == 65 {
            assert_eq!(a.view().player.mode, MoveMode::Noclip);
            assert_eq!(d.traffic().context_updates, 2, "one card per join");
            assert_eq!(initial_view, a.view().view_epoch);
            assert_eq!(
                a.context().context("missing card")?.view_epoch,
                initial_view
            );
        }
    }
    assert!(a.stats().corrections > 0 && b.stats().snapshots > 100);
    assert_eq!(
        a.context().copied(),
        Some(
            d.landing()
                .context("missing world")?
                .course_context(0)
                .context("runner")?
        )
    );
    assert_eq!(
        d.traffic().context_updates,
        3,
        "one card per join and one view change after teleport, no 1 Hz poll"
    );
    assert_ne!(initial_view, a.view().view_epoch);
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
    assert!(a.scores().is_none());
    assert_eq!(d.traffic().scoreboards, 0);
    for _ in 0..10 {
        a.request_scores()?;
    }
    wait_until("scoreboard", || {
        d.poll()?;
        a.poll(&arena.map)?;
        Ok(a.scores().is_some())
    })?;
    let table = a.scores().context("missing scoreboard")?;
    assert_eq!(table.slots.iter().flatten().count(), 2);
    let own = table.slots[table.viewer as usize].context("missing self")?;
    assert_eq!(&own.name, "alpha");
    assert_eq!(own.phase, Phase::Practice);
    let other = table.slots[1].context("missing beta")?;
    assert_eq!(&other.name, "beta");
    assert_eq!(other.phase, Phase::Idle);
    assert!(own.ping_ms.is_some() && other.ping_ms.is_some());
    assert!(b.scores().is_none());
    assert_eq!(d.traffic().scoreboards, 1);
    drop(b);
    d.poll()?;
    assert_eq!(d.landing().context("missing world")?.online(), 1);
    // Signed sessions retain the resume lease beyond the guest UDP timeout.
    d.release(Instant::now() + Duration::from_secs(11))?;
    assert_eq!(d.population(), 1);
    d.release(Instant::now() + carve_server::runtime::GRACE)?;
    assert_eq!(d.landing().context("missing world")?.online(), 0);
    Ok(())
}

#[test]
fn disconnect_releases_the_slot_once_and_keeps_the_last_frame() -> Result<()> {
    let mut d = ServerRuntime::single(common::server()?, "127.0.0.1:0".parse()?)?;
    let mut a = connect(&mut d, "alpha", false)?;
    let arena = d.landing().context("missing world")?.arena.clone();
    d.poll()?;
    let before = d.traffic().received;
    let last = a.view();
    a.disconnect();
    recv_server(&mut d, before + 1)?;
    assert_eq!(d.landing().context("missing world")?.online(), 0);
    assert_eq!(a.view(), last);
    assert!(a.poll(&arena.map).is_err());
    assert!(a.step(&arena.map, UserCmd::default(), None).is_err());
    assert!(a.request_scores().is_err());
    assert!(a.request_zones(0).is_err());
    a.disconnect();
    drop(a);
    d.poll()?;
    assert_eq!(d.traffic().received, before + 1);
    assert_eq!(d.traffic().invalid, 0);
    Ok(())
}

#[test]
fn idle_socket_wait_does_not_run_empty_ticks() -> Result<()> {
    let mut d = ServerRuntime::single(common::server()?, "127.0.0.1:0".parse()?)?;
    let start = Instant::now();
    d.serve(Some(Duration::from_millis(12)), None)?;
    assert!(start.elapsed() >= Duration::from_millis(12));
    assert_eq!(d.traffic().ticks, 0);
    Ok(())
}

#[test]
fn discovery_never_reserves_a_slot_or_starts_the_clock() -> Result<()> {
    use carve_net::{Browser, query};
    let mut server = common::server()?;
    server.set_capacity(1)?;
    let mut d = ServerRuntime::named(server, "127.0.0.1:0".parse()?, "Carve test • sprint")?;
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
        assert_eq!(reply.info, d.info().context("discovery")?);
        assert_eq!(reply.address, addr);
    }
    assert_eq!(d.traffic().queries, 96);
    assert_eq!(d.traffic().joined, 0);
    assert_eq!(d.traffic().ticks, 0);
    assert_eq!(d.landing().context("missing world")?.online(), 0);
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
    assert_eq!(reply.info, d.info().context("discovery")?);
    assert_eq!(reply.info.players, 1);
    assert_eq!(d.traffic().ticks, 0);
    Ok(())
}

#[test]
fn rotation_validates_before_swap_and_recovers_a_lost_notice() -> Result<()> {
    rotate(true)
}

#[test]
fn same_tick_broadcasts_arrive_in_order_across_a_lost_snapshot_window() -> Result<()> {
    use carve_net::{Hello, Inputs, MAX_PACKET, Receiver, decode, encode};
    use std::net::UdpSocket;
    let mut server = ServerRuntime::single(common::server()?, "127.0.0.1:0".parse()?)?;
    let arena = server.landing().context("missing world")?.arena.clone();
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.connect(server.local_addr()?)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    let hello = Hello::new(31, arena.identity, "Reader".try_into()?);
    let init = carve_net::auth::Initiator::new(hello)?;
    let mut data = [0; MAX_PACKET];
    let prev = server.traffic().received;
    socket.send(&encode::hello(0, init.hello).context("hello")?)?;
    recv_server(&mut server, prev + 1)?;
    let n = socket.recv(&mut data)?;
    let prev = server.traffic().received;
    socket.send(
        &init
            .answer(&decode(&data[..n]).context("cookie")?)
            .context("answer")?,
    )?;
    assert_eq!(server.traffic().exchanges, 0);
    recv_server(&mut server, prev + 1)?;
    let n = socket.recv(&mut data)?;
    let offer = decode(&data[..n]).context("bad packet")?;
    assert_eq!(offer.offer().context("missing offer")?.nonce, hello.nonce);
    let token = offer.token;
    let mut receiver = Receiver::new(token);
    let (_, mut security, join, _) = init.accept_hub(
        &data[..n],
        server.local_addr()?,
        carve_net::auth::Credentials {
            trust: &carve_net::HubTrust::Pinned(vec![server.public_key()]),
            ticket: None,
            resume: None,
        },
    )?;
    let prev = server.traffic().received;
    socket.send(&security.seal(&join).context("protected join")?)?;
    recv_server(&mut server, prev + 1)?;
    let mut state = carve_net::reliable::Channel::default();
    loop {
        let n = socket.recv(&mut data)?;
        let p = security.open(&mut data[..n]).context("unauthenticated")?;
        if p.kind == carve_net::PacketKind::Reliable {
            let reply = state.receive(&p, false)?;
            socket.send(
                &security
                    .seal(&reply.ack.context("ack")?)
                    .context("signed ack")?,
            )?;
        } else {
            receiver.accept(&arena.map, &p).context("join")?;
            break;
        }
    }
    let mut delivered = vec![];
    let mut events = carve_net::ordered::Inbox::default();
    for t in 1..=142 {
        let sent = server.traffic().sent;
        let mut input = Inputs {
            first: t,
            acknowledged: receiver.last(),
            ..Inputs::default()
        };
        input.commands.push(Default::default());
        let prev = server.traffic().received;
        socket.send(
            &security
                .seal(&encode::inputs(token, &input).context("cmd")?)
                .context("seal")?,
        )?;
        recv_server(&mut server, prev + 1)?;
        if t == 5 {
            for n in 1..=10 {
                server
                    .landing_mut()
                    .context("missing world")?
                    .broadcast(format_args!("finish {n}"));
            }
        }
        server.release(Instant::now())?;
        for _ in sent..server.traffic().sent {
            let n = socket.recv(&mut data)?;
            // Outlast the 64-frame delta history and drop every other
            // response outside the blackout. Movement must keep advancing.
            if (8..=85).contains(&t) || t % 2 == 0 {
                continue;
            }
            let p = security.open(&mut data[..n]).context("protected packet")?;
            if p.kind == carve_net::PacketKind::Events {
                let ack = events.receive(&p).context("events")?;
                socket.send(&security.seal(&ack).context("event ack")?)?;
                while let Some(e) = events.after(delivered.last().map(|l: &carve_net::Line| l.id)) {
                    delivered.push(e.line)
                }
            } else {
                let _ = receiver.accept(&arena.map, &p);
            }
        }
    }
    assert!(receiver.last().is_some_and(|t| t > 122));
    assert_eq!(events.counters.delivered, 10);
    assert_eq!(server.traffic().event_drops, 0);
    assert_eq!(delivered.len(), 10);
    for (i, line) in delivered.iter().enumerate() {
        assert_eq!(line.text.as_str(), format!("finish {}", i + 1));
    }
    assert_eq!(server.traffic().send_errors, 0);
    assert_eq!(server.traffic().gaps, 0);
    assert!(server.traffic().snapshots >= 140);
    Ok(())
}

#[test]
fn overlay_is_opt_in_cached_and_obeys_feature_selection() -> Result<()> {
    use carve_db::Sqlite;
    use carve_plugins::{Features, Setup};
    use carve_server::Server;
    use carve_sim::Physics;
    for enabled in [false, true] {
        let arena = common::arena()?;
        let mut db = Sqlite::memory()?;
        common::add_course(&mut db)?;
        let mut setup = Setup::for_map("bhop_test");
        if !enabled {
            setup.features = Features::NONE;
        }
        let server = Server::configured(arena.clone(), Physics::BHOP, Box::new(db), setup)?;
        let mut d = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
        let mut a = connect(&mut d, "runner", false)?;
        assert_eq!(a.info.has(carve_net::ServerInfo::ZONES), enabled);
        assert!(a.zones(0).is_empty());
        d.poll()?;
        assert_eq!(d.traffic().course_updates, 1);
        let before = d.traffic().received;
        for _ in 0..10 {
            a.request_zones(0)?;
        }
        d.poll()?;
        a.poll(&arena.map)?;
        assert_eq!(d.traffic().course_updates, 1);
        assert_eq!(d.traffic().received, before);
        if enabled {
            let course = d
                .landing()
                .context("missing world")?
                .host
                .courses()
                .track(0)
                .context("missing main track")?;
            let rows = course.zones.clone();
            assert!(rows.iter().any(|z| z.spawn.is_some()));
            assert_eq!(a.zones(0), rows);
        } else {
            assert!(a.zones(0).is_empty());
        }
        assert!(a.zones(1).is_empty());
        assert_eq!(d.traffic().invalid, 0);
    }
    Ok(())
}

#[test]
fn stored_local_and_lossy_udp_inputs_reproduce_subtick_finishes() -> Result<()> {
    use carve_db::{BoardReader, Sqlite};
    use carve_plugins::cin;
    use carve_server::{Local, Server};
    use carve_sim::{Physics, buttons};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    std::fs::create_dir_all(&root)?;
    let arena = common::arena()?;
    for udp in [false, true] {
        let file = root.join(format!(
            "verify-{}-{udp}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let mut db = Sqlite::open(&file)?;
        common::add_course(&mut db)?;
        let server = Server::new(arena.clone(), Physics::BHOP, Box::new(db))?;
        let cmd = |i| UserCmd {
            forward: if i < 270 { 0. } else { 400. },
            buttons: if i == 283 { buttons::JUMP } else { 0 },
            pitch: if i % 2 == 0 { 1. } else { -1. },
            ..Default::default()
        };
        let board;
        let mut gaps = 0;
        if udp {
            let issuer = carve_net::auth::Issuer::generate()?;
            let mut server = server;
            server.auth.issuer = issuer.public_key();
            server.auth.allow_guest = false;
            let mut d = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
            let cert = issuer.mint(
                8001,
                "issuer",
                "tester",
                "dev",
                "carve",
                carve_net::auth::now() + 60,
            )?;
            assert!(connect(&mut d, "tester", false).is_err());
            let mut a = connect_as(&mut d, "tester", false, Some(&cert))?;
            let slot = d
                .landing()
                .context("missing world")?
                .session(0)
                .context("slot")?;
            let local:i64=rusqlite::Connection::open(&file)?.query_row("SELECT account_id FROM identities WHERE issuer='carve-dev' AND provider='issuer' AND subject='8001'",[],|r|r.get(0))?;
            assert_eq!(slot.runner.id.0, local);
            assert_ne!(local, 8001);
            assert_eq!(
                slot.principal.as_ref().context("verified subject")?.subject,
                "8001"
            );

            for i in 1..=620 {
                let prev_srv = d.traffic().received;
                a.step(&arena.map, cmd(i), None)?;
                // Delay and supersede more than the entire redundancy
                // window. The authoritative inbox must fill real gaps.
                if !(326..=340).contains(&i) {
                    recv_server(&mut d, prev_srv + 1)?;
                }
                let prev_snaps = d.traffic().snapshots;
                let prev_a = a.stats().snapshots;
                let stats = d.release(Instant::now())?;
                assert_eq!(stats.errors, 0);
                gaps += stats.gaps;
                if d.traffic().snapshots > prev_snaps {
                    recv_snapshot(&mut a, &arena.map, prev_a + 1)?;
                } else {
                    a.poll(&arena.map)?;
                }
            }
            assert!(gaps > 0);
            board = d
                .landing()
                .context("missing world")?
                .session(0)
                .context("UDP runner")?
                .runner
                .board();
            d.landing_mut().context("missing world")?.flush_records()?;
        } else {
            let mut l = Local::new(server, "tester")?;
            for i in 1..=620 {
                l.step(cmd(i), None)?;
            }
            board = l.server.session(l.id()).context("runner")?.runner.board();
            l.server.flush_records()?;
            check_local_watch(&mut l)?;
        }
        let mut db = Sqlite::open(&file)?;
        let best = db.best(board, None)?.context("missing finish")?;
        let (run, splits, data) = db.stored_inputs(best.id)?;
        let proof = cin::verify(&arena.map, &data)?;
        assert_eq!(proof.run, run);
        assert!(proof.applied > proof.run.ticks + 256);
        assert!(proof.checkpoints >= 2 && run.elapsed_ns % 10_000_000 != 0);
        assert_eq!(proof.splits, splits);
        println!(
            "verified UDP={udp} gap-fill={gaps} applied={} ticks={} ns={} bytes={} hashes={}",
            proof.applied,
            run.ticks,
            run.elapsed_ns,
            data.len(),
            proof.checkpoints
        );
        let mut raw = carve_db::blob::unpack_inputs(&data)?;
        let n = raw.len();
        raw[n - 1] ^= 1;
        assert!(cin::verify(&arena.map, &carve_db::blob::pack_inputs(&raw)?).is_err());
        for len in [0, 4, 8, data.len() - 1] {
            assert!(cin::verify(&arena.map, &data[..len]).is_err());
        }
        assert_eq!(db.gc(false)?, (0, 0));
        assert_eq!(db.gc(true)?, (0, 0));
        let archived = db.stored_revision(board.content)?;
        let (level, _) = carve_bsp::collision::cooked::decode(&archived)?;
        let restored = carve_sim::game::Map::compile(level)?;
        assert_eq!(cin::verify(&restored, &data)?.run, run);
    }
    Ok(())
}

#[test]
fn no_pre_cookie_public_key_work_or_slot_reservations() -> Result<()> {
    use carve_net::{Hello, encode};
    let mut d = ServerRuntime::single(common::server()?, "127.0.0.1:0".parse()?)?;
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    socket.connect(d.local_addr()?)?;
    for n in 1..=512 {
        let mut hello = encode::hello(
            0,
            Hello::new(
                n,
                d.landing().context("missing world")?.arena.identity,
                "bad".try_into()?,
            ),
        )
        .unwrap();
        if n % 2 == 0 {
            hello[15] ^= 1;
        }
        socket.send(&hello)?;
        d.poll()?;
    }
    recv_server(&mut d, 512)?;
    assert_eq!(d.traffic().exchanges, 0);
    assert_eq!(d.traffic().admissions, 0);
    assert_eq!(d.traffic().received, 512);
    assert_eq!(d.landing().context("missing world")?.online(), 0);
    let guest = connect(&mut d, "guest", false)?;
    assert!(
        d.landing()
            .context("missing world")?
            .session(0)
            .unwrap()
            .runner
            .id
            .unranked()
    );
    drop(guest);
    Ok(())
}

#[test]
fn signed_menu_channel_pages_both_boards_and_rejects_stale_input() -> Result<()> {
    use carve_net::menu::Kind;
    use carve_sim::{Style, TickRate};
    let mut d = ServerRuntime::single(common::server()?, "127.0.0.1:0".parse()?)?;
    let mut r = connect(&mut d, "menu", false)?;
    let arena = d.landing().context("missing world")?.arena.clone();
    let board = d
        .landing()
        .context("missing world")?
        .session(0)
        .context("no slot")?
        .runner
        .board();
    let db = d.landing_mut().context("missing world")?.host.storage();
    for i in 0..7 {
        let player = db.player(&format!("runner-{i}"))?;
        let ticks = 1200 + i * 25;
        db.submit(
            carve_db::Run {
                board,
                player,
                rate: TickRate::Hundred,
                ticks,
                elapsed_ns: u64::from(ticks) * 10_000_000,
                jumps: 3,
                strafes: 1,
                sync: 0,
                finish_speed: None,
            },
            &[],
            None,
        )?;
    }
    let pump = |r: &mut Remote, d: &mut ServerRuntime, line: Option<&str>| -> Result<()> {
        for tick in 0..15 {
            r.step(
                &arena.map,
                UserCmd::default(),
                if tick == 0 {
                    line.map(|s| Text::from(s).unwrap())
                } else {
                    None
                },
            )?;
            d.poll()?;
            d.release(Instant::now())?;
            r.poll(&arena.map)?;
        }
        Ok(())
    };
    pump(&mut r, &mut d, Some("!wr"))?;
    let m = r.sheet().context("missing records")?;
    assert_eq!(
        (m.kind, m.page, m.pages, m.rows.len()),
        (Kind::Records, 1, 2, 5)
    );
    assert_eq!(
        d.landing()
            .context("missing world")?
            .session(0)
            .and_then(|s| s.sheet()),
        Some(m)
    );
    let next = m.digit(8).context("next")?;
    r.ask(next)?;
    pump(&mut r, &mut d, None)?;
    let m = r.sheet().context("missing page 2")?;
    assert_eq!(m.page, 2);
    let pick = m.digit(1).context("pick")?;
    assert_eq!(m.rows[0].label.as_str(), "runner-5");
    assert_ne!(pick.generation, next.generation);
    assert!(
        d.landing_mut()
            .context("missing world")?
            .ask(0, next)
            .is_err()
    );
    assert!(r.ask(next).is_err());
    r.ask(pick)?;
    pump(&mut r, &mut d, None)?;
    assert!(r.sheet().is_none());
    assert!(
        d.landing_mut()
            .context("missing world")?
            .ask(0, pick)
            .is_err()
    );
    pump(&mut r, &mut d, Some("sm_style"))?;
    let m = r.sheet().context("styles")?;
    assert_eq!(
        (m.kind, m.page, m.pages, m.rows.len()),
        (Kind::Styles, 1, 1, 2)
    );
    assert_eq!(m.rows[0].label.as_str(), Style::Normal.label());
    assert_eq!(m.rows[1].label.as_str(), Style::Scroll.label());
    assert!(m.digit(8).is_none());
    assert_eq!(
        d.landing()
            .context("missing world")?
            .session(0)
            .and_then(|s| s.sheet()),
        Some(m)
    );
    let pick = m.digit(2).context("scroll")?;
    r.ask(pick)?;
    pump(&mut r, &mut d, None)?;
    assert!(r.sheet().is_none());
    assert!(
        d.landing_mut()
            .context("missing world")?
            .ask(0, pick)
            .is_err()
    );
    assert_eq!(r.view().player.style, Style::Scroll);
    assert!(r.widgets().0.iter().all(Option::is_none));
    assert_eq!(d.traffic().plugin_errors, 0);
    Ok(())
}

#[test]
fn network_bans_cover_other_accounts_before_slot_reservation() -> Result<()> {
    use carve_db::AccountId;
    use carve_net::auth::{self, Issuer};
    let mut s = common::server()?;
    let issuer = Issuer::generate()?;
    s.auth.issuer = issuer.public_key();
    s.set_owners(&[1])?;
    let ticket = issuer.mint(2, "issuer", "visitor", "dev", "carve", auth::now() + 60)?;
    let mut d = ServerRuntime::single(s, "127.0.0.1:0".parse()?)?;
    let owner = d.landing_mut().context("missing world")?.join_as(
        AccountId(1),
        "issuer",
        "owner",
        false,
    )?;
    for scope in ["cidr=127.0.0.0/24", "ip"] {
        let mut peer = connect_as(&mut d, "visitor", false, Some(&ticket))?;
        assert_eq!(d.landing().context("missing world")?.online(), 2);
        assert!(
            d.landing_mut()
                .context("missing world")?
                .command(owner, "!ban visitor 1h cidr=10.10.0.0/16 unrelated")
                .is_err()
        );
        d.landing_mut()
            .context("missing world")?
            .command(owner, &format!("!ban visitor 1h {scope} conduct"))?;
        d.release(Instant::now())?;
        wait_until("ban disconnect", || {
            Ok(peer
                .poll(&d.landing().context("missing world")?.arena.map)
                .is_err())
        })?;
        let before = d.traffic().joined;
        assert!(
            matches!(connect(&mut d,"another",false),Err(e) if e.to_string().contains("banned"))
        );
        assert!(connect_as(&mut d, "visitor", false, Some(&ticket)).is_err());
        assert_eq!(d.traffic().joined, before);
        assert_eq!(d.landing().context("missing world")?.online(), 1);
        d.landing_mut()
            .context("missing world")?
            .command(owner, "!unban 2 reviewed")?;
        d.release(Instant::now())?;
    }
    Ok(())
}

/// A signed-in, local, synthetic WR on the same flat course at both native
/// rates. Compare decompressed bytes so a zstd encoder upgrade is harmless.
#[test]
fn golden_cin_wr_regression() -> Result<()> {
    use carve_db::{AdminPort, BoardReader, Sqlite};
    use carve_server::{Local, Server};
    use carve_sim::{Physics, buttons};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    std::fs::create_dir_all(&root)?;
    let arena = common::arena()?;
    for (cfg, expected_ns, fixture, packed_sha256) in [
        (
            Physics {
                revision: carve_sim::SimRevision::V1,
                ..Physics::BHOP
            },
            1_731_471_996,
            include_str!("golden/css_bhop_v1.cin.hex"),
            "1a8547da71049009010afa451fe255c1000af24b20c756216ac4519ce4698e35",
        ),
        (
            Physics {
                revision: carve_sim::SimRevision::V1,
                max_velocity: 10000.,
                ..Physics::SURF
            },
            1_602_785_997,
            include_str!("golden/css_surf_v1.cin.hex"),
            "78780f1d86a28bb48f78df3a3a21095bf63e58a67800faa75e71c8fd971ed99e",
        ),
        (
            Physics {
                revision: carve_sim::SimRevision::V1,
                ..Physics::SDK
            },
            1_578_313_560,
            include_str!("golden/sdk_v1.cin.hex"),
            "6c23a31b6d0682e3d27486f482a8d76960105dbdee8e9c0f7d696f5834e44b17",
        ),
        (
            Physics::BHOP,
            1_731_471_996,
            include_str!("golden/css_bhop_v2.cin.hex"),
            "e11897b19d923adc00b3ff8ba0719f5b773f65d69c00e5206f6675782f29a004",
        ),
        (
            Physics::SURF,
            1_602_785_997,
            include_str!("golden/css_surf_v2.cin.hex"),
            "6399fc940512e737ec4c9c3878749aaa93cc097a0b65331e5afde5783fad0b3e",
        ),
        (
            Physics::SDK,
            1_578_313_560,
            include_str!("golden/sdk_v2.cin.hex"),
            "8c9344b6f4e4edd9cdc86c6986eb5ecc5f00f8e3435a20b5e1438979376de2d6",
        ),
    ] {
        let hex = fixture.trim();
        assert!(hex.is_ascii() && hex.len().is_multiple_of(2));
        let frozen = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()?;
        // The archived CIN1 file itself is sealed. A fresh encoder is still
        // compared below on its uncompressed payload across zstd releases.
        use sha2::{Digest, Sha256};
        assert_eq!(format!("{:x}", Sha256::digest(&frozen)), packed_sha256);
        let verified = carve_plugins::cin::verify(&arena.map, &frozen)?;
        assert_eq!(verified.manifest.physics.bytes(), cfg.bytes());
        assert_eq!(verified.signals.samples, u64::from(verified.applied));
        assert_eq!(verified.run.elapsed_ns, expected_ns);
        assert!(verified.checkpoints >= 2);
        let version = cfg.sim_version();
        let file = root.join(format!(
            "golden-{}-{}-{}.db",
            version.name(),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let mut db = Sqlite::open(&file)?;
        common::add_course(&mut db)?;
        let mut local = Local::new(Server::new(arena.clone(), cfg, Box::new(db))?, "golden")?;
        for i in 1..=620 {
            local.step(
                UserCmd {
                    forward: if i < 270 { 0. } else { 400. },
                    buttons: match i {
                        283 | 346 | 424 => buttons::JUMP,
                        300..=312 => buttons::DUCK,
                        _ => 0,
                    },
                    yaw: match i {
                        275..=303 => 3.125,
                        304..=326 => -4.25,
                        _ => 0.,
                    },
                    pitch: if i % 2 == 0 { 1. } else { -1. },
                    ..Default::default()
                },
                None,
            )?;
        }
        let board = local
            .server
            .session(local.id())
            .context("runner")?
            .runner
            .board();
        assert_eq!(board.sim_version, version);
        local.server.flush_records()?;
        drop(local);
        let mut db = Sqlite::open(&file)?;
        let best = db.best(board, None)?.context("missing WR")?;
        let (run, splits, data) = db.stored_inputs(best.id)?;
        let proof = carve_plugins::cin::verify(&arena.map, &data)?;
        assert_eq!(proof.run, run);
        assert_eq!(proof.splits, splits);
        println!(
            "{} applied={} ns={} bytes={}",
            version.name(),
            proof.applied,
            run.elapsed_ns,
            data.len()
        );
        // This fixture uses Bhop mode even with a Surf/SDK physics
        // override. Rebuild only the versioned program and its hashes.
        // Every anchor, applied command, split and finish stays frozen.
        let mut expected_run = verified.run;
        let mut expected = carve_db::blob::unpack_inputs(&frozen)?;
        assert_eq!(verified.manifest.sim_version, version);
        if cfg.revision == carve_sim::SimRevision::V1 {
            assert_eq!(&expected[..4], b"VFY2");
            expected[..4].copy_from_slice(b"LCL1");
        } else {
            assert_eq!(&expected[..4], b"LCL1");
            let pos = expected
                .windows(4)
                .position(|b| b == b"CRS1")
                .context("CRS1")?;
            let len = u32::from_le_bytes(expected[pos - 4..pos].try_into()?) as usize;
            expected[pos - 4..pos].copy_from_slice(&((len + 1) as u32).to_le_bytes());
            expected[pos..pos + 4].copy_from_slice(b"CRS2");
            expected.insert(pos + len, 1);
            let rules =
                carve_sim::game::CourseRules::decode(&arena.map, &expected[pos..=pos + len])
                    .context("CRS2")?;
            // The straight launch is legal under both ground caps. Rebuild
            // the archived CRS2 proof from the frozen transcript, including
            // the original flat-course SHA and the original CRV20 manifest.
            let wire = carve_sim::RulesManifest {
                physics: cfg,
                style: carve_sim::Style::Normal,
                course: Sha256::digest(&expected[pos..=pos + len]).into(),
            };
            let mut bytes = 7u32.to_le_bytes().to_vec();
            bytes.extend(wire.digest());
            bytes.extend(&expected[pos..=pos + len]);
            assert_eq!(wire.course, rules.wire_digest());
            assert_ne!(wire.course, rules.digest());
            assert!(carve_net::ActiveCourse::decode(&arena.map, cfg, &bytes).is_none());
            let live = carve_sim::RulesManifest {
                course: rules.digest(),
                ..wire
            };
            bytes[4..36].copy_from_slice(&live.digest());
            let active =
                carve_net::ActiveCourse::decode(&arena.map, cfg, &bytes).context("CRV20")?;
            assert_eq!(active.manifest, live);
            assert_eq!(active.encode().as_ref(), bytes);
            assert_eq!(active.rules.digest(), rules.digest());
            let mut manifest = carve_net::Manifest {
                content: Default::default(),
                course: live.course,
                rules: live.digest(),
                files: vec![],
            };
            assert!(active.matches(&manifest));
            manifest.course = wire.course;
            assert!(!active.matches(&manifest));
            manifest.rules = wire.digest();
            assert!(!active.matches(&manifest));
            let mut archived = expected.clone();
            archived[pos - 68..pos - 36].copy_from_slice(&wire.course);
            archived[pos - 36..pos - 4].copy_from_slice(&wire.digest());
            let historic =
                carve_plugins::cin::verify(&arena.map, &carve_db::blob::pack_inputs(&archived)?)?;
            assert_eq!(historic.run.elapsed_ns, expected_ns);
            assert_eq!(historic.run.board.rules, wire.digest());

            let digest = rules.digest();
            let board = carve_sim::RulesManifest {
                physics: cfg,
                style: run.board.style,
                course: digest,
            }
            .digest();
            assert_ne!(expected_run.board.rules, board);
            assert_ne!(wire.digest(), board);
            archived[pos - 36..pos - 4].copy_from_slice(&board);
            for (hash, reason) in [
                (wire.course, "rules fingerprint mismatch"),
                ([0; 32], "wrong course digest"),
            ] {
                archived[pos - 68..pos - 36].copy_from_slice(&hash);
                let error = carve_plugins::cin::verify(
                    &arena.map,
                    &carve_db::blob::pack_inputs(&archived)?,
                )
                .err()
                .context("inconsistent launch identity accepted")?;
                assert!(error.to_string().contains(reason), "{error}");
            }
            expected_run.board.rules = board;
            expected[pos - 68..pos - 36].copy_from_slice(&digest);
            expected[pos - 36..pos - 4].copy_from_slice(&board);
        }
        assert_eq!(expected_run, run);
        let mut wrong = expected.clone();
        wrong[4] = 3 - wrong[4];
        assert!(
            carve_plugins::cin::verify(&arena.map, &carve_db::blob::pack_inputs(&wrong)?).is_err()
        );
        assert_eq!(carve_db::blob::unpack_inputs(&data)?, expected);
        db.invalidate(best.id, run.player, "golden retention test")?;
        assert_eq!(db.gc(true)?, (0, 0));
        let raw = db.stored_revision(board.content)?;
        let store = db.blobs()?;
        let key = carve_db::BlobStore::put(store, carve_db::Kind::Simulation, &raw)?;
        std::fs::remove_file(store.path(key))?;
        assert!(db.stored_revision(board.content).is_err());
        db.mount(arena.map.revision(42, 0))?;
        assert_eq!(db.stored_revision(board.content)?, raw);
        let level = carve_bsp::collision::cooked::decode(&raw)?.0;
        let restored = carve_sim::game::Map::compile(level)?;
        assert_eq!(carve_plugins::cin::verify(&restored, &data)?.run, run);
    }
    Ok(())
}

#[test]
fn two_spectators_one_target_packet_and_no_slot_alias() -> Result<()> {
    use carve_sim::buttons;
    let mut d = ServerRuntime::single(common::server()?, "127.0.0.1:0".parse()?)?;
    let arena = d.landing().context("missing world")?.arena.clone();
    let mut target = connect(&mut d, "Pilot", false)?;
    let mut watchers = [
        connect(&mut d, "Blue", false)?,
        connect(&mut d, "Mint", false)?,
    ];
    let id = d
        .landing()
        .context("missing world")?
        .session(0)
        .context("pilot")?
        .session;
    assert!(id.0 > 32);
    assert!(
        d.landing_mut()
            .context("missing world")?
            .command(1, "!spec 0")
            .is_err()
    );
    let watch = Text::from(&format!("!spec {id}")).unwrap();
    watchers[0].watch_ask(carve_net::watch::WatchAsk { ssj_enabled: true })?;
    d.landing_mut()
        .context("missing world")?
        .command(0, "!scout")?;
    for i in 0..96 {
        let prev_srv = d.traffic().received;
        target.step(
            &arena.map,
            UserCmd {
                forward: 140.,
                side: 250.,
                buttons: buttons::JUMP | buttons::RIGHT,
                yaw: i as f32 * 1.4,
                ..Default::default()
            },
            None,
        )?;
        for w in &mut watchers {
            w.step(&arena.map, UserCmd::default(), (i == 4).then_some(watch))?;
        }
        recv_server(&mut d, prev_srv + 3)?;
        let prev_snaps = d.traffic().snapshots;
        let prev_t = target.stats().snapshots;
        let prev_w = [watchers[0].stats().snapshots, watchers[1].stats().snapshots];
        assert_eq!(d.release(Instant::now())?.errors, 0);
        if d.traffic().snapshots >= prev_snaps + 3 {
            recv_snapshot(&mut target, &arena.map, prev_t + 1)?;
        } else {
            target.poll(&arena.map)?;
        }
        for (w, prev) in watchers.iter_mut().zip(prev_w) {
            if d.traffic().snapshots >= prev_snaps + 3 {
                recv_snapshot(w, &arena.map, prev + 1)?;
            } else {
                w.poll(&arena.map)?;
            }
            if i >= 10 {
                let v = w.view();
                assert_eq!(v.focus, Some(id));
                let info = v.hud.watching.context("lost focus")?;
                assert_eq!(info.weapon, carve_sim::Weapon::Scout);
                assert_eq!(info.buttons, buttons::JUMP | buttons::RIGHT);
                assert_eq!(v.widgets, target.view().widgets);
                assert_eq!(v.hud.split_ns, target.view().hud.split_ns);
                let live = d
                    .landing()
                    .context("missing world")?
                    .session(0)
                    .context("pilot")?;
                assert_eq!(v.hud.elapsed_ns, live.runner.hud_facts().elapsed_ns);
                assert!(
                    v.ghosts[0]
                        .context("target")?
                        .position
                        .distance(live.runner.player.position)
                        < 0.05
                );
            }
        }
    }
    assert_eq!(target.view().widgets, carve_net::Values::default());
    for peer in &watchers {
        assert_eq!(peer.view().widgets, target.view().widgets);
    }
    let traffic = d.traffic();
    assert!(traffic.feed_encodes > 80);
    for w in &watchers {
        let meta = w.watch_meta().context("missing live presentation")?;
        assert_eq!(meta.eligible_live_count, 1);
        assert_eq!(meta.holder_name.as_str(), "Pilot");
        assert_eq!(meta.selector, carve_net::watch::Selector::Live(id));
    }
    let samples = watchers[0]
        .watch_samples()
        .context("missing opted-in samples")?;
    assert_eq!(samples.samples.len(), carve_net::watch::WINDOW);
    assert!(watchers[1].watch_samples().is_none());
    assert!(traffic.watch_asks >= 3 && traffic.watch_meta >= 2);
    assert!((20..40).contains(&traffic.watch_batches), "{traffic:?}");
    assert_eq!(traffic.feed_recipients, traffic.feed_encodes * 2);
    assert_eq!(traffic.send_errors, 0);
    let viewer = d
        .landing()
        .context("missing world")?
        .session(1)
        .context("viewer")?
        .session;
    assert!(
        d.landing_mut()
            .context("missing world")?
            .watch(0, viewer)
            .is_err()
    );
    let prev_srv = d.traffic().received;
    target.disconnect();
    recv_server(&mut d, prev_srv + 1)?;
    let _next = connect(&mut d, "Other", false)?;
    assert_ne!(
        id,
        d.landing()
            .context("missing world")?
            .session(0)
            .context("replacement")?
            .session
    );
    assert!(d.landing().context("missing world")?.focus(1).is_none());
    d.release(Instant::now())?;
    assert!(
        !d.landing()
            .context("missing world")?
            .session(1)
            .context("viewer")?
            .runner
            .watching()
    );
    assert!(
        d.landing_mut()
            .context("missing world")?
            .watch(1, id)
            .is_err()
    );
    Ok(())
}

#[test]
fn map_sheets_are_server_authorized() -> Result<()> {
    use carve_net::menu::Kind;
    use carve_plugins::Setup;
    let mut setup = Setup::for_map("bhop_test");
    setup.rotation = (0..9).map(|i| format!("bhop_{i}")).collect();
    let mut server = carve_server::Server::configured(
        common::arena()?,
        carve_sim::Physics::BHOP,
        Box::new(carve_db::Sqlite::memory()?),
        setup,
    )?;
    let id = server.join("Sam", false)?;
    let choose = |s: &mut carve_server::Server, digit| -> Result<()> {
        let ask = s
            .session(id)
            .unwrap()
            .sheet()
            .unwrap()
            .digit(digit)
            .context("digit")?;
        s.ask(id, ask)
    };
    server.command(id, "!maps")?;
    choose(&mut server, 8)?;
    let menu = server.session(id).unwrap().sheet().unwrap();
    assert_eq!((menu.kind, menu.page, menu.pages), (Kind::Maps, 2, 2));
    assert_eq!(
        carve_net::menu::Sheet::decode(&menu.encode().unwrap()).as_ref(),
        Some(menu)
    );
    choose(&mut server, 1)?;
    assert!(server.session(id).unwrap().sheet().is_none());
    assert!(
        server
            .session(id)
            .unwrap()
            .runner
            .latest_notice()
            .text
            .contains("bhop_5")
    );
    Ok(())
}

#[test]
fn signed_prepare_ready_commit_is_generation_bound() -> Result<()> {
    rotate(false)
}

// Proxy both directions on the same socket. During the blackout the client
// sends input but receives neither the original Prepare nor its first retry.
fn rotate(blackout: bool) -> Result<()> {
    use carve_net::{
        MAX_PACKET,
        world::{Phase, Prepared},
    };
    use std::{io::ErrorKind, net::UdpSocket};
    let f = fixtures::Fixture::new()?;
    let mut c = f.config();
    c.hub.enabled = false;
    c.hub.rotation_seconds = 5;
    c.hub.countdown_seconds = 2;
    let mut h = ServerRuntime::bind(c.prepare(None, None)?)?;
    let server = h.local_addr()?;
    let proxy = UdpSocket::bind("127.0.0.1:0")?;
    proxy.set_nonblocking(true)?;
    let mut client = None;
    let mut forward = |drop: bool| -> Result<usize> {
        let mut bytes = [0; MAX_PACKET + 1];
        let mut lost = 0;
        loop {
            let (n, from) = match proxy.recv_from(&mut bytes) {
                Ok(packet) => packet,
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(lost),
                Err(e) => return Err(e.into()),
            };
            if from == server {
                if drop {
                    lost += 1;
                } else {
                    proxy.send_to(&bytes[..n], client.context("missing client")?)?;
                }
            } else {
                client = Some(from);
                proxy.send_to(&bytes[..n], server)?;
            }
        }
    };
    let original = h.landing().context("head")?.arena.clone();
    let mut r = std::thread::scope(|s| -> Result<Remote> {
        let addr = proxy.local_addr()?;
        let map = &original;
        let trust = carve_net::HubTrust::Pinned(vec![h.public_key()]);
        let join = s.spawn(move || {
            Remote::connect(addr, "Rider", map.identity, &map.map, &trust)
                .map_err(anyhow::Error::from)
        });
        wait_until("signed connection", || {
            forward(false)?;
            h.poll()?;
            Ok(join.is_finished())
        })?;
        join.join().ok().context("client panicked")?
    })?;
    let second = connect(&mut h, "Other", false)?;
    assert!(h.request("unknown_map").is_err());
    assert_eq!(h.population(), 2);
    let epoch = r.view().world_epoch;
    let (id, state, _, _) = h.worlds().next().context("head")?;
    anyhow::ensure!(state.active(), "inactive head");
    let lease = h.lease(id.generation).context("head lease")?;
    let mut t = lease - Duration::from_millis(1800);
    wait_until("preload", || {
        h.step(t)?;
        Ok(h.worlds().count() == 2)
    })?;
    let mut lost = 0;
    for i in 0..110 {
        let drop = blackout && i < 24;
        r.step(&original.map, UserCmd::default(), None)?;
        lost += forward(drop)?;
        t += Duration::from_millis(10);
        h.step(t)?;
        lost += forward(drop)?;
        r.poll(&original.map)?;
        if drop {
            assert!(r.transition().is_none());
        }
        if r.transition().is_some() {
            break;
        }
    }
    assert_eq!(lost > 0, blackout);
    let prepare = r.transition().context("lost prepare")?;
    assert_eq!(prepare.phase, Phase::Prepare);
    assert_eq!(prepare.info.map.as_str(), fixtures::MAPS[1]);
    let mut stale = prepare.destination;
    stale.serial = stale.serial.wrapping_add(1);
    assert!(
        r.prepared(Prepared {
            destination: stale,
            ready: true
        })
        .is_err()
    );
    let ack = Prepared {
        destination: prepare.destination,
        ready: true,
    };
    r.prepared(ack)?;
    for _ in 0..10 {
        r.step(&original.map, UserCmd::default(), None)?;
        forward(false)?;
        t += Duration::from_millis(10);
        h.step(t)?;
        forward(false)?;
        r.poll(&original.map)?;
        assert_eq!(r.transition(), Some(prepare));
    }
    assert!(r.poll_commit(&original.map, prepare).is_err());
    t = lease;
    wait_until("commit", || {
        forward(false)?;
        h.step(t)?;
        t += Duration::from_millis(10);
        forward(false)?;
        r.poll(&original.map)?;
        Ok(r.transition().is_some_and(|v| v.phase == Phase::Commit))
    })?;
    let commit = r.transition().context("missing commit")?;
    assert_eq!(commit.destination, prepare.destination);
    assert_eq!(commit.info, prepare.info);
    assert_eq!(r.view().world_epoch, epoch);
    assert_ne!(r.info.map, commit.info.map);
    assert!(r.prepared(ack).is_err());
    let target = h.landing().context("successor")?.arena.clone();
    wait_until("handoff", || {
        forward(false)?;
        h.step(t)?;
        forward(false)?;
        r.poll_commit(&target.map, commit).map_err(Into::into)
    })?;
    assert_eq!(r.view().world_epoch, prepare.destination.world_epoch);
    assert_eq!(r.info.map, prepare.info.map);
    assert_eq!(h.population(), 2);
    assert_eq!(h.traffic().transfers, 1);
    assert_eq!(second.info.map.as_str(), original.name.as_str());
    assert_eq!(h.traffic().invalid, 0);
    Ok(())
}

fn external_identities(source: carve_db::hub::Source) -> Result<()> {
    use carve_db::{
        Principal, Sqlite, Store,
        admin::Role,
        authority::{Operation, Provision, SanctionKey, manage, manage_with_key},
        hub::Source,
    };
    use carve_net::auth::{self, Issuer, IssuerKey};
    let aa = Issuer::generate()?;
    let bb = Issuer::generate()?;
    let steam = 0x4000_ace0_0000_1272_u64;
    let subject = Principal::new("one", "steam", &steam.to_string())?;
    let a = manage(
        source.clone(),
        Operation::Account(subject.clone(), Provision::Ban),
    )?
    .context("no id")?;
    manage(
        source.clone(),
        Operation::Account(subject.clone(), Provision::Mute),
    )?;
    manage(
        source.clone(),
        Operation::Account(subject.clone(), Provision::Role(Role::ZoneMapper)),
    )?;
    let key = SanctionKey::from_bytes([93; 32]);
    let db: Box<dyn Store> = match &source {
        Source::Sqlite(path) => Box::new(Sqlite::open(path)?.with_sanction_key(Some(key.clone()))),
        #[cfg(feature = "postgres")]
        Source::Postgres(dsn) => carve_db::StorageService::postgres_with_key(
            dsn,
            carve_db::FileBlobStore::new(
                std::path::PathBuf::from(std::env::var("PGHOST")?).join("prejoin-blobs"),
            )?,
            &[],
            Some(key.clone()),
        )?
        .world("test", 42)?,
    };
    let mut server = carve_server::Server::new(common::arena()?, carve_sim::Physics::BHOP, db)?;
    server.auth.allow_guest = false;
    for (iss, key) in [("one", &aa), ("two", &bb)] {
        server.auth.keys.push(IssuerKey {
            iss: iss.into(),
            issuer: key.public_key(),
            kid: "a".into(),
            revoked: vec![],
        });
    }
    server.auth.validate()?;
    let mut d = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
    let exp = auth::now() + 60;
    let first = aa.mint_claims(42, "steam", "one", "a", "carve", exp, ("one", Some(steam)))?;
    let second = bb.mint_claims(42, "steam", "two", "a", "carve", exp, ("two", Some(steam)))?;
    assert!(
        matches!(connect_as(&mut d,"one",false,Some(&first)),Err(e) if e.to_string().contains("banned"))
    );
    assert_eq!(
        (
            d.landing().context("missing world")?.online(),
            d.traffic().joined
        ),
        (0, 0)
    );
    // The operator erases another banned principal while this server
    // stays online. No old account identity or cached ACL can match it.
    let erased = Principal::new("one", "steam", &(steam + 1).to_string())?;
    for action in [Provision::Ban, Provision::Erase] {
        manage_with_key(
            source.clone(),
            Operation::Account(erased.clone(), action),
            Some(&key),
        )?;
    }
    let blocked = aa.mint_claims(
        43,
        "steam",
        "erased",
        "a",
        "carve",
        exp,
        ("one", Some(steam + 1)),
    )?;
    let denied = connect_as(&mut d, "erased", false, Some(&blocked))
        .err()
        .context("erased principal admitted")?;
    assert!(denied.to_string().contains("banned"), "{denied:#}");
    assert_eq!(
        (
            d.landing().context("missing world")?.online(),
            d.traffic().joined
        ),
        (0, 0)
    );
    println!("signed erased principal rejected as banned before slot allocation");
    let _peer = connect_as(&mut d, "two", false, Some(&second))?;
    let b = d
        .landing()
        .context("missing world")?
        .session(0)
        .context("missing seat")?
        .runner
        .id;
    assert_ne!(a, b);
    assert!(a.0 != 42 && b.0 != 42);
    manage(
        source.clone(),
        Operation::Account(subject, Provision::Unban),
    )?;
    let _peer1 = connect_as(&mut d, "one", false, Some(&first))?;
    assert_eq!(
        d.landing()
            .context("missing world")?
            .session(1)
            .context("missing seat")?
            .runner
            .id,
        a
    );
    let acl = d
        .landing_mut()
        .context("missing world")?
        .host
        .storage()
        .access()
        .context("ACL")?;
    assert!(acl.muted(a, 0) && acl.grants(a, 0).edit && !acl.banned(a, None, 0));
    assert!(!acl.muted(b, 0) && !acl.grants(b, 0).edit && !acl.banned(b, None, 0));
    manage(source, Operation::EraseLocal(b))?;
    wait_until("erased session eviction", || {
        d.step(Instant::now())?;
        let world = d.landing().context("missing world")?;
        Ok(world.session(0).is_none() && world.session(1).is_some())
    })?;
    let world = d.landing_mut().context("missing world")?;
    world.set_owners(&[a.0])?;
    world.command(1, &format!("!ban @{} 1h moderation", b.0))?;
    d.release(Instant::now())?;
    let owner = d.landing().and_then(|w| w.session(1)).context("owner")?;
    assert!(
        owner
            .runner
            .notices()
            .any(|n| n.text.as_str() == "account erased")
    );
    println!("Active erased session evicted and routed !ban refused");
    println!(
        "Steam subject denied on connection #1 before any slot, issuer isolation, unban + role + mute confirmed"
    );
    Ok(())
}
#[test]
fn sqlite_first_connection() -> Result<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    std::fs::create_dir_all(&dir)?;
    external_identities(carve_db::hub::Source::Sqlite(dir.join(format!(
        "prejoin-{}-{}.db",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed()?.as_nanos()
    ))))
}
#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh"]
fn postgres_first_connection() -> Result<()> {
    let host = std::path::PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch")
        .canonicalize()?;
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    anyhow::ensure!(
        host.parent() == Some(&root)
            && host.join("data/postmaster.pid").is_file()
            && dsn
                == format!(
                    "host={} dbname=postgres user={}",
                    host.display(),
                    std::env::var("PGUSER")?
                ),
        "private test cluster required"
    );
    external_identities(carve_db::hub::Source::Postgres(dsn))
}

#[test]
fn ranked_bhop_prehops_clamp_in_prediction_and_on_the_server() -> Result<()> {
    use carve_db::Sqlite;
    use carve_net::auth::{Issuer, now};
    use carve_server::Server;
    use carve_sim::{
        Bounds, Physics, Vec3, buttons,
        game::{Marker, MarkerKind, Pose},
    };
    for (run_speed, single) in [(250., false), (260., false), (250., true), (260., true)] {
        let cap = if single {
            carve_sim::Style::Normal.ground_start_cap(run_speed)
        } else {
            run_speed
        };
        let physics = Physics {
            run_speed,
            ..Physics::BHOP
        };
        let mut arena = common::arena()?;
        let map = &mut std::sync::Arc::get_mut(&mut arena)
            .context("unique arena")?
            .map;
        for (entity, name, x, w) in [(2, "startzone", 0., 640.), (3, "endzone", 1600., 16.)] {
            map.markers.push(Marker {
                entity,
                name: name.into(),
                kind: MarkerKind::Trigger,
                pose: Pose::default(),
                bounds: Bounds::point(Vec3::new(x, 0., 64.)).expand(Vec3::new(w, 1000., 80.)),
                speed_limit: 0.,
                track: 0,
                number: 0,
            });
        }
        let mut db = Sqlite::memory()?;
        if !single {
            // The authored Ceiling opt-in retains the original pre/post
            // cap across multiple hops, including the exit tick.
            use carve_db::AdminPort;
            let id = db.map("test", 42)?;
            let mut zones =
                carve_plugins::courses::Courses::discover(map, physics, "test", 42, 0, vec![])?
                    .zones();
            zones[0].meta.phys_clamp = run_speed;
            db.replace_zones(id, &zones)?;
        }
        let mut server = Server::new(arena.clone(), physics, Box::new(db))?;
        let issuer = Issuer::generate()?;
        server.auth.issuer = issuer.public_key();
        server.auth.allow_guest = false;
        let ticket = issuer.mint(13, "issuer", "Hopper", "dev", "carve", now() + 60)?;
        let mut d = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
        let mut client = connect_as(&mut d, "Hopper", false, Some(&ticket))?;
        let mut jumps = 0;
        let mut capped = 0;
        let mut exited = false;
        let mut peak = 0_f32;
        let mut landed = false;
        for i in 0..520 {
            let v = client.view().player.velocity;
            let turn = i > 35 && (!single || !landed || exited);
            let cmd = UserCmd {
                yaw: if turn {
                    v.y.atan2(v.x).to_degrees()
                } else {
                    0.
                },
                buttons: if turn {
                    buttons::JUMP
                } else {
                    buttons::FORWARD | if single && landed { buttons::JUMP } else { 0 }
                },
                forward: if turn { 0. } else { 400. },
                side: if !turn {
                    0.
                } else if i % 2 == 0 {
                    400.
                } else {
                    -400.
                },
                ..Default::default()
            };
            let prev = d.traffic().received;
            client.step(&arena.map, cmd, None)?;
            let predicted = client.view().player;
            if predicted.position.x <= 656. && (!single || predicted.grounded()) {
                assert!(
                    predicted.speed() <= cap,
                    "prediction t{i} {}",
                    predicted.speed()
                );
            }
            recv_server(&mut d, prev + 1)?;
            let sent = d.traffic().snapshots;
            let received = client.stats().snapshots;
            let stats = d.release(Instant::now())?;
            assert_eq!((stats.errors, stats.gaps), (0, 0));
            if d.traffic().snapshots > sent {
                recv_snapshot(&mut client, &arena.map, received + 1)?;
            } else {
                client.poll(&arena.map)?;
            }
            let slot = d
                .landing()
                .context("missing world")?
                .session(0)
                .context("ranked runner")?;
            let runner = &slot.runner;
            assert!(!runner.id.unranked() && !runner.context().invalid_prespeed);
            if !exited {
                if single && !runner.player.grounded() {
                    peak = peak.max(runner.player.speed());
                } else {
                    assert!(runner.player.speed() <= cap);
                    if single && jumps == 1 {
                        landed = true;
                        assert_eq!(runner.hud_facts().jumps, 0);
                    }
                }
                jumps += u32::from(slot.last.movement.jumped);
                capped += u32::from(turn && runner.player.speed() > cap - 0.01);
                exited = runner.phase() == Phase::Running;
            } else if runner.player.speed() > run_speed + 10.
                && client.view().hud.phase == Phase::Running
            {
                break;
            }
        }
        let runner = &d
            .landing()
            .context("missing world")?
            .session(0)
            .context("runner")?
            .runner;
        println!(
            "bhop 100 Hz single={single} peak={peak} cap={cap} jumps={jumps} capped_ticks={capped} phase={:?} speed_after={} corrections={} snapshots={}",
            runner.phase(),
            runner.player.speed(),
            client.stats().corrections,
            client.stats().snapshots
        );
        if single {
            assert!(exited && landed && jumps == 1 && peak > 350.);
        } else {
            assert!(exited && jumps >= 2 && capped > 100);
        }
        assert!(runner.player.speed() > run_speed + 10.);
        assert_eq!(runner.phase(), Phase::Running);
        assert_eq!(client.view().hud.phase, Phase::Running);
        assert_eq!(
            client.context().context("missing live subject")?.attempt,
            Some(runner.attempt())
        );
        assert_eq!(client.stats().corrections, 0);
    }
    Ok(())
}

#[test]
fn structured_sheet_asks_roundtrip_and_reject_cross_attempt_actions() -> Result<()> {
    use carve_net::menu::{Choice, Kind, Selector};
    let mut d = ServerRuntime::single(common::server()?, "127.0.0.1:0".parse()?)?;
    let arena = d.landing().context("missing world")?.arena.clone();
    let mut r = connect(&mut d, "Client", false)?;
    let mut pump = |r: &mut Remote, cmd: Option<&str>| -> Result<()> {
        for tick in 0..18 {
            r.step(
                &arena.map,
                UserCmd::default(),
                if tick == 0 {
                    cmd.and_then(|s| Text::from(s).ok())
                } else {
                    None
                },
            )?;
            d.poll()?;
            d.release(Instant::now())?;
            r.poll(&arena.map)?;
        }
        Ok(())
    };
    for (cmd, kind) in [
        ("!wr", Kind::Records),
        ("!top", Kind::Records),
        ("!maptop", Kind::Records),
        ("!style", Kind::Styles),
        ("!styles", Kind::Styles),
        ("!maps", Kind::Maps),
        ("!maplist", Kind::Maps),
        ("!saves", Kind::Saves),
    ] {
        if kind == Kind::Saves {
            pump(&mut r, Some("!save"))?;
        }
        pump(&mut r, Some(cmd))?;
        let sheet = r.sheet().context("missing sheet")?;
        assert_eq!(sheet.kind, kind);
        if kind == Kind::Saves {
            assert_eq!(sheet.rows.len(), 1);
        }
        let stale = sheet.ask(Choice::Close);
        if kind == Kind::Records {
            let other = Selector {
                style: carve_sim::Style::Scroll,
                ..sheet.board
            };
            r.ask(sheet.ask(Choice::Board(other)))?;
            pump(&mut r, None)?;
            assert_eq!(r.sheet().context("selector")?.board, other);
            assert_ne!(r.view().player.style, other.style);
            assert!(r.ask(stale).is_err());
        }
        r.ask(r.sheet().context("unexpected close")?.ask(Choice::Close))?;
        pump(&mut r, None)?;
        assert!(r.sheet().is_none());
        assert!(r.ask(stale).is_err());
    }
    pump(&mut r, Some("!styles"))?;
    let styles = r.sheet().context("styles")?;
    let pick = styles.ask(Choice::Pick(1));
    let alternate = styles.ask(Choice::Alternate);
    d.landing_mut().context("missing world")?.command(0, "!r")?;
    assert!(
        d.landing_mut()
            .context("missing world")?
            .ask(0, pick)
            .is_err()
    );
    assert!(
        d.landing_mut()
            .context("missing world")?
            .ask(0, alternate)
            .is_err()
    );
    Ok(())
}

#[test]
fn plugin_notices_interleave_with_chat_identically_on_local_and_udp() -> Result<()> {
    use carve_server::Local;
    let mut local = Local::new(common::server()?, "Ace")?;
    let mut d = ServerRuntime::single(common::server()?, "127.0.0.1:0".parse()?)?;
    let mut client = connect(&mut d, "Ace", false)?;
    let arena = d.landing().context("head")?.arena.clone();
    for line in ["!saveloc", "say interleaved", "!tele"] {
        local.step(UserCmd::default(), Some(Text::from(line).unwrap()))?;
        d.landing_mut().context("head")?.command(0, line)?;
    }
    for _ in 0..15 {
        client.step(&arena.map, UserCmd::default(), None)?;
        d.poll()?;
        d.release(Instant::now())?;
        client.poll(&arena.map)?;
    }
    let slot = local.server.session(local.id()).context("runner")?;
    let mut id = None;
    let mut values = vec![];
    while let Some(event) = slot.event_after(id) {
        id = Some(event.line.id);
        values.push((event.line.text, event.tone, event.span.channel));
    }
    let mut id = None;
    let mut wire = vec![];
    while let Some(event) = client.events().after(id) {
        id = Some(event.line.id);
        wire.push((event.line.text, event.tone, event.span.channel));
    }
    assert_eq!(values, wire);
    assert_eq!(wire.len(), 3);
    assert_eq!(wire[1].0.as_str(), "Ace  ›  interleaved");
    assert_eq!(wire[1].2, carve_net::chat::WORLD);
    assert_eq!(wire[0].2, carve_net::chat::SYSTEM);
    assert_eq!(wire[2].2, carve_net::chat::SYSTEM);
    assert_eq!(d.traffic().event_drops + d.traffic().event_overflow, 0);
    Ok(())
}

fn check_local_watch(local: &mut carve_server::Local) -> Result<()> {
    use carve_net::watch::{Selector, WatchAsk};
    local.step(UserCmd::default(), Some(Text::from("!spec wr").unwrap()))?;
    wait_until("local replay", || {
        local.poll_menu()?;
        Ok(local.watch_meta().is_some())
    })?;
    let meta = local.watch_meta().context("missing metadata")?;
    let s = local.server.session(local.id()).context("viewer")?;
    let bot = s.runner.watched_replay().context("not watching")?;
    assert_eq!(meta.total_ns, bot.record.run.elapsed_ns);
    assert_eq!(meta.selector, Selector::Wr);
    assert!(meta.stage_ticks.is_empty(), "checkpoint on a linear map");
    assert!(local.watch_samples().is_none());
    local.watch_ask(WatchAsk { ssj_enabled: true });
    let command = |line: &str| Some(Text::from(line).unwrap());
    let mut p = local
        .step(UserCmd::default(), command("!seek speed 2"))?
        .view
        .playback
        .context("replay")?;
    assert!(p.cin);
    let launch = local
        .watch_samples()
        .and_then(|w| w.launch)
        .context("pre-start J1")?;
    assert_eq!(launch.air, 5);
    assert_eq!(launch.speed.round(), 128.);
    let mut count = 1;
    for _ in 0..26 {
        let next = local
            .step(UserCmd::default(), None)?
            .view
            .playback
            .context("replay")?;
        assert_eq!(next.tick, p.tick + 2);
        let batch = local.watch_samples().context("missing telemetry")?;
        assert!(batch.matches(local.watch_meta().context("meta")?));
        assert_eq!(batch.base_tick + batch.samples.len() as u32, next.tick + 1);
        let bot = local
            .server
            .session(local.id())
            .context("viewer")?
            .runner
            .watched_replay()
            .context("lost target")?;
        for tick in p.tick + 1..=next.tick {
            let sample = batch.samples[(tick - batch.base_tick) as usize];
            assert_eq!(
                sample,
                carve_server::watch_sample(
                    bot.air_tick(tick).context("missing .cin motion")?,
                    carve_plugins::Phase::Running
                )
            );
            count += u32::from(sample.jumped);
        }
        p = next;
    }
    assert_eq!(count, 1);
    let before = local.watch_meta().context("meta")?.generation;
    local.step(UserCmd::default(), command("!seek pause"))?;
    assert!(local.watch_samples().is_none());
    assert_eq!(local.watch_meta().context("meta")?.generation, before);
    local.step(UserCmd::default(), command("!seek tick 30"))?;
    assert_ne!(local.watch_meta().context("meta")?.generation, before);
    assert!(local.watch_samples().is_none());
    local.step(UserCmd::default(), command("!seek pause"))?;
    local.step(UserCmd::default(), None)?;
    assert_eq!(local.watch_samples().context("resumed")?.base_tick, 31);
    local.watch_ask(WatchAsk::default());
    assert!(local.watch_meta().is_some() && local.watch_samples().is_none());
    Ok(())
}
