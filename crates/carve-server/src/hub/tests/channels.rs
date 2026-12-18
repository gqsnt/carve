//! Exercise the shipped config against synthetic cooked maps, with the
//! same authenticated socket, loader, projection and worker used in play.
use super::*;
use carve_db::authority::{self, Operation, Provision};

pub(super) fn fleet() -> Result<(Fixture, ServerConfig)> {
    let mut c: ServerConfig = toml::from_str(include_str!("../../../../../config/channels.toml"))?;
    let f = Fixture::with_maps(&c.mapcycle.iter().map(String::as_str).collect::<Vec<_>>())?;
    c.database = f.0.join("hub.sqlite");
    c.maps_dir = f.0.clone();
    c.cache_enabled = false;
    c.bind = "127.0.0.1:0".parse()?;
    c.hub.key_file = f.0.join("id.seed");
    c.hub.countdown_seconds = 1;
    Ok((f, c))
}
pub(super) fn principal(n: i64) -> Result<carve_db::Principal> {
    carve_db::Principal::new("carve-dev", "test", &n.to_string())
}
pub(super) fn manage(f: &Fixture, op: Operation) -> Result<Option<AccountId>> {
    authority::manage(ledger::Source::Sqlite(f.0.join("hub.sqlite")), op)
}
pub(super) fn entitle(f: &Fixture, n: i64) -> Result<AccountId> {
    let id =
        manage(f, Operation::Account(principal(n)?, Provision::Reserve))?.context("reserve")?;
    manage(f, Operation::Entitle(id, "vip".into(), None))?;
    Ok(id)
}
pub(super) fn ticket(issuer: &auth::Issuer, n: i64, name: &str) -> Result<auth::Ticket> {
    issuer.mint(n, "test", name, "dev", "carve", auth::now() + 1800)
}
fn sid(r: &Remote) -> Result<SessionId> {
    r.resume()
        .and_then(|v| v.session_id())
        .context("no signed grant")
}
fn wait(h: &mut Hub, now: Instant, predicate: impl Fn(&Hub) -> bool) -> Result<()> {
    let start = Instant::now();
    loop {
        h.schedule(now)?;
        if predicate(h) {
            return Ok(());
        }
        ensure!(start.elapsed() < seconds(5), "scheduler timeout");
        thread::yield_now()
    }
}
fn accept(h: &mut Hub, r: &mut Remote) -> Result<()> {
    pump(h, r, 12, None)?;
    let offer = r.transition().context("missing transfer")?;
    ensure!(offer.phase == Phase::Prepare, "missing Prepare");
    r.prepared(world::Prepared {
        destination: offer.destination,
        ready: true,
    })?;
    pump(h, r, 8, None)?;
    ensure!(
        r.transition().is_some_and(|o| o.phase == Phase::Commit),
        "missing Commit"
    );
    complete(h, r, Instant::now)
}

#[test]
fn typed_pools_ruleset_slot_validation_and_legacy_toml() -> Result<()> {
    let old: ServerConfig = toml::from_str(include_str!("../../../../../config/hub.toml"))?;
    old.hub.validate()?;
    assert_eq!(old.hub.specs()?.len(), 1);
    let (_f, mut c) = fleet()?;
    c.hub.validate()?;
    for mutation in 0..8 {
        let mut bad = c.hub.clone();
        match mutation {
            0 => bad.tail_reserve = 9,
            1 => bad.channels[0].presence = Presence::Lazy,
            2 => bad.channels[2].id = 2,
            3 => bad.channels[2].capacity = 501,
            4 => bad.templates.get_mut("vip").unwrap().access.play = Gate::Public,
            5 => bad.ruleset = None,
            6 => bad.tail_reserve = usize::MAX,
            _ => bad.channels[1].access.watch = Gate::Any(vec![]),
        }
        assert!(bad.validate().is_err(), "mutation {mutation}");
    }
    let (_f, mut missing) = fleet()?;
    missing.mapcycle.clear();
    assert!(missing.prepare(None, None).is_err());
    c.tickrate = Some(128.);
    assert!(Hub::bind(c.prepare(None, None)?).is_err());
    let (_f, mut c) = fleet()?;
    c.mode = "surf".into();
    assert!(Hub::bind(c.prepare(None, None)?).is_err());
    let (_f, mut c) = fleet()?;
    c.plugins.retain(|name| name != "anticheat");
    assert!(Hub::bind(c.prepare(None, None)?).is_err());
    let (_f, mut c) = fleet()?;
    let mut db = Sqlite::open(&c.database)?;
    let map = db.map(&c.mapcycle[4], 46)?;
    db.set_tier(
        map,
        carve_db::MapTier {
            tier: Some(6),
            provenance: "test".into(),
        },
    )?;
    c.hub.channels[2].pool = Pool::Tiers([5, 7]);
    let h = Hub::bind(c.prepare(None, None)?)?;
    assert_eq!(h.channels[2].target.maps().as_ref(), ["bhop_strvfe02"]);
    assert_eq!(h.worlds.len(), 1);
    assert_eq!(h.rotation.arena_loads(), 1);
    Ok(())
}

#[test]
fn live_arenas_survive_zero_cache_and_last_pin_releases() -> Result<()> {
    for mib in [0, 1] {
        let (_f, mut c) = fleet()?;
        c.hub.arena_cache_mb = mib;
        let h = Hub::bind(c.prepare(None, None)?)?;
        let world = &h.worlds[0].game.server;
        let name = &world.arena.name;
        let pin = h.rotation.warm(name).context("live weak reference")?;
        assert!(Arc::ptr_eq(&pin, &world.arena));
        let other = "bhop_aztec";
        let server = h.rotation.load_world(other, &h.channels[2].target, None)?;
        assert!(server.arena.bytes() < 1 << 20);
        let last = Arc::downgrade(&server.arena);
        drop(server);
        assert_eq!(last.upgrade().is_some(), mib != 0);
        let server = h.rotation.load_world(other, &h.channels[2].target, None)?;
        assert_eq!(h.rotation.arena_loads(), if mib == 0 { 3 } else { 2 });
        assert!(Arc::ptr_eq(&server.arena, &h.rotation.warm(other).unwrap()));
    }
    Ok(())
}

// The native preloader runs a separate, authenticated no-slot catalog
// exchange. Sockets that are handed an already loaded arena skip this path.
fn manifest(
    h: &mut Hub,
    info: carve_net::ServerInfo,
    prior: Option<&auth::Resume>,
    ticket: Option<&auth::Ticket>,
) -> Result<carve_net::Manifest> {
    let addr = h.local_addr()?;
    thread::scope(|s| {
        let task = s.spawn(move || {
            Remote::manifest_for(addr, "loader", info.identity, ticket, prior, || true)
        });
        let start = Instant::now();
        while !task.is_finished() {
            h.poll(Instant::now())?;
            ensure!(start.elapsed() < seconds(5), "catalog exchange timeout");
            thread::yield_now()
        }
        let (bound, manifest) = task.join().ok().context("manifest worker panicked")??;
        ensure!(
            bound.identity == info.identity && bound.map == info.map,
            "wrong manifest"
        );
        Ok(manifest)
    })
}

#[test]
fn preflight_uses_live_serial_and_resume_uses_only_previous_grant() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let owner = entitle(&f, 401)?;
    let cert = ticket(&issuer, 401, "loader")?;
    let mut h = Hub::bind(c.prepare(None, None)?)?;
    let mut user = connect_with(&mut h, 0, "loader", None, Some(&cert))?;
    let id = sid(&user)?;
    let home = user.info;
    h.room(id, "bhop_aztec", Instant::now())?;
    wait(&mut h, Instant::now(), |h| h.worlds.len() == 2)?;
    pump(&mut h, &mut user, 10, None)?;
    let offer = user.transition().context("Prepare")?;
    assert_eq!(offer.info.map.as_str(), "bhop_aztec");
    let lease = user.resume().unwrap().clone();
    let preview = lease.preflight(offer);
    assert!(manifest(&mut h, offer.info, None, Some(&cert)).is_err());
    assert!(manifest(&mut h, offer.info, Some(&lease), Some(&cert)).is_err());
    let mut stale = offer;
    stale.destination.serial += 1;
    assert!(
        manifest(
            &mut h,
            offer.info,
            Some(&lease.preflight(stale)),
            Some(&cert)
        )
        .is_err()
    );
    let data = manifest(&mut h, offer.info, Some(&preview), Some(&cert))?;
    assert_eq!(
        data.content,
        h.worlds[1].game.server.arena.map.collision.content
    );
    assert_eq!(h.population(), 1);
    assert_eq!(h.worlds[1].game.traffic.joined, 0);
    assert_eq!(h.locate(id).unwrap().0, 0);
    accept(&mut h, &mut user)?;
    assert_eq!(user.resume().unwrap().scene().unwrap().map, offer.info.map);
    assert!(manifest(&mut h, offer.info, Some(&preview), Some(&cert)).is_err());
    let actual = manifest(&mut h, offer.info, user.resume(), Some(&cert))?;
    assert_eq!(actual.content, data.content);
    user = relog(&mut h, &mut user, "loader", &cert)?;
    assert_eq!(h.locate(id).unwrap().0, 1);
    revoke(&mut h, &f, owner)?;
    assert!(manifest(&mut h, offer.info, user.resume(), Some(&cert)).is_err());
    let public = manifest(&mut h, home, user.resume(), Some(&cert))?;
    assert_ne!(public.content, data.content);
    assert_eq!(h.population(), 1);
    Ok(())
}

#[test]
fn scoped_catalog_can_prepare_before_promotion_and_bad_summary_recovers() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut h = Hub::bind(c.prepare(None, None)?)?;
    let mut user = connect(&mut h, 0, "loader", None)?;
    let (i, p) = h.locate(sid(&user)?).unwrap();
    let start = Instant::now();
    h.channels[0].planned = Some(RotationPlan {
        map: "bhop_eazy_v2".into(),
        due: start + seconds(60),
        ack: None,
        ready: None,
    });
    wait(&mut h, start, |h| h.worlds.len() == 2)?;
    pump(&mut h, &mut user, 10, None)?;
    let offer = user.transition().context("Prepare")?;
    let preview = user.resume().unwrap().preflight(offer);
    assert_eq!(h.worlds[1].state, Lifecycle::Preparing);
    let data = manifest(&mut h, offer.info, Some(&preview), None)?;
    assert_eq!(
        data.content,
        h.worlds[1].game.server.arena.map.collision.content
    );
    assert!(user.hub().is_some() && user.personal().is_some());
    h.dirty = false;
    h.summary_at = start + seconds(60);
    let state = &mut h.worlds[i].game.peers[p].as_mut().unwrap().state;
    for key in [Key::Hub, Key::Personal] {
        state.publish(key, Some(Arc::from([255])))?;
    }
    pump(&mut h, &mut user, 10, None)?;
    assert!(user.hub().is_none() && user.personal().is_none());
    assert_eq!(user.summary_errors(), 2);
    h.publish(Instant::now());
    pump(&mut h, &mut user, 10, None)?;
    assert!(user.hub().is_some() && user.personal().is_some());
    assert_eq!(user.summary_errors(), 2);
    assert_eq!(h.population(), 1);
    Ok(())
}

fn discovery(h: &mut Hub) -> Result<carve_net::ServerInfo> {
    let addr = h.local_addr()?;
    thread::scope(|s| {
        let reply = s.spawn(move || carve_net::query(addr, seconds(2)));
        while !reply.is_finished() {
            h.poll(Instant::now())?;
            thread::yield_now();
        }
        Ok(reply.join().unwrap()?.info)
    })
}

#[test]
fn discovery_uses_hub_capacity_even_when_public_population_exceeds_one_head() -> Result<()> {
    for gravity in [Gravity::Landing, Gravity::MostPopulated] {
        let (_f, mut c) = fleet()?;
        c.hub.gravity = gravity;
        c.hub.channels[0].capacity = 1;
        c.hub.channels[2].presence = Presence::AlwaysHot;
        c.hub.channels[2].capacity = 3;
        let mut h = Hub::bind(c.prepare(None, None)?)?;
        let landing = h.head(0).context("no landing")?;
        let expert = h.head(2).context("no expert")?;
        h.worlds[landing].game.server.join("first", false)?;
        h.worlds[expert].game.server.join("second", false)?;
        h.worlds[expert].game.server.join("third", false)?;
        let info = discovery(&mut h)?;
        assert_eq!((info.players, info.capacity), (3, 500));
        let target = match gravity {
            Gravity::Landing => landing,
            Gravity::MostPopulated => expert,
        };
        assert_eq!(info.map.as_str(), h.worlds[target].name());
        assert_eq!(h.worlds[landing].game.info().capacity, 1);
        assert_eq!(h.worlds[expert].game.info().capacity, 3);
    }
    Ok(())
}

#[test]
fn independent_heads_coalesce_sleep_and_recover() -> Result<()> {
    let (f, c) = fleet()?;
    let mut h = Hub::bind(c.prepare(None, None)?)?;
    let mut a = connect(&mut h, 0, "first", None)?;
    let mut b = connect(&mut h, 0, "second", None)?;
    let (x, y) = (sid(&a)?, sid(&b)?);
    let now = Instant::now();
    let panel = h.last_summary.as_ref().context("no summary")?;
    assert_eq!(panel.landing, 1);
    assert_eq!(panel.worlds.len(), 4);
    assert!(
        panel.worlds[1..]
            .iter()
            .all(|w| w.state == DirectoryState::Dormant && w.epoch == 0)
    );
    assert_ne!(panel.worlds[3].flags & flags::LOCKED, 0);
    assert!(h.navigate(x, Navigate::Channel(4), now).is_err());
    assert!(h.queue.is_empty() && h.channels[3].waiters.is_none());
    for id in [x, x, y] {
        h.navigate(id, Navigate::Channel(3), now)?;
    }
    assert_eq!(h.queue.len(), 1);
    assert_eq!(
        h.channels[2].waiters.as_deref(),
        Some([(x, h.attempt(x).unwrap()), (y, h.attempt(y).unwrap())].as_slice())
    );
    h.publish(now);
    assert_eq!(
        h.last_summary.as_ref().unwrap().worlds[2].state,
        DirectoryState::Preparing
    );
    assert_eq!(h.worlds[0].population(), 2);
    wait(&mut h, now, |h| h.head(2).is_some())?;
    accept(&mut h, &mut a)?;
    accept(&mut h, &mut b)?;
    let expert = h.head(2).unwrap();
    assert_eq!(h.worlds[expert].population(), 2);
    assert_eq!(h.rotation.arena_loads(), 2);
    for n in 0..9 {
        h.worlds[0].game.server.join(&format!("extra{n}"), false)?;
    }
    h.schedule(now)?;
    assert!(h.head(1).is_none() && h.job.is_none());
    let extra = h.worlds[0].game.server.join("twelfth", false)?;
    wait(&mut h, now, |h| h.head(1).is_some())?;
    let intermediate = h.channels[1].head;
    let original = h.channels[2].head;
    h.changelevel("beginner", "bhop_eazy_v2")?;
    wait(&mut h, now, |h| {
        matches!(h.channels[0].activation, Some((_, true)))
    })?;
    h.schedule(now + seconds(2))?;
    assert_eq!(h.worlds[h.head(0).unwrap()].name(), "bhop_eazy_v2");
    assert_eq!(h.channels[1].head, intermediate);
    assert_eq!(h.channels[2].head, original);
    assert!(
        h.worlds[expert]
            .game
            .peers
            .iter()
            .flatten()
            .all(|p| p.travel.is_none())
    );
    h.changelevel("expert", "bhop_aztec")?;
    wait(&mut h, now, |h| {
        matches!(h.channels[2].activation, Some((_, true)))
    })?;
    h.schedule(now + seconds(2))?;
    assert_eq!(h.channels[1].head, intermediate);
    assert_eq!(h.channels[2].cursor, 1);
    for (client, id) in [(&mut a, x), (&mut b, y)] {
        assert!(h.worlds[expert].game.server.lookup(id).is_some());
        client.disconnect();
    }
    wait_for_disconnects(&mut h, expert)?;
    h.worlds[0].game.server.leave(extra);
    h.schedule(now + seconds(4))?;
    let live = h.head(2).context("expert head")?;
    assert!(matches!(h.worlds[live].state, Lifecycle::Draining { .. }));
    h.schedule(now + GRACE + seconds(5))?;
    assert!(h.head(2).is_none() && h.head(1).is_none());
    assert_eq!(h.channels[2].cursor, 1);
    let db = rusqlite::Connection::open(f.0.join("hub.sqlite"))?;
    let start = Instant::now();
    while db.query_row(
        "SELECT COUNT(DISTINCT channel) FROM hub_commands WHERE outcome='applied'",
        [],
        |r| r.get::<_, i64>(0),
    )? != 2
    {
        h.schedule(Instant::now())?;
        ensure!(start.elapsed() < seconds(4), "durable ACK missing");
        thread::yield_now();
    }
    drop(h);
    let (_, mut resumed) = fleet()?;
    resumed.database = f.0.join("hub.sqlite");
    resumed.maps_dir = f.0.clone();
    resumed.hub.key_file = f.0.join("id.seed");
    let h = Hub::bind(resumed.prepare(None, None)?)?;
    assert_eq!(h.worlds.len(), 1);
    assert_eq!(h.worlds[0].name(), "bhop_eazy_v2");
    assert_eq!(h.channels[2].cursor, 1);
    assert_eq!(h.rotation.arena_loads(), 1);
    Ok(())
}
fn wait_for_disconnects(h: &mut Hub, i: usize) -> Result<()> {
    let start = Instant::now();
    while h.worlds[i].population() != 0 {
        h.poll(Instant::now())?;
        ensure!(start.elapsed() < seconds(2), "missing disconnect");
    }
    Ok(())
}

pub(super) fn staff(f: &Fixture, n: i64) -> Result<AccountId> {
    manage(
        f,
        Operation::Account(
            principal(n)?,
            Provision::Role(carve_db::admin::Role::Moderator),
        ),
    )?
    .context("provision staff")
}

fn open_room(h: &mut Hub, client: &mut Remote, cmd: &str) -> Result<usize> {
    let count = h.worlds.len();
    pump(h, client, 5, Some(cmd))?;
    wait(h, Instant::now(), |h| h.worlds.len() == count + 1)?;
    accept(h, client)?;
    let id = sid(client)?;
    let (j, _) = h.locate(id).context("room admission")?;
    assert_eq!(h.worlds[j].reservation.slot, Slot::Dynamic);
    assert_eq!(h.grants[&id].epoch, h.worlds[j].epoch());
    Ok(j)
}
fn relog(h: &mut Hub, r: &mut Remote, name: &str, ticket: &auth::Ticket) -> Result<Remote> {
    let old = sid(r)?;
    let next = connect_with(h, 0, name, r.resume(), Some(ticket))?;
    assert_eq!(old, sid(&next)?);
    assert!(r.superseded_by(&next));
    Ok(next)
}
fn revoke(h: &mut Hub, f: &Fixture, account: AccountId) -> Result<()> {
    manage(f, Operation::Revoke(account, "vip".into()))?;
    let start = Instant::now();
    loop {
        for w in &mut h.worlds {
            w.game.server.poll_storage()?;
        }
        if h.worlds.iter().all(|w| {
            !w.game
                .server
                .host
                .access()
                .unwrap()
                .claims(account, "vip", auth::now() as i64)
        }) {
            break;
        }
        ensure!(start.elapsed() < seconds(4), "claim still projected");
        thread::yield_now()
    }
    Ok(())
}

#[test]
fn duplicate_map_signed_routing_scoped_invitations_and_audience_isolation() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let owner = entitle(&f, 101)?;
    let admin = staff(&f, 102)?;
    let mut hub = Hub::bind(c.prepare(None, None)?)?;
    let a = ticket(&issuer, 101, "host")?;
    let b = ticket(&issuer, 102, "judge")?;
    let d = ticket(&issuer, 103, "friend")?;
    let mut host = connect_with(&mut hub, 0, "host", None, Some(&a))?;
    let mut judge = connect_with(&mut hub, 0, "judge", None, Some(&b))?;
    let x = sid(&host)?;
    let y = sid(&judge)?;
    assert_eq!(hub.viewer(x)?.account, owner);
    assert_eq!(hub.viewer(y)?.account, admin);
    assert!(
        hub.room(x, "bhop_2easy", Instant::now())
            .unwrap_err()
            .to_string()
            .contains("is live in Beginner")
    );
    assert!(hub.queue.is_empty());
    let vip = open_room(&mut hub, &mut host, "!room bhop_2easy private")?;
    let hidden = open_room(&mut hub, &mut judge, "!room staff bhop_2easy")?;
    assert_eq!(hub.rotation.arena_loads(), 1);
    let public = hub.head(0).unwrap();
    let private = hub.worlds[vip].epoch();
    let review = hub.worlds[hidden].epoch();
    for (i, cap) in [(public, 500), (vip, 8), (hidden, 4)] {
        let w = &hub.worlds[i];
        assert_eq!(w.game.server.capacity(), cap);
        assert!(Arc::ptr_eq(
            &w.game.server.arena,
            &hub.worlds[public].game.server.arena
        ));
        assert!(Arc::ptr_eq(&w.game.socket, &hub.socket));
        assert_eq!(w.game.server.host.scratch(), i == hidden);
    }
    // A public map match is deliberately last. Force the same index
    // change the scheduler makes after reclaiming an older generation.
    hub.worlds.swap(public, hidden);
    for i in hub.routes.values_mut() {
        if *i == public {
            *i = hidden;
        } else if *i == hidden {
            *i = public;
        }
    }
    let public = hub.head(0).unwrap();
    let hidden = hub.find(review).unwrap();
    let mut visitor = connect(&mut hub, public, "visitor", None)?;
    let mut friend = connect_with(&mut hub, public, "friend", None, Some(&d))?;
    let guest = sid(&visitor)?;
    let z = sid(&friend)?;
    assert_eq!(hub.locate(guest).unwrap().0, public);
    assert_eq!(hub.locate(z).unwrap().0, public);
    assert_eq!(hub.worlds[hidden].game.traffic.joined, 0);
    host = relog(&mut hub, &mut host, "host", &a)?;
    judge = relog(&mut hub, &mut judge, "judge", &b)?;
    assert_eq!(hub.locate(x).unwrap().0, vip);
    assert_eq!(hub.locate(y).unwrap().0, hidden);
    for id in [guest, z] {
        for nav in [
            Navigate::World(private),
            Navigate::World(review),
            Navigate::Watch(x),
            Navigate::Watch(y),
            Navigate::Join(x),
            Navigate::Join(y),
            Navigate::World(u32::MAX),
        ] {
            let err = hub.navigate(id, nav, Instant::now()).unwrap_err();
            assert_eq!(err.to_string(), "runner unavailable");
        }
    }
    for cmd in [
        format!("!spec #{x}"),
        format!("!follow #{y}"),
        "!spec judge".into(),
        "!follow host".into(),
    ] {
        pump(&mut hub, &mut visitor, 10, Some(&cmd))?;
        let (i, p) = hub.locate(guest).unwrap();
        assert!(
            hub.worlds[i]
                .game
                .server
                .session(p)
                .unwrap()
                .runner
                .notices()
                .any(|n| n.text.as_str() == "runner unavailable")
        );
        assert!(visitor.transition().is_none());
    }
    // A guest in the owner's party is still a guest. Party state must
    // not reveal the epoch or confer the authenticated Party gate.
    pump(
        &mut hub,
        &mut host,
        10,
        Some(&format!("!party invite #{guest}")),
    )?;
    pump(&mut hub, &mut visitor, 12, Some("!party accept"))?;
    pump(&mut hub, &mut visitor, 10, Some("!party follow"))?;
    assert_eq!(visitor.personal().unwrap().party[0].epoch, 0);
    assert!(visitor.transition().is_none());
    for r in [&mut visitor, &mut judge, &mut host] {
        pump(&mut hub, r, 14, None)?;
    }
    let shared = visitor.hub().unwrap();
    assert_eq!(shared.hidden_rooms, 1);
    assert_eq!(host.hub(), Some(shared));
    assert_eq!(judge.hub(), Some(shared));
    assert!(
        shared
            .worlds
            .iter()
            .all(|row| ![private, review].contains(&row.epoch))
    );
    assert!(visitor.personal().unwrap().private_worlds.is_empty());
    let host_panel = host.personal().unwrap();
    assert_eq!(host_panel.private_worlds.len(), 1);
    assert_ne!(host_panel.viewer_caps & world::CAN_CREATE_VIP, 0);
    let staff_panel = judge.personal().unwrap();
    assert_ne!(staff_panel.viewer_caps & world::IS_STAFF, 0);
    assert_eq!(staff_panel.private_worlds.len(), 2);
    assert!(
        staff_panel
            .private_worlds
            .iter()
            .any(|row| row.epoch == private && row.flags & flags::WATCH_ONLY != 0)
    );
    let before = hub.directory.public_encodes;
    hub.publish(Instant::now());
    hub.publish(Instant::now());
    assert_eq!(hub.directory.public_encodes, before);
    assert!(!hub.metrics().contains(&format!("generation=\"{review}\"")));
    assert_eq!(hub.public_population(), 2);
    let response = discovery(&mut hub)?;
    assert_eq!((response.players, response.capacity), (2, 500));
    assert_eq!(response.map, hub.worlds[public].game.info.map);
    hub.room(x, &format!("invite #{z}"), Instant::now())?;
    let invitation = hub.rooms.invitations[&z].0;
    assert_eq!(
        invitation.verify_room(hub.key.public(), auth::now(), z)?,
        private
    );
    assert!(
        hub.navigate(guest, Navigate::Invite(invitation), Instant::now())
            .is_err()
    );
    travel(&mut hub, &mut friend, Navigate::Invite(invitation))?;
    assert_eq!(hub.locate(z).unwrap().0, vip);
    pump(&mut hub, &mut judge, 10, Some(&format!("!spec #{x}")))?;
    accept(&mut hub, &mut judge)?;
    pump(&mut hub, &mut judge, 12, None)?;
    assert_eq!(judge.view().focus, Some(x));
    let (i, p) = hub.locate(y).unwrap();
    assert!(hub.worlds[i].game.server.session(p).unwrap().watch_only);
    pump(&mut hub, &mut judge, 6, Some("!r"))?;
    assert_ne!(
        hub.worlds[i].game.server.session(p).unwrap().runner.phase(),
        carve_plugins::Phase::Running
    );
    revoke(&mut hub, &f, owner)?;
    assert_eq!(hub.locate(x).unwrap().0, vip);
    let returned = relog(&mut hub, &mut host, "host", &a)?;
    assert_eq!(hub.locate(sid(&returned)?).unwrap().0, public);
    assert_eq!(hub.locate(z).unwrap().0, vip);
    assert_eq!(hub.rotation.arena_loads(), 1);
    println!(
        "duplicate map 3 worlds 1 Arena • visitor public • signed VIP and Scratch reentry • personal scopes isolated • Staff watch only • revoked owner public"
    );
    Ok(())
}

fn run_to_finish(h: &mut Hub, r: &mut Remote, forward: f32) -> Result<carve_db::Board> {
    let (i, p) = h.locate(sid(r)?).context("runner")?;
    let arena = h.worlds[i].game.server.arena.clone();
    pump(h, r, 6, Some("!r"))?;
    let mut running = false;
    for _ in 0..2500 {
        r.step(
            &arena.map,
            UserCmd {
                forward,
                ..Default::default()
            },
            None,
        )?;
        let t = Instant::now();
        h.worlds[i].next = t;
        h.step(t)?;
        r.poll(&arena.map)?;
        let runner = &h.worlds[i]
            .game
            .server
            .session(p)
            .context("departed")?
            .runner;
        match runner.phase() {
            carve_plugins::Phase::Running => running = true,
            carve_plugins::Phase::Invalid => anyhow::bail!("run invalid"),
            carve_plugins::Phase::Finished => {
                let board = runner.board();
                ensure!(running, "no timed start");
                h.worlds[i].game.server.flush_records()?;
                return Ok(board);
            }
            _ => {}
        }
    }
    anyhow::bail!("missing finish")
}

#[test]
fn signed_private_finish_public_proofs_rank_admission_and_scratch_restart() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let owner = entitle(&f, 201)?;
    let admin = staff(&f, 202)?;
    let mut hub = Hub::bind(c.prepare(None, None)?)?;
    let mut host = connect_with(
        &mut hub,
        0,
        "host",
        None,
        Some(&ticket(&issuer, 201, "host")?),
    )?;
    let x = sid(&host)?;
    assert!(
        hub.navigate(x, Navigate::Channel(4), Instant::now())
            .is_err()
    );
    let vip = open_room(&mut hub, &mut host, "!room bhop_2easy private")?;
    let board = run_to_finish(&mut hub, &mut host, 400.)?;
    let db = Sqlite::open(f.0.join("hub.sqlite"))?;
    let wr = db
        .best(board, None)?
        .context("missing official private WR")?;
    assert_eq!(wr.run.player, owner);
    let (run, splits, raw) = db.stored_inputs(wr.id)?;
    let proof = carve_plugins::cin::verify(&hub.worlds[0].game.server.arena.map, &raw)?;
    assert_eq!(run, proof.run);
    assert_eq!(splits, proof.splits);
    assert!(!db.replay(wr.id)?.is_empty());
    let mut second = connect_with(
        &mut hub,
        0,
        "second",
        None,
        Some(&ticket(&issuer, 203, "second")?),
    )?;
    let z = sid(&second)?;
    let other = hub.viewer(z)?.account;
    hub.room(x, &format!("invite #{z}"), Instant::now())?;
    pump(&mut hub, &mut second, 8, Some("!room accept"))?;
    accept(&mut hub, &mut second)?;
    assert_eq!(hub.locate(z).unwrap().0, vip);
    assert_eq!(run_to_finish(&mut hub, &mut second, 160.)?, board);
    let pb = db
        .rank(board, other)?
        .personal
        .context("missing second PB")?;
    assert_eq!(pb.0, 2);
    assert!(pb.1.run.elapsed_ns > run.elapsed_ns);
    let mut reviewer = connect_with(
        &mut hub,
        0,
        "reviewer",
        None,
        Some(&ticket(&issuer, 202, "reviewer")?),
    )?;
    let hidden = open_room(&mut hub, &mut reviewer, "!room staff bhop_2easy")?;
    let current = db.zones(board.map)?;
    for _ in 0..3 {
        pump(&mut hub, &mut reviewer, 8, Some("!r"))?;
        let w = &mut hub.worlds[hidden].game.server;
        assert!(w.host.scratch() && w.host.storage().writer().is_none());
        assert!(w.host.storage().submit(run, &splits, None).is_err());
        assert!(w.host.storage().replace_zones(board.map, &[]).is_err());
    }
    assert_eq!(run_to_finish(&mut hub, &mut reviewer, 400.)?, board);
    assert_eq!(db.zones(board.map)?, current);
    assert!(db.best(board, Some(admin))?.is_none());
    assert_eq!(db.rank(board, owner)?.total, 2);
    let start = Instant::now();
    loop {
        for w in &mut hub.worlds {
            w.game.server.poll_storage()?;
        }
        if hub.worlds[0].game.server.host.standing(owner).is_some() {
            break;
        }
        ensure!(start.elapsed() < seconds(4), "no standing");
        thread::yield_now()
    }
    hub.navigate(x, Navigate::Channel(4), Instant::now())?;
    assert_eq!(hub.queue.len(), 1);
    assert_eq!(hub.queue[0].target.id, 4);
    println!(
        "signed private completion WR={}ns • retained CIN + ghost • second PB={}ns • Scratch finishes=1 official saves=0 • Top 500 admission from completion",
        run.elapsed_ns, pb.1.run.elapsed_ns
    );
    Ok(())
}

#[test]
fn revocation_aborts_at_both_commit_boundaries() -> Result<()> {
    aborted_transfer(false)
}

#[test]
fn fresh_attempt_aborts_at_both_commit_boundaries() -> Result<()> {
    aborted_transfer(true)
}

fn aborted_transfer(restart: bool) -> Result<()> {
    for enter in [false, true] {
        let (f, mut c) = fleet()?;
        let issuer = auth::Issuer::generate()?;
        c.auth.issuer = issuer.public_key();
        let owner = entitle(&f, 301)?;
        c.hub.channels[2].access.play = Gate::Claim("vip".into());
        let mut h = Hub::bind(c.prepare(None, None)?)?;
        let mut r = connect_with(
            &mut h,
            0,
            "voter",
            None,
            Some(&ticket(&issuer, 301, "voter")?),
        )?;
        let id = sid(&r)?;
        let original = r.audio_session();
        r.navigate(Navigate::Channel(3))?;
        pump(&mut h, &mut r, 8, None)?;
        wait(&mut h, Instant::now(), |h| h.head(2).is_some())?;
        pump(&mut h, &mut r, 12, None)?;
        let offer = r.transition().context("missing prepare")?;
        let interrupt = |hub: &mut Hub| -> Result<()> {
            if restart {
                let (i, p) = hub.locate(id).context("runner")?;
                let before = hub.attempt(id).context("old attempt")?;
                hub.worlds[i].game.server.command(p, "!r")?;
                assert_ne!(before, hub.attempt(id).context("new attempt")?);
                Ok(())
            } else {
                revoke(hub, &f, owner)
            }
        };
        if !enter {
            interrupt(&mut h)?;
        }
        r.prepared(world::Prepared {
            destination: offer.destination,
            ready: true,
        })?;
        pump(&mut h, &mut r, 10, None)?;
        let dest = h.head(2).unwrap();
        if enter {
            let commit = r.transition().context("missing commit")?;
            assert_eq!(commit.phase, Phase::Commit);
            interrupt(&mut h)?;
            let arena = h.worlds[dest].game.server.arena.clone();
            let start = Instant::now();
            while r.transition().is_some() {
                assert!(!r.poll_commit(&arena.map, commit)?);
                h.poll(Instant::now())?;
                h.transfers(Instant::now());
                ensure!(start.elapsed() < seconds(2), "missing Stay");
            }
        }
        assert!(r.transition().is_none());
        pump(&mut h, &mut r, 10, None)?;
        assert_eq!(h.locate(id).unwrap().0, 0);
        assert_eq!(h.worlds[dest].population(), 0);
        assert_eq!(r.audio_session(), original);
        assert_eq!(h.traffic().transfers, 0);
    }
    Ok(())
}

#[test]
fn timed_claim_is_checked_at_admission_without_disrupting_an_attempt() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let owner = entitle(&f, 275)?;
    let access = Access {
        play: Gate::Claim("veteran".into()),
        watch: Gate::Claim("veteran".into()),
    };
    c.hub.channels[2].access = access;
    let end = auth::now() as i64 + 300;
    manage(&f, Operation::Entitle(owner, "veteran".into(), Some(end)))?;
    let mut h = Hub::bind(c.prepare(None, None)?)?;
    let mut user = connect_with(
        &mut h,
        0,
        "veteran",
        None,
        Some(&ticket(&issuer, 275, "veteran")?),
    )?;
    let guest = connect(&mut h, 0, "guest", None)?;
    let x = sid(&user)?;
    let target = &h.channels[2].target;
    let v = h.viewer(x)?;
    assert!(h.policy(target, None).authorize(v, Action::Play));
    assert!(h.policy(target, None).authorize(v, Action::Spectate));
    let snapshot = h.worlds[0]
        .game
        .server
        .host
        .access()
        .context("missing policy")?;
    assert!(snapshot.claims(owner, "veteran", end - 1));
    assert!(!snapshot.claims(owner, "veteran", end));
    let now = Instant::now();
    assert!(h.navigate(sid(&guest)?, Navigate::Channel(3), now).is_err());
    assert!(h.queue.is_empty());
    let i = open_room(&mut h, &mut user, "!room bhop_2easy private")?;
    let arena = h.worlds[i].game.server.arena.clone();
    for _ in 0..50 {
        user.step(
            &arena.map,
            UserCmd {
                forward: 400.,
                ..Default::default()
            },
            None,
        )?;
        let t = Instant::now();
        h.worlds[i].next = t;
        h.step(t)?;
        user.poll(&arena.map)?;
    }
    let (_, slot) = h.locate(x).unwrap();
    assert!(
        h.worlds[i]
            .game
            .server
            .session(slot)
            .unwrap()
            .protected_run()
    );
    manage(&f, Operation::Entitle(owner, "vip".into(), Some(1)))?;
    let start = Instant::now();
    while h.viewer(x)?.vip() {
        h.worlds[i].game.server.poll_storage()?;
        ensure!(
            start.elapsed() < seconds(5),
            "expired claim still projected"
        );
        thread::yield_now()
    }
    assert!(
        h.worlds[i]
            .game
            .server
            .session(slot)
            .unwrap()
            .protected_run()
    );
    assert!(!h.authorize(h.viewer(x)?, &h.worlds[i], Action::Play));
    assert!(h.room(x, "map bhop_aztec", now + seconds(121)).is_err());
    assert_eq!(h.locate(x), Some((i, slot)));
    Ok(())
}

#[test]
fn quorum_coalesces_distinct_pledges_and_votes_stay_dynamic() -> Result<()> {
    let (_f, mut c) = fleet()?;
    let mut group = c.hub.channels[1].clone();
    group.id = 14;
    group.slug = "group".into();
    group.capacity = 4;
    group.presence = Presence::Ephemeral {
        lease: 600,
        spawn: SpawnPolicy::Quorum(2),
    };
    c.hub.templates.insert(group.slug.clone(), group);
    let mut h = Hub::bind(c.prepare(None, None)?)?;
    let mut a = connect(&mut h, 0, "Alpha", None)?;
    let mut b = connect(&mut h, 0, "Beta", None)?;
    let (x, y) = (sid(&a)?, sid(&b)?);
    let now = Instant::now();
    for _ in 0..3 {
        h.enqueue(x, "bhop_lego2", now)?;
        assert!(h.queue.is_empty());
    }
    h.enqueue(y, "bhop_lego2", now)?;
    assert_eq!(h.queue.len(), 1);
    assert_eq!(h.queue[0].priority(), 3);
    assert!(h.enqueue(y, "bhop_lego2", now).is_err());
    wait(&mut h, now, |h| h.worlds.len() == 2)?;
    accept(&mut h, &mut a)?;
    accept(&mut h, &mut b)?;
    let first = h.locate(x).unwrap().0;
    let lease = h.worlds[first].state;
    for id in [x, y] {
        let (j, p) = h.locate(id).unwrap();
        assert_eq!(j, first);
        h.worlds[j].game.server.command(p, "!rtv")?;
    }
    wait(&mut h, Instant::now(), |h| h.worlds.len() == 3)?;
    assert_eq!(h.worlds[2].name(), "bhop_octagon");
    assert_eq!(h.worlds[2].state, lease);
    assert!(h.reservations().all(|r| r.slot != Slot::Tail));
    assert_eq!(h.worlds[0].name(), "bhop_2easy");
    accept(&mut h, &mut a)?;
    accept(&mut h, &mut b)?;
    assert_eq!(h.worlds[2].population(), 2);
    Ok(())
}

#[test]
fn staff_event_requires_roster_and_locked_maps_refuse_votes() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let manager = staff(&f, 441)?;
    let runner =
        manage(&f, Operation::Account(principal(442)?, Provision::Reserve))?.context("reserve")?;
    let mut event = c.hub.channels[1].clone();
    event.slug = "final".into();
    event.id = 15;
    event.presence = Presence::Ephemeral {
        lease: 1800,
        spawn: SpawnPolicy::Event,
    };
    event.access = Access {
        play: Gate::Roster,
        watch: Gate::Roster,
    };
    event.listing = Listing::Unlisted;
    event.pool = Pool::Fixed("bhop_2easy".into());
    event.roster = vec![manager.0, runner.0];
    event.control = Control::Locked;
    c.hub.templates.insert(event.slug.clone(), event);
    let mut h = Hub::bind(c.prepare(None, None)?)?;
    let mut a = connect_with(
        &mut h,
        0,
        "organizer",
        None,
        Some(&ticket(&issuer, 441, "organizer")?),
    )?;
    let mut b = connect_with(
        &mut h,
        0,
        "entrant",
        None,
        Some(&ticket(&issuer, 442, "entrant")?),
    )?;
    let guest = connect(&mut h, 0, "outsider", None)?;
    let outsider = sid(&guest)?;
    assert!(
        h.room(sid(&b)?, "event bhop_2easy", Instant::now())
            .is_err()
    );
    let event = open_room(&mut h, &mut a, "!room event bhop_2easy")?;
    let epoch = h.worlds[event].epoch();
    assert_eq!(h.rotation.arena_loads(), 1);
    assert!(
        h.navigate(outsider, Navigate::World(epoch), Instant::now())
            .is_err()
    );
    assert!(
        h.navigate(outsider, Navigate::Watch(sid(&a)?), Instant::now())
            .is_err()
    );
    h.navigate(sid(&b)?, Navigate::World(epoch), Instant::now())?;
    accept(&mut h, &mut b)?;
    let (i, p) = h.locate(sid(&b)?).unwrap();
    assert_eq!(i, event);
    let why = h.worlds[i].game.server.command(p, "!rtv").unwrap_err();
    assert_eq!(why.to_string(), "Voting is closed in this world");
    assert!(h.worlds[i].game.server.host.requested_change().is_none());
    assert!(h.room(sid(&a)?, "map bhop_aztec", Instant::now()).is_err());
    Ok(())
}

#[test]
fn rapid_rooms_do_not_borrow_heads_or_delay_a_rotation() -> Result<()> {
    let (f, mut c) = fleet()?;
    c.hub.tail_reserve = 1;
    c.hub.max_worlds = 9;
    c.hub.cold_loads_per_min = 2;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    for n in 10..15 {
        entitle(&f, n)?;
    }
    staff(&f, 15)?;
    let mut hub = Hub::bind(c.prepare(None, None)?)?;
    let mut clients = Vec::new();
    let mut ids = Vec::new();
    for n in 10..=15 {
        let name = format!("runner{n}");
        let client = connect_with(&mut hub, 0, &name, None, Some(&ticket(&issuer, n, &name)?))?;
        ids.push(sid(&client)?);
        clients.push(client);
    }
    let now = Instant::now();
    for (n, map) in ["bhop_aztec", "bhop_octagon"].iter().enumerate() {
        hub.room(ids[n], map, now)?;
        assert!(hub.room(ids[n], "bhop_2easy private", now).is_err());
    }
    assert!(
        hub.room(ids[2], "bhop_lego2", now)
            .unwrap_err()
            .to_string()
            .contains("cold map budget")
    );
    hub.room(ids[2], "bhop_2easy private", now)?;
    hub.room(ids[5], "staff bhop_2easy", now)?;
    assert!(hub.room(ids[3], "bhop_2easy private", now).is_err());
    assert!(hub.room(ids[4], "unknown", now).is_err());
    hub.navigate(ids[4], Navigate::Channel(3), now)?;
    hub.channels[0].planned = Some(RotationPlan {
        map: "bhop_eazy_v2".into(),
        ack: None,
        due: now + seconds(1),
        ready: None,
    });
    hub.rotate(0, now)?;
    assert_eq!(
        hub.queue.iter().map(Load::priority).collect::<Vec<_>>(),
        [0, 1, 4, 4, 4, 5]
    );
    assert_eq!(
        hub.reservations()
            .filter(|r| r.slot == Slot::Dynamic)
            .count(),
        4
    );
    let begun = Instant::now();
    wait(&mut hub, now, |h| {
        h.channels[0]
            .planned
            .as_ref()
            .and_then(|p| p.ready)
            .is_some()
    })?;
    assert!(begun.elapsed() < seconds(1));
    hub.schedule(now + seconds(1))?;
    assert_eq!(hub.worlds[hub.head(0).unwrap()].name(), "bhop_eazy_v2");
    wait(&mut hub, now + seconds(1), |h| {
        h.queue.is_empty() && h.job.is_none()
    })?;
    assert_eq!(
        hub.reservations()
            .filter(|r| r.slot == Slot::Dynamic)
            .count(),
        4
    );
    assert!(hub.reservations().all(|r| r.estimated_bytes > 0));
    assert!(hub.reservations().count() <= hub.config().max_worlds);
    assert_eq!(hub.worlds[hub.head(2).unwrap()].name(), "bhop_strvfe02");
    assert_eq!(
        hub.worlds
            .iter()
            .filter(|w| w.target.presence.spawn() == Some(SpawnPolicy::Vip))
            .count(),
        3
    );
    assert_eq!(hub.rotation.arena_loads(), 5);
    println!(
        "6 requests in priority order • 2 cold room reads • warm bypass • 4/4 dynamic • rotation at first countdown"
    );
    Ok(())
}

#[test]
fn pending_rotation_waits_out_retirement_and_stale_preload_frees_reserve() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut h = Hub::bind(c.prepare(None, None)?)?;
    let start = Instant::now();
    let t = h.channels[2].target.clone();
    let old = h.reserve(t, "bhop_aztec".into(), Purpose::Wake(2), None)?;
    let (release, locked) = std::sync::mpsc::sync_channel(0);
    h.retire(old.reservation, move || {
        let _ = locked.recv();
    })?;
    h.changelevel("expert", "bhop_aztec")?;
    wait(&mut h, start, |h| h.channels[2].planned.is_some())?;
    for _ in 0..10 {
        h.schedule(start)?;
        assert_eq!(h.reservations().count(), 2);
        assert!(h.head(2).is_none());
    }
    release.send(())?;
    wait(&mut h, start, |h| {
        matches!(h.channels[2].activation, Some((_, true)))
    })?;
    h.schedule(start + seconds(2))?;
    assert_eq!(h.worlds[h.head(2).unwrap()].name(), "bhop_aztec");

    // A competing operator closed the command before Activate. The
    // unreferenced preloader must be reclaimed, even with no later requests.
    let now = start + seconds(3);
    h.channels[0].planned = Some(RotationPlan {
        map: "bhop_eazy_v2".into(),
        due: now,
        ack: Some(i64::MAX),
        ready: None,
    });
    h.schedule(now)?;
    wait(&mut h, now, |h| {
        h.channels[0].planned.is_none() && h.retiring.is_empty()
    })?;
    assert_eq!(h.worlds[h.head(0).unwrap()].name(), "bhop_2easy");
    assert!(h.reservations().all(|r| r.slot != Slot::Tail));
    Ok(())
}

#[test]
fn room_lease_lasts_through_worker_teardown() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let owner = entitle(&f, 333)?;
    let mut h = Hub::bind(c.prepare(None, None)?)?;
    let client = connect_with(
        &mut h,
        0,
        "host",
        None,
        Some(&ticket(&issuer, 333, "host")?),
    )?;
    let id = sid(&client)?;
    let start = Instant::now();
    h.room(id, "bhop_2easy private", start)?;
    let reservation = h.queue.pop_front().unwrap().reservation;
    assert_eq!(reservation.owner, Some(owner));
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    h.retire(reservation, move || {
        let _ = rx.recv();
    })?;
    let later = start + seconds(121);
    for _ in 0..50 {
        assert!(h.room(id, "bhop_2easy private", later).is_err());
        assert_eq!(h.reservations().count(), 2);
    }
    tx.send(())?;
    wait(&mut h, start, |h| h.retiring.is_empty())?;
    assert!(
        h.room(id, "bhop_2easy private", start + seconds(30))
            .is_err()
    );
    h.room(id, "bhop_2easy private", later)?;
    assert_eq!(h.reservations().count(), 2);
    Ok(())
}

#[test]
fn certified_room_change_close_and_slow_map_evacuation() -> Result<()> {
    for slow in [false, true] {
        let (f, mut c) = fleet()?;
        let issuer = auth::Issuer::generate()?;
        c.auth.issuer = issuer.public_key();
        c.hub.overrun_limit = 2;
        entitle(&f, 444)?;
        let mut h = Hub::bind(c.prepare(None, None)?)?;
        let mut r = connect_with(
            &mut h,
            0,
            "host",
            None,
            Some(&ticket(&issuer, 444, "host")?),
        )?;
        let id = sid(&r)?;
        let route = r.audio_session();
        let initial = open_room(&mut h, &mut r, "!room bhop_2easy private")?;
        let now = Instant::now();
        if slow {
            h.worlds[initial].game.planted_delay = Duration::from_millis(12);
            let start = Instant::now();
            while !h.worlds[initial].evacuating {
                h.step(Instant::now())?;
                ensure!(start.elapsed() < seconds(1), "slow map still running");
            }
            h.worlds[initial].game.planted_delay = Duration::ZERO;
            assert!(matches!(
                h.worlds[initial].state,
                Lifecycle::Overtime { .. }
            ));
        } else {
            assert!(
                h.room(id, "map bhop_aztec", now)
                    .unwrap_err()
                    .to_string()
                    .contains("cooldown")
            );
            let t = now + seconds(61);
            h.room(id, "map bhop_aztec", t)?;
            assert!(h.room(id, "map bhop_lego2", t).is_err());
            wait(&mut h, t, |h| h.worlds.len() == 3)?;
            accept(&mut h, &mut r)?;
            let second = h.locate(id).unwrap().0;
            assert_eq!(h.worlds[second].name(), "bhop_aztec");
            assert_eq!(h.worlds[second].game.server.capacity(), 8);
            assert!(
                h.worlds[second]
                    .game
                    .server
                    .command(0, "!zone start 1")
                    .is_err()
            );
            assert_eq!(
                h.worlds[second].game.server.host.physics(),
                h.worlds[0].game.server.host.physics()
            );
            assert_eq!(h.worlds[initial].population(), 0);
            h.room(id, "close", t)?;
        }
        accept(&mut h, &mut r)?;
        assert_eq!(r.audio_session(), route);
        assert_eq!(h.locate(id).unwrap().0, h.head(0).unwrap());
        assert_eq!(h.population(), 1);
    }
    Ok(())
}

#[test]
fn tail_saturation_announces_extension_preserves_running_and_closes_new_starts() -> Result<()> {
    let (_f, mut c) = fleet()?;
    c.hub.channels[1].presence = Presence::AlwaysHot;
    c.hub.tail_reserve = 1;
    c.hub.overtime_seconds = 180;
    let mut h = Hub::bind(c.prepare(None, None)?)?;
    let mut athlete = connect(&mut h, 0, "athlete", None)?;
    let mut observer = connect(&mut h, 0, "observer", None)?;
    let mut afk = connect(&mut h, 0, "idle watcher", None)?;
    let z = sid(&afk)?;
    let x = sid(&athlete)?;
    let y = sid(&observer)?;
    let peer = h.worlds[1].game.server.join("witness", false)?;
    let arena = h.worlds[0].game.server.arena.clone();
    for _ in 0..50 {
        athlete.step(
            &arena.map,
            UserCmd {
                forward: 400.,
                ..Default::default()
            },
            None,
        )?;
        let t = Instant::now();
        h.worlds[0].next = t;
        h.step(t)?;
        athlete.poll(&arena.map)?;
    }
    let (_, slot) = h.locate(x).unwrap();
    assert!(
        h.worlds[0]
            .game
            .server
            .session(slot)
            .unwrap()
            .protected_run()
    );
    pump(&mut h, &mut observer, 8, Some(&format!("!spec #{x}")))?;
    assert_eq!(observer.view().focus, Some(x));
    pump(&mut h, &mut afk, 8, Some(&format!("!spec #{x}")))?;
    assert_eq!(afk.view().focus, Some(x));
    let now = Instant::now();
    h.channels[0].planned = Some(RotationPlan {
        map: "bhop_eazy_v2".into(),
        ack: None,
        due: now,
        ready: None,
    });
    wait(&mut h, now, |h| h.head(0) != Some(0))?;
    assert!(matches!(h.worlds[0].state, Lifecycle::Overtime { .. }));
    assert!(
        h.worlds[0].game.peers[slot]
            .as_ref()
            .unwrap()
            .travel
            .is_none()
    );
    accept(&mut h, &mut observer)?;
    assert_eq!(h.locate(y).unwrap().0, h.head(0).unwrap());
    let idle = h.locate(z).context("AFK spectator")?.1;
    let away = seconds(h.config().afk_seconds + 1);
    let idle_peer = h.worlds[0].game.peers[idle].as_mut().unwrap();
    assert!(idle_peer.travel.is_some());
    idle_peer.last_active = now.checked_sub(away).context("clock")?;
    h.housekeeping = now;
    h.schedule(now)?;
    assert!(h.locate(z).is_none());
    assert_eq!(h.worlds[0].population(), 1);
    let when = now + seconds(1);
    h.channels[1].planned = Some(RotationPlan {
        map: "bhop_octagon".into(),
        ack: None,
        due: when,
        ready: None,
    });
    h.schedule(when)?;
    assert!(h.channels[1].planned.as_ref().unwrap().due > when);
    assert!(
        h.worlds[1]
            .game
            .server
            .session(peer)
            .unwrap()
            .runner
            .notices()
            .any(|n| n.text.as_str() == "Rotation delayed — protecting active runs")
    );
    assert!(h.job.is_none() && h.queue.is_empty());
    assert_eq!(h.locate(x), Some((0, slot)));
    assert!(
        h.worlds[0]
            .game
            .server
            .session(slot)
            .unwrap()
            .protected_run()
    );
    assert!(
        h.navigate(y, Navigate::World(h.worlds[0].epoch()), when)
            .is_err()
    );
    h.schedule(now + GRACE + seconds(1))?;
    assert!(
        h.worlds[0]
            .game
            .server
            .session(slot)
            .unwrap()
            .protected_run()
    );
    pump(&mut h, &mut athlete, 8, Some("!r"))?;
    for _ in 0..40 {
        athlete.step(
            &arena.map,
            UserCmd {
                forward: 400.,
                ..Default::default()
            },
            None,
        )?;
        let t = Instant::now();
        h.worlds[0].next = t;
        h.step(t)?;
        athlete.poll(&arena.map)?;
    }
    assert_eq!(
        h.worlds[0]
            .game
            .server
            .session(slot)
            .unwrap()
            .runner
            .phase(),
        carve_plugins::Phase::Practice
    );
    let limit = now + seconds(h.config().overtime_seconds);
    h.schedule(limit)?;
    assert!(h.worlds[0].evacuating);
    assert!(h.locate(x).is_some());
    let expired = h.worlds[0].epoch();
    h.schedule(limit + GRACE)?;
    assert!(h.locate(x).is_none());
    // The other channel is waiting for this slot. Once the unresponsive
    // session expires, the old tail can be reclaimed without waiting again.
    assert!(h.find(expired).is_none());
    println!(
        "reserved tail occupied • rotation announced and extended • spectator moved • 0 protected kicks • new timed start refused at grace"
    );
    Ok(())
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh, disposable PostgreSQL 18 only"]
fn pg_private_wr_and_crash_with_two_activated_heads() -> Result<()> {
    use carve_db::{
        FileBlobStore, StorageService,
        archive::{Media, MediaId, Request},
    };
    let scratch = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch")
        .canonicalize()?;
    let root = PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    ensure!(
        root.parent() == Some(&scratch)
            && root.join("data/postmaster.pid").is_file()
            && dsn
                == format!(
                    "host={} dbname=postgres user={}",
                    root.display(),
                    std::env::var("PGUSER")?
                ),
        "private test cluster required"
    );
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    let configure = |c: &mut ServerConfig| {
        c.maps_dir = f.0.clone();
        c.database = f.0.join("hub.sqlite");
        c.hub.key_file = f.0.join("id.seed");
        c.auth.issuer = issuer.public_key();
        c.postgres_env = Some("CARVE_TEST_POSTGRES".into());
        c.blob_dir = Some(root.join("blobs"));
        c.hub.channels[2].presence = Presence::AlwaysHot;
    };
    configure(&mut c);
    let primary =
        StorageService::postgres(&dsn, FileBlobStore::new(root.join("blobs")), &c.mapcycle)?;
    let source = ledger::Source::Postgres(dsn.clone());
    let owner = authority::manage(
        source.clone(),
        Operation::Account(principal(511)?, Provision::Reserve),
    )?
    .context("reserve")?;
    authority::manage(
        source.clone(),
        Operation::Entitle(owner, "vip".into(), None),
    )?;
    let mut origin = Sqlite::open(&c.database)?;
    let mut first = primary.world(&c.mapcycle[0], 42)?;
    let original = origin.map(&c.mapcycle[0], 42)?;
    let local = first.map(&c.mapcycle[0], 42)?;
    first.replace_zones(local, &origin.zones(original)?)?;
    primary.observe_drained(|| Ok(()))?;
    let mut h = Hub::bind(c.prepare(None, None)?)?;
    let mut client = connect_with(
        &mut h,
        0,
        "host",
        None,
        Some(&ticket(&issuer, 511, "host")?),
    )?;
    let vip = open_room(&mut h, &mut client, "!room bhop_2easy private")?;
    let board = run_to_finish(&mut h, &mut client, 400.)?;
    let start = Instant::now();
    let record = loop {
        first.poll()?;
        if let Some(record) = first.best(board, None)? {
            break record;
        }
        ensure!(
            start.elapsed() < seconds(4),
            "missing public WR on second service"
        );
        thread::yield_now()
    };
    assert_eq!(record.run.player, owner);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    first.request_media(Request {
        id: MediaId::Record(record.id),
        done: Box::new(move |result| {
            let _ = tx.send(result);
        }),
    })?;
    let Media::Record {
        record,
        splits,
        ghost,
        inputs,
    } = rx.recv_timeout(seconds(5))??
    else {
        anyhow::bail!("wrong proof media");
    };
    let w = &h.worlds[vip].game.server;
    let rules = w.host.competition().rules().context("signed rules")?;
    let expected = rules.expected(record.run.board)?;
    let attempt = carve_db::Submission {
        ticket: Default::default(),
        expected_course: expected.course_sha256,
        verifier: None,
        retention: rules.proof().retention(),
        run: record.run,
        splits: splits.into(),
        inputs: Some(inputs.context("missing proof")?.to_vec()),
        replay: Some(ghost.to_vec()),
    };
    carve_plugins::cin::verify_submission(&w.arena.map, rules, expected, &attempt)?;
    assert!(!ghost.is_empty());
    let now = Instant::now();
    h.changelevel("beginner", "bhop_eazy_v2")?;
    h.changelevel("expert", "bhop_aztec")?;
    wait(&mut h, now, |h| {
        [0, 2]
            .into_iter()
            .all(|i| matches!(h.channels[i].activation, Some((_, true))))
    })?;
    assert_eq!(h.worlds[h.head(0).unwrap()].name(), "bhop_2easy");
    assert_eq!(h.worlds[h.head(2).unwrap()].name(), "bhop_strvfe02");
    drop(h);
    let (_, mut cold) = fleet()?;
    configure(&mut cold);
    let mut h = Hub::bind(cold.prepare(None, None)?)?;
    assert_eq!(h.worlds.len(), 2);
    assert_eq!(h.worlds[h.head(0).unwrap()].name(), "bhop_eazy_v2");
    assert_eq!(h.worlds[h.head(2).unwrap()].name(), "bhop_aztec");
    wait(&mut h, Instant::now(), |h| {
        [0, 2].into_iter().all(|i| h.channels[i].finished_seq > 0)
    })?;
    assert_eq!(h.rotation.arena_loads(), 2);
    authority::manage(source, Operation::Revoke(owner, "vip".into()))?;
    let start = Instant::now();
    loop {
        first.poll()?;
        if !first
            .access()
            .unwrap()
            .claims(owner, "vip", auth::now() as i64)
        {
            break;
        }
        ensure!(start.elapsed() < seconds(4), "cross-service revoke");
        thread::yield_now();
    }
    println!(
        "PostgreSQL verified private WR and replay across services • activation before crash • 2 recovered heads • claim revoked"
    );
    Ok(())
}

#[test]
fn overlay_certified_maps_and_narrower_private_room_scopes() -> Result<()> {
    for scope in ["solo", "party", "invite"] {
        let (f, mut c) = fleet()?;
        let issuer = auth::Issuer::generate()?;
        c.auth.issuer = issuer.public_key();
        entitle(&f, 900)?;
        let mut h = Hub::bind(c.prepare(None, None)?)?;
        let mut host = connect_with(
            &mut h,
            0,
            "host",
            None,
            Some(&ticket(&issuer, 900, "host")?),
        )?;
        let mut friend = connect_with(
            &mut h,
            0,
            "guest",
            None,
            Some(&ticket(&issuer, 901, "guest")?),
        )?;
        pump(&mut h, &mut host, 12, Some("!roommaps lgo2"))?;
        let sheet = host.sheet().context("missing certified map sheet")?;
        assert_eq!(sheet.kind, carve_net::menu::Kind::RoomMaps);
        assert!(sheet.maps.iter().any(|m| m.as_str() == "bhop_lego2"));
        let x = sid(&host)?;
        let y = sid(&friend)?;
        let i = open_room(
            &mut h,
            &mut host,
            &format!("!room bhop_lego2 private {scope}"),
        )?;
        let address = h.worlds[i].epoch();
        let other = h.viewer(y)?;
        assert!(!h.authorize(other, &h.worlds[i], Action::Play));
        let invite = h.room(x, &format!("invite #{y}"), Instant::now());
        assert_eq!(invite.is_ok(), scope != "solo");
        if scope != "solo" {
            pump(&mut h, &mut friend, 8, Some("!room accept"))?;
            accept(&mut h, &mut friend)?;
            assert_eq!(h.grants[&y].epoch, address);
        }
        let access = &h.worlds[i].target.access;
        for gate in [&access.play, &access.watch] {
            assert_eq!(
                matches!(gate,Gate::Any(v) if v.contains(&Gate::Party)),
                scope == "party"
            );
        }
    }
    Ok(())
}
