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
    assert_eq!(h.locate(id).map(|p| p.0), Some(i));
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
