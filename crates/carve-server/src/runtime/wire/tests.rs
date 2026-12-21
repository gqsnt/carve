//! Exercise the real demultiplexer at fixed instants. Every retry gets
//! a fresh AEAD sequence number so replay rejection cannot mask a resend.
use super::*;
use carve_net::{
    Hello, Packet,
    auth::{Credentials, HubTrust, Initiator},
};

fn runtime() -> Result<ServerRuntime> {
    ServerRuntime::single(common::server()?, "127.0.0.1:0".parse()?)
}

#[test]
fn resident_world_does_not_report_a_dead_external_worker() -> Result<()> {
    let hub = runtime()?;
    assert!(hub.rotation.storage.is_none());
    assert!(hub.metrics().lines().any(|l| l == "carve_storage_alive 1"));
    Ok(())
}

#[test]
fn cold_wave_reserves_room_for_manifest_revalidation() {
    // Pure token accounting over 16 s (2,000 steady-state GLOBAL exchanges).
    // An uncapped automatic FastDL offer wave must consume at most 50% of
    // Hub-wide GLOBAL steady-state capacity, leaving >= 50% headroom for
    // concurrent ordinary joins.
    let start = Instant::now();
    let mut budget = Exchanges::new(start);
    let mut offered = 0u16;
    let mut joins = 0u16;
    for step in 0..1000u64 {
        let now = start + Duration::from_millis(16 * step);
        let before = offered;
        while budget.offer(now, true) {
            let [hi, lo] = offered.to_be_bytes();
            let ip = IpAddr::from([198, 18, hi, lo]);
            assert!(budget.take(ip, now));
            assert!(budget.take(ip, now));
            offered += 1;
        }
        assert!(offered - before <= 2);
        // Sustained ordinary joins at 50% of steady-state GLOBAL capacity (1 every 16 ms).
        let [hi, lo] = joins.to_be_bytes();
        let ip = IpAddr::from([198, 19, hi, lo]);
        assert!(budget.take(ip, now), "ordinary join starved at step {step}");
        joins += 1;
    }
    // 16 s / (2 * 8 ms * OFFER_SCALE=2) = 500 steady offers + initial WAVE of 2.
    assert!(
        (499..=502).contains(&offered),
        "expected <= 50% GLOBAL steady-state offer cap (~501), got {offered}"
    );
    assert_eq!(joins, 1000);

    // Non-FastDL automatic offers (1 exchange each) also stay capped at 50% of GLOBAL.
    let mut plain = Exchanges::new(start);
    let mut plain_offered = 0u16;
    for step in 0..1000u64 {
        let now = start + Duration::from_millis(16 * step);
        while plain.offer(now, false) {
            plain_offered += 1;
        }
    }
    // 16 s / (8 ms * OFFER_SCALE=2) = 1000 steady offers + initial WAVE of 4.
    assert!(
        (999..=1004).contains(&plain_offered),
        "expected <= 50% GLOBAL plain offer cap (~1003), got {plain_offered}"
    );
}

#[test]
fn move_idle_skips_budget_and_cursor_when_no_distinct_target_exists() -> Result<()> {
    let issuer = auth::Issuer::generate()?;
    let mut server = common::server()?;
    server.auth.issuer = issuer.public_key();
    let mut hub = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
    let ticket = issuer.mint(1, "example", "tester", "dev", "carve", auth::now() + 120)?;
    let _client = connect(&mut hub, &ticket, None)?;
    let now = Instant::now();
    hub.detach(0, None, now)?;
    let before = hub.exchanges.offers.credit;
    hub.move_idle(0, now);
    assert_eq!(hub.exchanges.offers.credit, before);
    assert_eq!(hub.worlds[0].idle_cursor, None);
    // Even if offer credit is exhausted, having no distinct destination must not
    // leave idle_cursor pinned for every-tick spinning.
    hub.exchanges.offers.credit = Duration::ZERO;
    hub.move_idle(0, now);
    assert_eq!(hub.worlds[0].idle_cursor, None);
    Ok(())
}

fn prove(hub: &ServerRuntime, addr: SocketAddr, nonce: u64) -> Result<(Initiator, Packet)> {
    let identity = hub.info().context("landing")?.identity;
    let init = Initiator::new(Hello::new(nonce, identity, "tester".try_into()?))?;
    let cookie = hub
        .gate
        .cookie(addr, init.hello, auth::now())
        .context("cookie")?;
    let packet = init
        .answer(&decode(&cookie).context("decode")?)
        .context("answer")?;
    Ok((init, packet))
}

fn socket() -> Result<UdpSocket> {
    let s = UdpSocket::bind("127.0.0.1:0")?;
    s.set_read_timeout(Some(seconds(2)))?;
    Ok(s)
}

fn recv(s: &UdpSocket) -> Result<Vec<u8>> {
    let mut b = [0; MAX_PACKET + 1];
    let n = s.recv(&mut b)?;
    Ok(b[..n].to_vec())
}

fn checksum(bytes: &mut [u8]) {
    let n = bytes.len() - 4;
    let value = crc32fast::hash(&bytes[..n]);
    bytes[n..].copy_from_slice(&value.to_le_bytes());
}

#[test]
fn altered_client_keys_cost_zero_exchanges_and_never_churn_the_invite() -> Result<()> {
    let mut hub = runtime()?;
    let s = socket()?;
    let addr = s.local_addr()?;
    let (_, packet) = prove(&hub, addr, 1)?;
    let now = Instant::now();
    hub.receive(addr, &packet, now).context("Prove")?;
    let response = recv(&s)?;
    let token = decode(&response).context("offer")?.token;
    let before = hub.traffic();
    assert_eq!(before.exchanges, 1);
    let credit = hub.exchanges.global.credit;
    let end = packet.len() - 4;
    // 13-byte outer header + cookie, then X25519, u16 length and
    // a complete nested Hello. Repair both CRCs for every changed byte.
    let key = 13 + 40;
    let inner = key + 32 + 2;
    for i in 0..32 {
        let mut bad = packet.clone();
        bad[key + i] ^= 1;
        checksum(&mut bad);
        assert!(hub.receive(addr, &bad, now).is_none());
        bad[inner + 13 + 6 + 8 + i] ^= 1;
        checksum(&mut bad[inner..end]);
        checksum(&mut bad);
        assert!(decode(&bad[inner..end]).and_then(|p| p.hello()).is_some());
        assert!(hub.receive(addr, &bad, now).is_none());
    }
    assert_eq!(hub.traffic().exchanges, before.exchanges);
    assert_eq!(hub.traffic().sent, before.sent);
    assert_eq!(hub.exchanges.global.credit, credit);
    let pending = &hub.worlds[0].game.pending;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending.lookup(addr, token), Some(0));
    assert_eq!(
        pending.offered(addr, now).unwrap().response.as_slice(),
        response
    );
    assert_eq!(hub.routes.len(), 1);
    // Deplete both the IP and global exchange bucket and retry.
    for _ in 1..12 {
        assert!(hub.exchanges.take(addr.ip(), now));
    }
    assert!(!hub.exchanges.take(addr.ip(), now));
    let next = socket()?;
    let another = next.local_addr()?;
    let (_, fresh) = prove(&hub, another, 2)?;
    hub.receive(another, &fresh, now).context("limited")?;
    assert_eq!(hub.traffic().declined, 1);
    assert_eq!(
        decode(&recv(&next)?)
            .and_then(|p| p.rejection())
            .unwrap()
            .reason,
        RejectReason::RateLimited
    );
    for n in 2..=3 {
        for _ in 0..10 {
            assert!(hub.exchanges.take([127, 0, 0, n].into(), now));
        }
    }
    assert_eq!(hub.exchanges.global.credit, Duration::ZERO);
    let ip = IpAddr::from([127, 0, 0, 4]);
    assert!(!hub.exchanges.take(ip, now));
    hub.receive(addr, &packet, now).context("retry")?;
    assert_eq!(recv(&s)?, response);
    assert_eq!(hub.traffic().exchanges, 1);
    assert_eq!(hub.worlds[0].game.pending.len(), 1);
    assert_eq!(hub.traffic().admissions, 0);
    assert!(hub.exchanges.take(ip, now + Exchanges::GLOBAL));
    assert!(
        !hub.exchanges
            .take(addr.ip(), now + Exchanges::SOURCE - Duration::from_nanos(1))
    );
    assert!(hub.exchanges.take(addr.ip(), now + Exchanges::SOURCE));
    Ok(())
}

#[test]
fn canonical_ip_cap_spans_ports_and_capacity_returns_after_expiry() -> Result<()> {
    let mut hub = runtime()?;
    let now = Instant::now();
    let ports = (0..=PENDING_PER_IP)
        .map(|_| socket())
        .collect::<Result<Vec<_>>>()?;
    let first = ports[0].local_addr()?;
    for (i, s) in ports.iter().enumerate() {
        let addr = s.local_addr()?;
        let (_, packet) = prove(&hub, addr, 1 + i as u64)?;
        hub.receive(addr, &packet, now).context("Prove")?;
        let answer = recv(s)?;
        assert!(answer.len() <= packet.len());
        let reply = decode(&answer).context("reply")?;
        if i < PENDING_PER_IP {
            assert!(reply.offer().is_some());
        } else {
            assert_eq!(reply.rejection().unwrap().reason, RejectReason::RateLimited);
        }
    }
    let mapped = SocketAddr::new("::ffff:127.0.0.1".parse()?, first.port());
    let (_, request) = prove(&hub, mapped, 10)?;
    hub.receive(mapped, &request, now).context("mapped")?;
    assert_eq!(hub.traffic().declined, 2);
    assert_eq!(hub.traffic().exchanges, PENDING_PER_IP as u64);
    assert_eq!(
        hub.worlds[0].game.pending.count_for(first.ip()),
        PENDING_PER_IP
    );
    // A distinct IP completes a real signed exchange and protected Join.
    let addr = SocketAddr::from(([127, 0, 0, 2], first.port()));
    let (init, packet) = prove(&hub, addr, 11)?;
    hub.receive(addr, &packet, now).context("second source")?;
    let (mut client, join) = accept(&hub, addr, init, now, None)?;
    let sealed = client.seal(&join).context("seal")?;
    hub.receive(addr, &sealed, now).context("Join")?;
    assert_eq!(hub.population(), 1);
    assert_eq!(hub.worlds[0].game.pending.count_for(addr.ip()), 0);
    let later = now + seconds(5);
    let (_, packet) = prove(&hub, first, 12)?;
    hub.receive(first, &packet, later).context("new offer")?;
    assert!(decode(&recv(&ports[0])?).unwrap().offer().is_some());
    let pending = &hub.worlds[0].game.pending;
    assert_eq!((pending.len(), pending.count_for(first.ip())), (1, 1));
    Ok(())
}

#[test]
fn global_budget_and_pending_ceiling_preserve_live_exchanges() -> Result<()> {
    let mut hub = runtime()?;
    let now = Instant::now();
    let port_guard = UdpSocket::bind("0.0.0.0:0")?;
    let port = port_guard.local_addr()?.port();
    let mut originals = Vec::new();
    let last = socket()?;
    let addr = last.local_addr()?;
    let (_, retry) = prove(&hub, addr, 65)?;
    for burst in 0..2 {
        let t = now + Exchanges::BURST * burst;
        for i in 0..32 {
            let n = 2 + i + 32 * burst;
            let source = SocketAddr::from(([127, 0, 0, n as u8], port));
            let (_, packet) = prove(&hub, source, u64::from(n))?;
            hub.receive(source, &packet, t).context("admit")?;
            let original = hub.worlds[0]
                .game
                .pending
                .offered(source, t)
                .context("pending")?;
            originals.push((source, original.token, packet, original.response.clone()));
        }
        let count = originals.len();
        assert_eq!(hub.exchanges.global.credit, Duration::ZERO);
        hub.receive(addr, &retry, t).context("global rate")?;
        assert_eq!(
            decode(&recv(&last)?)
                .and_then(|p| p.rejection())
                .unwrap()
                .reason,
            RejectReason::RateLimited
        );
        assert_eq!(hub.traffic().exchanges, count as u64);
        assert_eq!(hub.worlds[0].game.pending.len(), count);
    }
    let full = now + Exchanges::BURST * 2;
    hub.receive(addr, &retry, full).context("global capacity")?;
    assert_eq!(
        decode(&recv(&last)?)
            .and_then(|p| p.rejection())
            .unwrap()
            .reason,
        RejectReason::RateLimited
    );
    for (source, token, packet, bytes) in originals {
        hub.receive(source, &packet, full).context("cached retry")?;
        let kept = hub.worlds[0]
            .game
            .pending
            .offered(source, full)
            .context("preserved")?;
        assert_eq!((kept.token, &kept.response), (token, &bytes));
    }
    assert_eq!(hub.traffic().exchanges, 64);
    assert_eq!(hub.worlds[0].game.pending.len(), 64);
    assert_eq!(hub.routes.len(), 64);
    Ok(())
}

fn accept(
    hub: &ServerRuntime,
    addr: SocketAddr,
    init: Initiator,
    now: Instant,
    ticket: Option<&auth::Ticket>,
) -> Result<(auth::Session, Packet)> {
    let offer = &hub.worlds[0]
        .game
        .pending
        .offered(addr, now)
        .context("offer")?
        .response;
    let trust = HubTrust::Pinned(vec![hub.public_key()]);
    let (_, client, join, _) = init.accept_hub(
        offer,
        hub.local_addr()?,
        Credentials {
            trust: &trust,
            ticket,
            resume: None,
        },
    )?;
    Ok((client, join))
}

#[test]
fn lobby_discards_only_valid_departing_input_until_session_ack() -> Result<()> {
    use carve_net::{Inputs, reliable::Channel};
    for fresh in [true, false] {
        let mut hub = runtime()?;
        let socket = socket()?;
        let addr = socket.local_addr()?;
        let (init, prove) = prove(&hub, addr, 22)?;
        let now = Instant::now();
        hub.receive(addr, &prove, now).context("Prove")?;
        let (mut client, mut join) = accept(&hub, addr, init, now, None)?;
        if fresh {
            join.try_extend_from_slice(b"LBY\x01")
                .ok()
                .context("Lobby marker")?;
        }
        let token = client.token();
        hub.receive(addr, &client.seal(&join).context("seal Join")?, now)
            .context("Join")?;
        let after = now + Duration::from_millis(1);
        let mut send = |h: &mut ServerRuntime, p: &Packet| -> Result<bool> {
            let frame = client.seal(p).context("seal")?;
            Ok(h.receive(addr, &frame, after).is_some())
        };
        if !fresh {
            let slot = hub.worlds[0].game.peer(addr, token).context("seat")?;
            hub.leave_channel(0, slot, now)?;
        }
        hub.flush_lobby(now);
        let mut batch = Inputs::default();
        batch.commands.push(Default::default());
        let input = encode::inputs(token, &batch).context("input")?;
        let mut truncated = input.clone();
        truncated.pop();
        let id = *hub.lobby.sessions.keys().next().context("visitor")?;
        assert!(!send(&mut hub, &truncated)?);
        assert_eq!(send(&mut hub, &input)?, !fresh);
        let v = hub.lobby.sessions.get_mut(&id).context("visitor")?;
        assert_eq!(v.link.last, now);
        assert!(v.link.state.awaiting_ack(Key::Session));
        let mut session = None;
        for _ in 0..3 {
            v.link
                .state
                .emit(token, 0, true, |frame| {
                    if decode(frame)
                        .is_some_and(|p| p.payload.first() == Some(&(Key::Session as u8)))
                    {
                        session = Some(frame.clone());
                    }
                })
                .context("emit")?;
        }
        let packet = session.context("missing Session")?;
        let ack = Channel::default()
            .receive(&decode(&packet).context("Session")?, false)?
            .ack
            .context("ack")?;
        assert!(send(&mut hub, &ack)?);
        assert!(!send(&mut hub, &input)?);
        // A later lease refresh must not reopen that window.
        let v = hub.lobby.sessions.get_mut(&id).context("visitor")?;
        assert!(!v.link.state.awaiting_ack(Key::Session));
        v.link.refresh = after;
        hub.flush_lobby(after);
        assert!(
            hub.lobby.sessions[&id]
                .link
                .state
                .awaiting_ack(Key::Session)
        );
        assert!(!send(&mut hub, &input)?);
        assert_eq!(hub.traffic().input_packets, 0);
        assert_eq!(hub.traffic().retired_inputs, u64::from(!fresh));
    }
    Ok(())
}

#[test]
fn authenticated_join_and_enter_share_a_full_snapshot_cooldown() -> Result<()> {
    let mut hub = runtime()?;
    let s = socket()?;
    let addr = s.local_addr()?;
    let (init, prove) = prove(&hub, addr, 20)?;
    let now = Instant::now();
    hub.receive(addr, &prove, now).context("Prove")?;
    let (mut client, join) = accept(&hub, addr, init, now, None)?;
    let send =
        |hub: &mut ServerRuntime, client: &mut auth::Session, request: &Packet, t| -> Result<()> {
            hub.receive(addr, &client.seal(request).context("seal")?, t)
                .context("authenticated packet")
        };
    send(&mut hub, &mut client, &join, now)?;
    assert_eq!(hub.traffic().snapshots, 1);
    let dest = Destination {
        serial: 7,
        world_epoch: hub.worlds[0].epoch(),
    };
    let enter = dest.enter(client.token()).context("enter")?;
    let slot = hub.worlds[0]
        .game
        .peer(addr, client.token())
        .context("joined")?;
    for (i, request) in [&join, &enter].into_iter().enumerate() {
        if i == 1 {
            hub.worlds[0].game.peers[slot]
                .as_mut()
                .unwrap()
                .link
                .invite
                .security
                .enter_world(dest.serial);
            client.enter_world(dest.serial);
        }
        let base = now + Duration::from_millis(i as u64 * 100);
        let before = hub.traffic();
        for n in 0..100 {
            send(
                &mut hub,
                &mut client,
                request,
                base + Duration::from_millis(n),
            )?;
        }
        let after = hub.traffic();
        assert_eq!(
            (after.snapshots, after.sent, after.bytes_sent),
            (before.snapshots, before.sent, before.bytes_sent)
        );
        send(
            &mut hub,
            &mut client,
            request,
            base + Duration::from_millis(100),
        )?;
        assert_eq!(hub.traffic().snapshots, before.snapshots + 1);
        assert_eq!(hub.traffic().deltas, 0);
        assert_eq!(hub.traffic().admissions, 1);
    }
    Ok(())
}

fn connect(
    hub: &mut ServerRuntime,
    ticket: &auth::Ticket,
    resume: Option<&auth::Resume>,
) -> Result<carve_net::Remote> {
    let addr = hub.local_addr()?;
    let arena = hub.worlds[0].game.server.arena.clone();
    let trust = HubTrust::Pinned(vec![hub.public_key()]);
    thread::scope(|s| {
        let join = s.spawn(|| {
            carve_net::Remote::connect_resume(
                addr,
                "tester",
                arena.identity,
                &arena.map,
                Credentials {
                    trust: &trust,
                    ticket: Some(ticket),
                    resume,
                },
                || true,
            )
            .map_err(anyhow::Error::from)
        });
        while !join.is_finished() {
            hub.poll()?;
            thread::yield_now();
        }
        join.join().ok().context("client panicked")?
    })
}

#[test]
fn staged_join_retry_confirms_liveness_without_advancing_prediction() -> Result<()> {
    let issuer = auth::Issuer::generate()?;
    let mut server = common::server()?;
    server.auth.issuer = issuer.public_key();
    let arena = server.arena.clone();
    let mut hub = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
    let ticket = issuer.mint(1, "example", "tester", "dev", "carve", auth::now() + 120)?;
    let mut client = connect(&mut hub, &ticket, None)?;
    let anchor = client.client.authority;
    let now = Instant::now();
    // Advance only the Hub's retry clock. A staged seat has no new input tick.
    for i in 1..=3 {
        if i == 3 {
            client.step(&arena.map, Default::default(), None)?;
        }
        let age = client.age();
        let sent = hub.traffic().snapshots;
        client.retry_snapshot()?;
        assert!(client.age() >= age, "sending cannot prove liveness");
        let deadline = Instant::now() + seconds(2);
        while hub.traffic().snapshots == sent {
            ensure!(Instant::now() < deadline, "missing snapshot retry");
            hub.drain_until(now + seconds(i), deadline)?;
        }
        assert_eq!(hub.traffic().snapshots, sent + 1);
        let polling = Instant::now();
        if i < 3 {
            let reply_deadline = polling + Duration::from_millis(500);
            loop {
                client.poll_observed(&arena.map, |_| panic!("counted an old tick"))?;
                if client.age() <= polling.elapsed() {
                    break;
                }
                ensure!(Instant::now() < reply_deadline, "lost signed retry reply");
                thread::sleep(Duration::from_millis(1));
            }
        } else {
            let quiet_until = polling + Duration::from_millis(25);
            while Instant::now() < quiet_until {
                client.poll_observed(&arena.map, |_| panic!("counted an old tick"))?;
                assert!(
                    client.age() > polling.elapsed(),
                    "a stalled game must not refresh liveness"
                );
                thread::sleep(Duration::from_millis(1));
            }
            assert!(client.age() >= age, "a stalled game must still time out");
        }
        assert_eq!(client.client.authority, anchor);
        assert_eq!(client.stats().snapshots, 0);
    }
    assert_eq!(hub.traffic().input_packets, 1);
    Ok(())
}

#[test]
fn cet3_active_expiry_closes_and_resume_cannot_extend_the_signed_claim() -> Result<()> {
    use carve_net::NetError;
    let issuer = auth::Issuer::generate()?;
    let mut db = Sqlite::memory()?;
    common::add_course(&mut db)?;
    let arena = common::arena()?;
    let mut server = Server::new(arena.clone(), Physics::BHOP, Box::new(db))?;
    server.auth.issuer = issuer.public_key();
    server.auth.allow_guest = false;
    let mut hub = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
    let expired = |result: Result<carve_net::Remote>| -> Result<()> {
        let err = result.err().context("accepted expired credential")?;
        ensure!(
            matches!(
                err.downcast_ref::<NetError>(),
                Some(NetError::Rejected {
                    reason: RejectReason::AuthExpired,
                    ..
                })
            ),
            "unexpected error {err:#}"
        );
        Ok(())
    };
    let iat = auth::now();
    for (nbf, exp) in [(iat, u64::MAX), (iat + 180, iat + 360), (iat - 1, iat)] {
        let ticket = issuer.mint_at(
            1,
            "example",
            "tester",
            "dev",
            "carve",
            auth::Validity {
                iat: iat - 1,
                nbf,
                exp,
            },
            ("carve-dev", None),
        )?;
        expired(connect(&mut hub, &ticket, None))?;
    }
    assert_eq!(hub.traffic().joined, 0);
    let exp = auth::now() + 3;
    let ticket = issuer.mint(1, "example", "tester", "dev", "carve", exp)?;
    let mut live = connect(&mut hub, &ticket, None)?;
    let prior = live.resume().context("signed grant")?.clone();
    let session = prior.session_id().context("missing lease")?;
    let grant = hub.grants.get(&session).context("routing grant")?;
    let claim = grant.claim.context("claim")?;
    assert_eq!(
        (
            claim.account_id,
            claim.exp,
            claim.iss.as_str(),
            claim.kid.as_str()
        ),
        (1, exp, "carve-dev", "dev")
    );
    assert!(grant.expires <= Instant::now() + seconds(3));
    let before = hub.traffic().snapshots;
    // The actual wall-time boundary is exercised with a genuine signed
    // grant. No server, client or credential fields are rewritten.
    let deadline = std::time::UNIX_EPOCH + Duration::from_secs(exp);
    if let Ok(wait) = deadline.duration_since(std::time::SystemTime::now()) {
        thread::sleep(wait);
    }
    hub.worlds[0].game.tick(&hub.net, Instant::now());
    assert_eq!(hub.population(), 0);
    assert_eq!(hub.traffic().snapshots, before);
    assert!(matches!(
        live.poll(&arena.map),
        Err(NetError::Rejected {
            reason: RejectReason::AuthExpired,
            ..
        })
    ));
    expired(connect(&mut hub, &ticket, Some(&prior)))?;
    // Even without any in-memory hint, a fresh certificate cannot extend
    // an expired, server-signed session lease on the same key.
    hub.grants.remove(&session);
    let fresh = issuer.mint(1, "example", "tester", "dev", "carve", exp + 180)?;
    expired(connect(&mut hub, &fresh, Some(&prior)))?;
    let _new = connect(&mut hub, &fresh, None)?;
    assert_eq!(hub.traffic().joined, 2);
    Ok(())
}
