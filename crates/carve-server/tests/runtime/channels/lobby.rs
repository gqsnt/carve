use super::*;
use carve_net::{
    Name,
    browse::{Ask, Jump, Page, Place, Request, Status},
    menu::Selector,
};

fn join(h: &mut RuntimeHarness, name: &str, ticket: Option<&auth::Ticket>) -> Result<Remote> {
    let addr = h.local_addr()?;
    let identity = h.info().context("Hub unavailable")?.identity;
    let trust = auth::HubTrust::Pinned(vec![h.public_key()]);
    thread::scope(|s| {
        let worker = s.spawn(|| {
            Remote::connect_lobby(
                addr,
                name,
                identity,
                auth::Credentials {
                    ticket,
                    resume: None,
                    trust: &trust,
                },
                || true,
            )
            .map_err(anyhow::Error::from)
        });
        let start = Instant::now();
        while !worker.is_finished() {
            h.step(Instant::now())?;
            ensure!(start.elapsed() < seconds(6), "Lobby connect timed out");
            thread::yield_now()
        }
        worker.join().ok().context("Lobby connect panicked")?
    })
}
fn until(h: &mut RuntimeHarness, r: &mut Remote, goal: impl Fn(&Remote) -> bool) -> Result<()> {
    let start = Instant::now();
    while !goal(r) {
        if r.in_lobby() {
            r.poll_lobby()?;
            h.step(Instant::now())?;
        } else {
            pump(h, r, 1, None)?
        }
        ensure!(
            start.elapsed() < seconds(4),
            "Lobby request timed out, {:?} / {:?} / {:?}",
            r.status(),
            r.transition(),
            r.take_browse()
        );
        thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}
fn enter(
    h: &mut RuntimeHarness,
    r: &mut Remote,
    nav: Navigate,
    ticket: Option<&auth::Ticket>,
) -> Result<()> {
    r.navigate(nav)?;
    until(h, r, |r| r.transition().is_some())?;
    finish(h, r, ticket)
}
fn finish(h: &mut RuntimeHarness, r: &mut Remote, ticket: Option<&auth::Ticket>) -> Result<()> {
    let id = sid(r)?;
    let offer = r.transition().context("Prepare")?;
    assert_eq!(offer.phase, Phase::Prepare);
    let lease = r.resume().context("Lease")?.preflight(offer);
    let data = manifest(h, offer.info, Some(&lease), ticket)?;
    assert_eq!(data.content, offer.info.identity.content());
    r.prepared(world::Prepared {
        destination: offer.destination,
        ready: true,
    })?;
    until(h, r, |r| {
        r.transition().is_some_and(|o| o.phase == Phase::Commit)
    })?;
    let commit = r.transition().context("Commit")?;
    let i = h
        .find(commit.destination.world_epoch)
        .context("Destination lost")?;
    let arena = h.world(i).arena.clone();
    let start = Instant::now();
    while !r.poll_commit(&arena.map, commit)? {
        h.step(Instant::now())?;
        ensure!(start.elapsed() < seconds(3), "Enter timed out");
        thread::yield_now()
    }
    assert_eq!(sid(r)?, id);
    assert_eq!(
        h.locate(id).map(|p| h.status(p.0).id.generation),
        Some(commit.destination.world_epoch)
    );
    assert!(!r.in_lobby());
    Ok(())
}

fn read(h: &mut RuntimeHarness, r: &mut Remote, serial: u32, ask: Ask) -> Result<Page> {
    r.browse(Request { serial, ask })?;
    let start = Instant::now();
    loop {
        if r.in_lobby() {
            r.poll_lobby()?;
            h.step(Instant::now())?;
        } else {
            pump(h, r, 1, None)?
        }
        if let Some(reply) = r.take_browse()
            && reply.serial == serial
        {
            return Ok(reply.page);
        }
        ensure!(
            start.elapsed() < seconds(4),
            "Lobby request {serial} timed out"
        );
        thread::sleep(Duration::from_millis(1));
    }
}
#[test]
fn delayed_lobby_status_does_not_turn_in_flight_movement_into_invalid_packets() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut r = join(&mut hub, "traveller", None)?;
    enter(&mut hub, &mut r, Navigate::Channel(1), None)?;
    pump(&mut hub, &mut r, 4, None)?;
    let id = sid(&r)?;
    let (i, _) = hub.locate(id).context("channel")?;
    let arena = hub.world(i).arena.clone();
    r.browse(Request {
        serial: 1,
        ask: Ask::Leave,
    })?;
    r.step(&arena.map, UserCmd::default(), None)?;
    // Delay client receive like a busy frame, while the Hub parks the link.
    let start = Instant::now();
    while hub.locate(id).is_some() {
        hub.step(Instant::now())?;
        ensure!(start.elapsed() < seconds(2), "leave stalled");
        thread::yield_now();
    }
    assert!(!r.in_lobby());
    let clock = hub.world(i).clock();
    let before = hub.traffic();
    for _ in 0..3 {
        r.step(&arena.map, UserCmd::default(), None)?;
    }
    while hub.traffic().received < before.received + 3 {
        hub.poll(Instant::now())?;
        ensure!(start.elapsed() < seconds(2), "missing in-flight packets");
        thread::yield_now();
    }
    assert_eq!(hub.traffic().invalid, 0);
    assert_eq!(hub.traffic().retired_inputs, before.retired_inputs + 3);
    assert_eq!(hub.traffic().input_packets, before.input_packets);
    assert_eq!(hub.world(i).clock(), clock);
    r.poll(&arena.map)?;
    until(&mut hub, &mut r, Remote::in_lobby)?;
    assert_eq!(hub.world(i).online(), 0);
    assert_eq!(hub.population(), 1);
    enter(&mut hub, &mut r, Navigate::Channel(2), None)?;
    assert_eq!(sid(&r)?, id);
    assert_eq!(hub.traffic().invalid, 0);
    Ok(())
}

#[test]
fn signed_lobby_browse_enter_leave_reenter_disconnect_without_idle_physics() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let clock = hub.world(0).clock();
    let mut r = join(&mut hub, "loader", None)?;
    let id = sid(&r)?;
    let token = r.audio_session();
    assert_eq!(
        r.status(),
        Some(Status {
            is_vip: false,
            place: Place::Lobby
        })
    );
    assert!(r.hub().is_some());
    assert_eq!(hub.population(), 1);
    assert!(hub.locate(id).is_none());
    assert_eq!(hub.world(0).online(), 0);
    assert!(join(&mut hub, "LOADER", None).is_err());
    let ask = Ask::Catalog {
        channel: None,
        tiers: 0,
        query: Name::new(),
        page: 1,
    };
    let Page::Catalog(rows) = read(&mut hub, &mut r, 1, ask)? else {
        anyhow::bail!("no maps")
    };
    assert!(rows.rows.iter().all(|m| !m.eligible_in_current_channel));
    let map = rows.rows.first().context("empty pool")?.map;
    let wr = Ask::Records {
        map,
        board: Selector::default(),
        jump: Jump::Wr,
    };
    let Page::Records(page) = read(&mut hub, &mut r, 2, wr)? else {
        anyhow::bail!("no WR")
    };
    assert!(!page.can_nominate);
    assert_eq!(hub.world(0).clock(), clock);
    assert_eq!(hub.traffic().input_packets, 0);
    enter(&mut hub, &mut r, Navigate::Channel(1), None)?;
    assert_eq!(r.status().map(|s| s.place), Some(Place::Channel(1)));
    pump(&mut hub, &mut r, 4, None)?;
    assert!(hub.world(0).clock() > clock);
    r.browse(Request {
        serial: 3,
        ask: Ask::Leave,
    })?;
    until(&mut hub, &mut r, Remote::in_lobby)?;
    assert_eq!(hub.world(0).online(), 0);
    let clock = hub.world(0).clock();
    assert!(matches!(read(&mut hub, &mut r, 4, ask)?, Page::Catalog(_)));
    assert_eq!(hub.world(0).clock(), clock);
    assert_eq!(sid(&r)?, id);
    enter(&mut hub, &mut r, Navigate::Channel(2), None)?;
    assert_eq!(r.status().map(|s| s.place), Some(Place::Channel(2)));
    assert_eq!(r.audio_session(), token);
    r.browse(Request {
        serial: 5,
        ask: Ask::Leave,
    })?;
    until(&mut hub, &mut r, Remote::in_lobby)?;
    r.disconnect();
    hub.step(Instant::now())?;
    assert_eq!(hub.population(), 0);
    Ok(())
}

#[test]
fn membership_is_private_live_and_revocable_while_mapless() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let account =
        manage(&f, Operation::Account(principal(77)?, Provision::Reserve))?.context("reserve")?;
    let db = rusqlite::Connection::open(&c.database)?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let cert = ticket(&issuer, 77, "loader")?;
    let mut member = join(&mut hub, "loader", Some(&cert))?;
    let mut guest = join(&mut hub, "guest", None)?;
    let encodes = hub.snapshot().directory_encodes;
    assert!(!member.status().context("session")?.is_vip);
    db.execute(
        "INSERT INTO account_entitlements VALUES(?1,'vip',NULL,'test')",
        [account.0],
    )?;
    until(&mut hub, &mut member, |r| {
        r.status().is_some_and(|s| s.is_vip)
    })?;
    guest.poll_lobby()?;
    assert!(!guest.status().context("session")?.is_vip);
    assert_eq!(member.hub(), guest.hub());
    assert_eq!(hub.snapshot().directory_encodes, encodes);
    db.execute(
        "DELETE FROM account_entitlements WHERE account_id=?1",
        [account.0],
    )?;
    until(&mut hub, &mut member, |r| {
        r.status().is_some_and(|s| !s.is_vip)
    })?;
    assert_eq!(hub.snapshot().directory_encodes, encodes);
    manage(&f, Operation::Account(principal(77)?, Provision::Ban))?;
    let start = Instant::now();
    loop {
        hub.step(Instant::now())?;
        if let Err(e) = member.poll_lobby() {
            assert!(
                matches!(
                    e,
                    carve_net::NetError::Rejected {
                        reason: carve_net::RejectReason::Banned,
                        ..
                    }
                ),
                "{e}"
            );
            break;
        }
        ensure!(start.elapsed() < seconds(5), "Ban did not propagate");
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(hub.population(), 1);
    assert!(guest.in_lobby());
    Ok(())
}

fn solo(map: &str) -> Result<Ask> {
    Ok(Ask::Solo(Text::from(map).ok().context("map name")?))
}
fn request_room(h: &mut RuntimeHarness, r: &mut Remote, serial: u32, map: &str) -> Result<u32> {
    r.browse(Request {
        serial,
        ask: solo(map)?,
    })?;
    until(h, r, |r| r.transition().is_some())?;
    let offer = r.transition().context("no prepare")?;
    assert_eq!(offer.info.map.as_str(), map);
    assert_eq!(offer.info.capacity, 1);
    Ok(offer.destination.world_epoch)
}
#[test]
fn private_capacity_switch_overlap_isolation_and_recovery() -> Result<()> {
    let (f, mut c) = fleet()?;
    c.hub.solo_reserve = usize::MAX;
    assert!(c.hub.validate().is_err());
    c.hub.solo_reserve = 1;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let vip = role(&f, 801, Role::Player)?;
    let db = rusqlite::Connection::open(&c.database)?;
    db.execute(
        "INSERT INTO account_entitlements VALUES(?1,'vip',NULL,'test')",
        [vip.0],
    )?;
    role(&f, 802, Role::Owner)?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let member = ticket(&issuer, 801, "loader")?;
    let mut r = join(&mut hub, "loader", Some(&member))?;
    let mut other = join(&mut hub, "admin", Some(&ticket(&issuer, 802, "admin")?))?;
    let mut guest = join(&mut hub, "guest", None)?;
    let a = "bhop_2easy";
    let b = "bhop_lego2";
    assert!(r.status().context("vip")?.is_vip && other.status().context("owner")?.is_vip);
    assert!(matches!(read(&mut hub,&mut guest,1,solo(a)?)?,Page::Notice(m) if m.contains("VIP")));
    assert!(
        matches!(read(&mut hub,&mut r,1,solo("bhop_other")?)?,Page::Notice(m) if m.contains("certified"))
    );
    let public = hub.status(0).id;
    let id = sid(&r)?;
    let first = request_room(&mut hub, &mut r, 2, a)?;
    let claimed = hub.snapshot().worlds;
    assert_eq!(claimed, 2);
    assert!(
        matches!(read(&mut hub,&mut other,1,solo(b)?)?,Page::Notice(m) if m.contains("in use"))
    );
    assert!(
        hub.navigate(sid(&other)?, Navigate::World(first), Instant::now())
            .is_err()
    );
    finish(&mut hub, &mut r, Some(&member))?;
    assert_eq!(
        r.status(),
        Some(Status {
            is_vip: true,
            place: Place::Solo
        })
    );
    assert!(
        hub.navigate(sid(&other)?, Navigate::Watch(id), Instant::now())
            .is_err()
    );
    pump(&mut hub, &mut r, 4, None)?;
    pump(&mut hub, &mut r, 8, Some("!follow"))?;
    assert!(
        r.events()
            .latest()
            .context("solo notice")?
            .line
            .text
            .contains("No channel to follow in a solo room")
    );
    assert!(r.transition().is_none());
    let private = hub.find(first).context("first room")?;
    assert_eq!(hub.world(private).online(), 1);
    assert_eq!(hub.world(private).capacity(), 1);
    assert!(hub.world(private).host.competition().ranked());
    assert!(
        r.hub()
            .context("Hub")?
            .worlds
            .iter()
            .all(|w| w.epoch != first)
    );
    let second = request_room(&mut hub, &mut r, 3, b)?;
    assert_eq!(hub.locate(id), Some((private, 0)));
    assert_eq!(hub.snapshot().worlds, claimed + 1);
    assert_eq!(
        hub.world(hub.find(second).context("replacement")?).online(),
        0
    );
    assert!(
        hub.navigate(sid(&guest)?, Navigate::World(second), Instant::now())
            .is_err()
    );
    finish(&mut hub, &mut r, Some(&member))?;
    assert!(hub.find(first).is_none());
    assert_eq!(hub.snapshot().worlds, claimed);
    assert_eq!(hub.status(0).id, public);
    enter(&mut hub, &mut r, Navigate::Channel(1), Some(&member))?;
    assert!(hub.find(second).is_none());
    assert_eq!(hub.status(0).id, public);
    pump(&mut hub, &mut r, 8, Some("!follow"))?;
    assert!(
        r.events()
            .latest()
            .context("head notice")?
            .line
            .text
            .contains("Already on the current channel map")
    );
    assert!(r.transition().is_none());
    let third = request_room(&mut hub, &mut r, 4, b)?;
    finish(&mut hub, &mut r, Some(&member))?;
    db.execute(
        "DELETE FROM account_entitlements WHERE account_id=?1",
        [vip.0],
    )?;
    hub.fail_next_leave_poll();
    until(&mut hub, &mut r, Remote::in_lobby)?;
    assert!(hub.leave_poll_failed());
    assert!(!r.status().context("status")?.is_vip);
    assert!(hub.find(third).is_none());
    let last = request_room(&mut hub, &mut other, 2, a)?;
    assert!(hub.find(last).is_some());
    other.disconnect();
    hub.step(Instant::now())?;
    assert!(hub.find(last).is_none());
    assert_eq!(hub.snapshot().worlds, 1);
    assert_eq!(hub.status(0).id, public);
    Ok(())
}

fn certified_solo(
    mut c: ServerConfig,
    source: ledger::Source,
    db: &mut dyn carve_db::Store,
) -> Result<()> {
    use carve_db::archive::{Media, MediaId, Request as Archive};
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    c.hub.solo_reserve = 1;
    let map = c.mapcycle[0].clone();
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    hub.inject_verifier_delay(Duration::from_millis(350));
    for (n, forward, close) in [(811, 160., true), (812, 400., false)] {
        let owner = authority::manage(
            source.clone(),
            Operation::Account(principal(n)?, Provision::Role(Role::Owner)),
        )?
        .context("reserve")?;
        let cert = ticket(&issuer, n, "loader")?;
        let mut r = join(&mut hub, "loader", Some(&cert))?;
        let room = request_room(&mut hub, &mut r, 1, &map)?;
        finish(&mut hub, &mut r, Some(&cert))?;
        let expected = hub.snapshot().verifications + 1;
        let board = run_to_edge(&mut hub, &mut r, forward)?;
        let start = Instant::now();
        while hub.snapshot().verifications < expected {
            ensure!(start.elapsed() < seconds(4), "verification did not start");
            thread::yield_now()
        }
        if close {
            r.browse(Request {
                serial: 2,
                ask: Ask::Leave,
            })?;
            until(&mut hub, &mut r, Remote::in_lobby)?;
            assert_eq!(hub.population(), 1);
        }
        r.disconnect();
        hub.step(Instant::now())?;
        assert!(hub.find(room).is_none());
        assert_eq!(hub.population(), 0);
        assert!(db.best(board, Some(owner))?.is_none());
        let record = loop {
            db.poll()?;
            if let Some(record) = db.best(board, None)?
                && record.run.player == owner
            {
                break record;
            }
            ensure!(
                start.elapsed() < seconds(8),
                "No public WR on second connection"
            );
            hub.step(Instant::now())?;
            thread::sleep(Duration::from_millis(5));
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        db.request_media(Archive {
            id: MediaId::Record(record.id),
            done: Box::new(move |result| {
                let _ = tx.send(result);
            }),
        })?;
        let Media::Record {
            inputs,
            splits,
            ghost,
            ..
        } = rx.recv_timeout(seconds(4))??
        else {
            anyhow::bail!("wrong proof media")
        };
        // The archive projects decoded inputs. verify accepts a CIN blob.
        let blob = carve_db::blob::pack_inputs(&inputs.context("Missing CIN")?)?;
        let verified = carve_plugins::cin::verify(&hub.world(0).arena.map, &blob)?;
        assert_eq!(verified.run, record.run);
        assert_eq!(verified.splits.as_slice(), splits.as_slice());
        assert!(!ghost.is_empty());
        assert_eq!(db.best(board, Some(owner))?.context("PB")?.id, record.id);
        let start = Instant::now();
        loop {
            hub.world_mut(0).refresh_storage()?;
            if hub
                .world(0)
                .host
                .boards()
                .best(board, None)?
                .is_some_and(|wr| wr.id == record.id)
            {
                break;
            }
            ensure!(start.elapsed() < seconds(4), "WR absent on public channel");
            thread::sleep(Duration::from_millis(2));
        }
    }
    Ok(())
}
#[test]
fn sqlite_solo_proofs_survive_close_and_disconnect() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut db = Sqlite::open(&c.database)?;
    let source = ledger::Source::Sqlite(c.database.clone());
    certified_solo(c, source, &mut db)
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh, disposable PostgreSQL 18 only"]
fn pg_solo_proofs_survive_close_and_disconnect() -> Result<()> {
    let (_f, c, primary) = pg_fleet()?;
    let mut db = primary.world(&c.mapcycle[0], 42)?;
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    certified_solo(c, ledger::Source::Postgres(dsn), &mut *db)
}

#[test]
fn high_tick_leave_ack_loss_retries_and_keeps_lobby_alive() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut r = join(&mut hub, "traveller", None)?;
    enter(&mut hub, &mut r, Navigate::Channel(1), None)?;
    pump(&mut hub, &mut r, 6000, None)?;
    assert!(r.client.current.tick >= 6000);
    let id = sid(&r)?;
    hub.lose_leave_ack(id)?;
    r.browse(Request {
        serial: 1,
        ask: Ask::Leave,
    })?;
    until(&mut hub, &mut r, Remote::in_lobby)?;
    // Session and its ACK arrive normally. The only loss was the initial
    // client-bound Leave ACK. A subsequent read requires a free ask lane.
    let start = Instant::now();
    let catalog = Ask::Catalog {
        channel: None,
        tiers: 0,
        query: Name::new(),
        page: 1,
    };
    assert!(matches!(
        read(&mut hub, &mut r, 2, catalog)?,
        Page::Catalog(_)
    ));
    assert!(hub.lobby_confirmed(id));
    assert!(start.elapsed() < seconds(1));
    while start.elapsed() < seconds(11) {
        r.poll_lobby()?;
        hub.step(Instant::now())?;
        assert_eq!(hub.population(), 1);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(
        read(&mut hub, &mut r, 3, catalog)?,
        Page::Catalog(_)
    ));
    enter(&mut hub, &mut r, Navigate::Channel(2), None)?;
    assert_eq!(sid(&r)?, id);
    assert_eq!(hub.traffic().invalid, 0);
    Ok(())
}

#[test]
fn signed_reconnect_replaces_only_the_same_lobby_visitor() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut old = join(&mut hub, "traveller", None)?;
    let id = sid(&old)?;
    let resume = old.resume().context("missing grant")?.clone();
    assert!(connect(&mut hub, 0, "renamed", Some(&resume)).is_err());
    assert_eq!(hub.population(), 1);
    let mut next = connect(&mut hub, 0, "traveller", Some(&resume))?;
    assert_eq!(sid(&next)?, id);
    assert!(old.superseded_by(&next));
    assert_eq!(hub.population(), 1);
    assert!(hub.locate(id).is_some());
    pump(&mut hub, &mut next, 10, None)?;
    next.disconnect();
    hub.step(Instant::now())?;
    assert_eq!(hub.population(), 0);
    Ok(())
}

#[test]
fn transient_leave_failure_is_private_and_does_not_evict_or_kill_the_hub() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut r = connect(&mut hub, 0, "runner", None)?;
    let id = sid(&r)?;
    hub.fail_next_leave_poll();
    let page = read(&mut hub, &mut r, 1, Ask::Leave)?;
    assert!(
        matches!(page,Page::Notice(m) if m.as_str()=="Hub temporarily unavailable. Try leaving again")
    );
    assert!(hub.leave_poll_failed());
    assert!(hub.locate(id).is_some());
    pump(&mut hub, &mut r, 12, None)?;
    r.browse(Request {
        serial: 2,
        ask: Ask::Leave,
    })?;
    until(&mut hub, &mut r, Remote::in_lobby)?;
    assert_eq!(hub.population(), 1);
    Ok(())
}

#[test]
fn failed_tools_encoding_consumes_revision_and_keeps_snapshots_flowing() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut r = join(&mut hub, "traveller", None)?;
    enter(&mut hub, &mut r, Navigate::Channel(1), None)?;
    pump(&mut hub, &mut r, 12, None)?;
    let id = sid(&r)?;
    let (i, _) = hub.locate(id).context("not in a channel")?;
    let before = hub.status(i).traffic.send_errors;
    let snapshots = r.stats().snapshots;
    hub.malformed_tools(id, true)?;
    pump(&mut hub, &mut r, 25, Some("!save"))?;
    assert_eq!(hub.status(i).traffic.send_errors, before + 1);
    assert!(r.stats().snapshots > snapshots + 5);
    hub.malformed_tools(id, false)?;
    // No new runner revision is needed for the unlatched retry.
    pump(&mut hub, &mut r, 12, None)?;
    assert_eq!(r.tools().context("missing retry")?.checkpoints.len(), 1);
    pump(&mut hub, &mut r, 25, Some("!save"))?;
    assert_eq!(hub.status(i).traffic.send_errors, before + 1);
    assert_eq!(r.tools().context("no tools")?.checkpoints.len(), 2);
    Ok(())
}

#[test]
fn ballot_reset_republishes_cleared_nomination_without_a_personal_edit() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut r = join(&mut hub, "traveller", None)?;
    enter(&mut hub, &mut r, Navigate::Channel(1), None)?;
    pump(&mut hub, &mut r, 16, Some("!nominate bhop_eazy_v2"))?;
    assert_eq!(
        r.tools().context("tools")?.nominated.as_deref(),
        Some("bhop_eazy_v2")
    );
    hub.world_mut(0).host.ballot().reset_state();
    pump(&mut hub, &mut r, 16, None)?;
    assert_eq!(r.tools().context("reset tools")?.nominated, None);
    Ok(())
}
