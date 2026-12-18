mod common;
use anyhow::{Context, Result, bail};
use carve_net::{Remote, Text};
use carve_server::Dedicated;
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
fn recv_server(service: &mut Dedicated, target: u64) -> Result<()> {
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

fn connect(service: &mut Dedicated, name: &str, wrong: bool) -> Result<Remote> {
    connect_as(service, name, wrong, None)
}
fn connect_as(
    service: &mut Dedicated,
    name: &str,
    wrong: bool,
    ticket: Option<&carve_net::auth::Ticket>,
) -> Result<Remote> {
    let addr = service.local_addr()?;
    let arena = service.server.arena.clone();
    let mut id = arena.identity;
    if wrong {
        id.supplement = 123;
    }
    std::thread::scope(|s| {
        let join = s.spawn(move || Remote::connect_as(addr, name, id, &arena.map, ticket, || true));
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
        let stats = d.tick(Instant::now());
        assert_eq!(stats.players, if i < 3 { 0 } else { 2 });
        if d.traffic().snapshots >= prev_snaps + 2 {
            recv_snapshot(&mut a, &arena.map, prev_a + 1)?;
            recv_snapshot(&mut b, &arena.map, prev_b + 1)?;
        } else {
            a.poll(&arena.map)?;
            b.poll(&arena.map)?;
        }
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
    assert_eq!(
        a.context().copied(),
        Some(d.server.session(0).context("runner")?.context())
    );
    assert_eq!(
        d.traffic().context_updates,
        2,
        "one card per join, no 1 Hz poll"
    );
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
    assert_eq!(d.server.online(), 1);
    d.tick(Instant::now() + Duration::from_secs(11));
    assert_eq!(d.server.online(), 0);
    Ok(())
}

#[test]
fn disconnect_releases_the_slot_once_and_keeps_the_last_frame() -> Result<()> {
    let mut d = Dedicated::bind(common::server()?, "127.0.0.1:0".parse()?)?;
    let mut a = connect(&mut d, "alpha", false)?;
    let arena = d.server.arena.clone();
    d.poll()?;
    let before = d.traffic().received;
    let last = a.view();
    a.disconnect();
    recv_server(&mut d, before + 1)?;
    assert_eq!(d.server.online(), 0);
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
        assert_eq!(reply.info, d.info().advertised());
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
    assert_eq!(reply.info, d.info().advertised());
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
    wait_until("changelevel notice", || {
        a.poll(&original.map)?;
        b.poll(&original.map)?;
        Ok(a.change.is_some() && b.change.is_some())
    })?;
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
    wait_until("changelevel recovery", || {
        d.poll()?;
        b.poll(&original.map)?;
        Ok(b.change.is_some())
    })?;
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

#[test]
fn same_tick_broadcasts_arrive_in_order_across_a_lost_snapshot_window() -> Result<()> {
    use carve_net::{Hello, Inputs, MAX_PACKET, Receiver, decode, encode};
    use std::net::UdpSocket;
    let mut server = Dedicated::bind(common::server()?, "127.0.0.1:0".parse()?)?;
    let arena = server.server.arena.clone();
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.connect(server.local_addr()?)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    let hello = Hello {
        nonce: 31,
        name: "Reader".try_into()?,
        identity: arena.identity,
    };
    let mut data = [0; MAX_PACKET];
    let prev = server.traffic().received;
    socket.send(&encode::hello(0, hello).context("hello")?)?;
    recv_server(&mut server, prev + 1)?;
    let n = socket.recv(&mut data)?;
    let init = carve_net::auth::Initiator::new(hello)?;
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
    let (_, mut security, join) = init.accept(&data[..n], None)?;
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
                server.server.broadcast(format_args!("finish {n}"));
            }
        }
        server.tick(Instant::now());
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
            } else if let Some(state) = receiver.accept(&arena.map, &p) {
                assert!(state.view.notice.is_none());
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
        let mut d = Dedicated::bind(server, "127.0.0.1:0".parse()?)?;
        let mut a = connect(&mut d, "runner", false)?;
        assert_eq!(a.info.zones, enabled);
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
                .server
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
            let mut d = Dedicated::bind(server, "127.0.0.1:0".parse()?)?;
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
            let slot = d.server.session(0).context("slot")?;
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
                let stats = d.tick(Instant::now());
                assert_eq!(stats.errors, 0);
                gaps += stats.gaps;
                if d.traffic().snapshots > prev_snaps {
                    recv_snapshot(&mut a, &arena.map, prev_a + 1)?;
                } else {
                    a.poll(&arena.map)?;
                }
            }
            assert!(gaps > 0);
            board = d.server.session(0).context("UDP runner")?.runner.board();
            d.server.flush_records()?;
        } else {
            let mut l = Local::new(server, "tester")?;
            for i in 1..=620 {
                l.step(cmd(i), None)?;
            }
            board = l.server.session(l.id()).context("runner")?.runner.board();
            l.server.flush_records()?;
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
    let mut d = Dedicated::bind(common::server()?, "127.0.0.1:0".parse()?)?;
    let socket = std::net::UdpSocket::bind("127.0.0.1:0")?;
    socket.connect(d.local_addr()?)?;
    for n in 1..=512 {
        let mut hello = encode::hello(
            0,
            Hello {
                nonce: n,
                identity: d.server.arena.identity,
                name: "bad".try_into()?,
            },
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
    assert_eq!(d.server.online(), 0);
    let guest = connect(&mut d, "guest", false)?;
    assert!(d.server.session(0).unwrap().runner.id.unranked());
    drop(guest);
    Ok(())
}

#[test]
fn signed_menu_channel_pages_both_boards_and_rejects_stale_input() -> Result<()> {
    use carve_net::menu::{Kind, Selection};
    use carve_sim::{Style, TickRate};
    let mut d = Dedicated::bind(common::server()?, "127.0.0.1:0".parse()?)?;
    let mut r = connect(&mut d, "menu", false)?;
    let arena = d.server.arena.clone();
    let board = d.server.session(0).context("no slot")?.runner.board();
    let db = d.server.host.storage();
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
    let pump = |r: &mut Remote, d: &mut Dedicated, line: Option<&str>| -> Result<()> {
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
            d.tick(Instant::now());
            r.poll(&arena.map)?;
        }
        Ok(())
    };
    for (command, kind) in [("!wr", Kind::Records), ("sm_style", Kind::Styles)] {
        pump(&mut r, &mut d, Some(command))?;
        let m = r.menu().context("missing menu")?;
        assert_eq!((m.kind, m.page, m.pages, m.rows.len()), (kind, 1, 2, 5));
        assert_eq!(d.server.session(0).and_then(|s| s.menu()), Some(m));
        let next = Selection {
            generation: m.generation,
            digit: 8,
        };
        r.select(next)?;
        pump(&mut r, &mut d, None)?;
        let m = r.menu().cloned().context("missing page 2")?;
        assert_eq!(m.page, 2);
        let pick = Selection {
            generation: m.generation,
            digit: 1,
        };
        assert_ne!(pick.generation, next.generation);
        assert!(d.server.select(0, next).is_err());
        assert!(r.select(next).is_err());
        if kind == Kind::Records {
            assert_eq!(m.rows[0].label.as_str(), "runner-5");
        }
        r.select(pick)?;
        pump(&mut r, &mut d, None)?;
        assert!(r.menu().is_none());
        assert!(d.server.select(0, pick).is_err());
    }
    assert_eq!(r.view().player.style, Style::ALL[5]);
    assert!(r.widgets().0[0].is_some());
    pump(&mut r, &mut d, Some("!strafetrainer on"))?;
    assert!(r.widgets().0.iter().all(Option::is_some));
    pump(&mut r, &mut d, Some("!ssj off"))?;
    assert!(r.widgets().0[0].is_none());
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
    let mut d = Dedicated::bind(s, "127.0.0.1:0".parse()?)?;
    let owner = d.server.join_as(AccountId(1), "issuer", "owner", false)?;
    for scope in ["cidr=127.0.0.0/24", "ip"] {
        let mut peer = connect_as(&mut d, "visitor", false, Some(&ticket))?;
        assert_eq!(d.server.online(), 2);
        assert!(
            d.server
                .command(owner, "!ban visitor 1h cidr=10.10.0.0/16 unrelated")
                .is_err()
        );
        d.server
            .command(owner, &format!("!ban visitor 1h {scope} conduct"))?;
        d.tick(Instant::now());
        wait_until("ban disconnect", || {
            Ok(peer.poll(&d.server.arena.map).is_err())
        })?;
        let before = d.traffic().joined;
        assert!(
            matches!(connect(&mut d,"another",false),Err(e) if e.to_string().contains("banned"))
        );
        assert!(connect_as(&mut d, "visitor", false, Some(&ticket)).is_err());
        assert_eq!(d.traffic().joined, before);
        assert_eq!(d.server.online(), 1);
        d.server.command(owner, "!unban 2 reviewed")?;
        d.tick(Instant::now());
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
    for (cfg, expected_ns, fixture) in [
        (
            Physics {
                revision: carve_sim::SimRevision::V1,
                ..Physics::BHOP
            },
            1_731_471_996,
            include_str!("golden/css_bhop_v1.cin.hex"),
        ),
        (
            Physics {
                revision: carve_sim::SimRevision::V1,
                max_velocity: 10000.,
                ..Physics::SURF
            },
            1_602_785_997,
            include_str!("golden/css_surf_v1.cin.hex"),
        ),
        (
            Physics {
                revision: carve_sim::SimRevision::V1,
                ..Physics::SDK
            },
            1_578_313_560,
            include_str!("golden/sdk_v1.cin.hex"),
        ),
        (
            Physics::BHOP,
            1_731_471_996,
            include_str!("golden/css_bhop_v2.cin.hex"),
        ),
        (
            Physics::SURF,
            1_602_785_997,
            include_str!("golden/css_surf_v2.cin.hex"),
        ),
        (
            Physics::SDK,
            1_578_313_560,
            include_str!("golden/sdk_v2.cin.hex"),
        ),
    ] {
        let hex = fixture.trim();
        assert!(hex.is_ascii() && hex.len().is_multiple_of(2));
        let frozen = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()?;
        let verified = carve_plugins::cin::verify(&arena.map, &frozen)?;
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
            let digest = rules.digest();
            let board = carve_sim::RulesManifest {
                physics: cfg,
                style: run.board.style,
                course: digest,
            }
            .digest();
            assert_ne!(expected_run.board.rules, board);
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
    let mut d = Dedicated::bind(common::server()?, "127.0.0.1:0".parse()?)?;
    let arena = d.server.arena.clone();
    let mut target = connect(&mut d, "Pilot", false)?;
    let mut watchers = [
        connect(&mut d, "Blue", false)?,
        connect(&mut d, "Mint", false)?,
    ];
    let id = d.server.session(0).context("pilot")?.session;
    assert!(id.0 > 32);
    assert!(d.server.command(1, "!spec 0").is_err());
    let watch = Text::from(&format!("!spec {id}")).unwrap();
    d.server.command(0, "!strafetrainer on")?;
    d.server.command(0, "!scout")?;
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
        assert_eq!(d.tick(Instant::now()).errors, 0);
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
                let live = d.server.session(0).context("pilot")?;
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
    let live_ssj = target.view().widgets;
    let [jump, speed, delta] = live_ssj.get(carve_net::HudSlot::SSJ);
    assert!(jump >= 2 && speed > 0 && delta != 0, "{live_ssj:?}");
    assert!(live_ssj.1.sync > 0 && live_ssj.1.gain != 0);
    for peer in &watchers {
        assert_eq!(peer.view().widgets, live_ssj);
    }
    println!(
        "two viewers {jump} jumps {speed} speed {delta} delta {:?}",
        live_ssj.1
    );
    let traffic = d.traffic();
    assert!(traffic.feed_encodes > 80);
    assert_eq!(traffic.feed_recipients, traffic.feed_encodes * 2);
    assert_eq!(traffic.send_errors, 0);
    assert!(
        d.server
            .watch(0, d.server.session(1).context("viewer")?.session)
            .is_err()
    );
    let prev_srv = d.traffic().received;
    target.disconnect();
    recv_server(&mut d, prev_srv + 1)?;
    let _next = connect(&mut d, "Other", false)?;
    assert_ne!(id, d.server.session(0).context("replacement")?.session);
    assert!(d.server.focus(1).is_none());
    d.tick(Instant::now());
    assert!(!d.server.session(1).context("viewer")?.runner.watching());
    assert!(d.server.watch(1, id).is_err());
    Ok(())
}

#[test]
fn maps_and_ssj_menus_are_server_authorized() -> Result<()> {
    use carve_net::menu::{Kind, Selection};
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
        let generation = s.session(id).unwrap().menu().unwrap().generation;
        s.select(id, Selection { generation, digit })
    };
    server.command(id, "!maps")?;
    choose(&mut server, 8)?;
    let menu = server.session(id).unwrap().menu().unwrap();
    assert_eq!((menu.kind, menu.page, menu.pages), (Kind::Maps, 2, 2));
    assert_eq!(
        carve_net::menu::Menu::decode(&menu.encode().unwrap()).as_ref(),
        Some(menu)
    );
    choose(&mut server, 1)?;
    server.command(id, "sm_ssj")?;
    let menu = server.session(id).unwrap().menu().unwrap();
    assert_eq!(menu.kind, Kind::Ssj);
    assert!(choose(&mut server, 5).is_err());
    choose(&mut server, 3)?;
    assert!(server.session(id).unwrap().runner.widgets().0[0].is_none());
    Ok(())
}

#[test]
fn signed_prepare_ready_commit_is_generation_bound() -> Result<()> {
    use carve_net::{
        WorldTransition,
        world::{Destination, Phase, Prepared},
    };
    let mut d = Dedicated::bind(common::server()?, "127.0.0.1:0".parse()?)?;
    let map = d.server.arena.clone();
    let mut r = connect(&mut d, "Map preload", false)?;
    let mut transition = WorldTransition {
        destination: Destination {
            serial: 65,
            world_epoch: 9,
        },
        phase: Phase::Prepare,
        info: r.info,
    };
    transition.info.map = Text::from("surf_stage").unwrap();
    let mut commit = transition;
    commit.phase = Phase::Commit;
    let pump = |d: &mut Dedicated, r: &mut Remote| -> Result<()> {
        for tick in 0..15 {
            r.step(&map.map, UserCmd::default(), None)?;
            d.poll()?;
            d.tick(Instant::now());
            if tick > 3 {
                r.poll(&map.map)?;
            }
        }
        Ok(())
    };
    assert!(d.transition(0, Some(commit)).is_err());
    d.transition(0, Some(transition))?;
    pump(&mut d, &mut r)?;
    assert_eq!(r.transition(), Some(transition));
    assert!(
        r.prepared(Prepared {
            destination: Destination {
                serial: 64,
                world_epoch: 9
            },
            ready: true
        })
        .is_err()
    );
    let ack = Prepared {
        destination: transition.destination,
        ready: true,
    };
    r.prepared(ack)?;
    pump(&mut d, &mut r)?;
    assert_eq!(d.prepared(0), Some(ack));
    d.transition(0, Some(commit))?;
    pump(&mut d, &mut r)?;
    assert_eq!(r.transition(), Some(commit));
    assert_ne!(r.info.map, transition.info.map);
    assert_eq!(r.view().world_epoch, 1);
    Ok(())
}

fn external_identities(source: carve_db::hub::Source) -> Result<()> {
    use carve_db::{
        Principal, Sqlite, Store,
        admin::Role,
        authority::{Operation, Provision, manage},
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
    let db: Box<dyn Store> = match &source {
        Source::Sqlite(path) => Box::new(Sqlite::open(path)?),
        #[cfg(feature = "postgres")]
        Source::Postgres(dsn) => carve_db::serve_postgres(
            dsn,
            carve_db::FileBlobStore::new(
                std::path::PathBuf::from(std::env::var("PGHOST")?).join("prejoin-blobs"),
            ),
            "test",
            42,
            &[],
        )?,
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
    let mut d = Dedicated::bind(server, "127.0.0.1:0".parse()?)?;
    let exp = auth::now() + 60;
    let first = aa.mint_claims(42, "steam", "one", "a", "carve", exp, ("one", Some(steam)))?;
    let second = bb.mint_claims(42, "steam", "two", "a", "carve", exp, ("two", Some(steam)))?;
    assert!(
        matches!(connect_as(&mut d,"one",false,Some(&first)),Err(e) if e.to_string().contains("banned"))
    );
    assert_eq!((d.server.online(), d.traffic().joined), (0, 0));
    let _peer = connect_as(&mut d, "two", false, Some(&second))?;
    let b = d.server.session(0).context("missing seat")?.runner.id;
    assert_ne!(a, b);
    assert!(a.0 != 42 && b.0 != 42);
    manage(source, Operation::Account(subject, Provision::Unban))?;
    let _peer1 = connect_as(&mut d, "one", false, Some(&first))?;
    assert_eq!(d.server.session(1).context("missing seat")?.runner.id, a);
    let acl = d.server.host.storage().access().context("ACL")?;
    assert!(acl.muted(a, 0) && acl.grants(a, 0).edit && !acl.banned(a, None, 0));
    assert!(!acl.muted(b, 0) && !acl.grants(b, 0).edit && !acl.banned(b, None, 0));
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
        let mut d = Dedicated::bind(server, "127.0.0.1:0".parse()?)?;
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
                    predicted.speed() <= run_speed,
                    "prediction t{i} {}",
                    predicted.speed()
                );
            }
            recv_server(&mut d, prev + 1)?;
            let sent = d.traffic().snapshots;
            let received = client.stats().snapshots;
            let stats = d.tick(Instant::now());
            assert_eq!((stats.errors, stats.gaps), (0, 0));
            if d.traffic().snapshots > sent {
                recv_snapshot(&mut client, &arena.map, received + 1)?;
            } else {
                client.poll(&arena.map)?;
            }
            let slot = d.server.session(0).context("ranked runner")?;
            let runner = &slot.runner;
            assert!(!runner.id.unranked() && !runner.context().invalid_prespeed);
            if !exited {
                if single && !runner.player.grounded() {
                    peak = peak.max(runner.player.speed());
                } else {
                    assert!(runner.player.speed() <= run_speed);
                    if single && jumps == 1 {
                        landed = true;
                        assert_eq!(runner.hud_facts().jumps, 0);
                    }
                }
                jumps += u32::from(slot.last.movement.jumped);
                capped += u32::from(turn && runner.player.speed() > run_speed - 0.01);
                exited = runner.phase() == Phase::Running;
            } else if runner.player.speed() > run_speed + 10.
                && client.view().hud.phase == Phase::Running
            {
                break;
            }
        }
        let runner = &d.server.session(0).context("runner")?.runner;
        println!(
            "bhop 100 Hz single={single} peak={peak} cap={run_speed} jumps={jumps} capped_ticks={capped} phase={:?} speed_after={} corrections={} snapshots={}",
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
        assert_eq!(client.stats().corrections, 0);
    }
    Ok(())
}

#[test]
fn structured_sheet_asks_roundtrip_and_reject_cross_attempt_actions() -> Result<()> {
    use carve_net::menu::{Choice, Kind, Selector};
    let mut d = Dedicated::bind(common::server()?, "127.0.0.1:0".parse()?)?;
    let arena = d.server.arena.clone();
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
            d.tick(Instant::now());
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
        ("!ssj", Kind::Ssj),
        ("!saves", Kind::Saves),
        ("!mapsleft", Kind::Unfinished),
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
    d.server.command(0, "!r")?;
    assert!(d.server.ask(0, pick).is_err());
    assert!(d.server.ask(0, alternate).is_err());
    Ok(())
}
