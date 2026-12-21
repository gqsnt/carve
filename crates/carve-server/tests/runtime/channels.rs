//! Exercise the demo pool with additional lazy and role-restricted channels.
use super::*;
mod browse;
mod lobby;
use carve_db::{
    MediaReader,
    admin::Role,
    authority::{self, Operation, Provision},
    hub as ledger,
};
use carve_net::world::{DirectoryState, flags};
use carve_server::runtime::{Access, AccessGate, Control, Gravity, Listing, Pool, Presence};
#[cfg(feature = "postgres")]
use std::path::PathBuf;
use std::sync::Arc;

pub(super) fn fleet() -> Result<(Fixture, ServerConfig)> {
    let mut c: ServerConfig = toml::from_str(include_str!("../../../../config/bhop-eu.toml"))?;
    c.mapcycle
        .extend(["bhop_strvfe02".into(), "bhop_aztec".into()]);
    c.hub.channels[1].presence = Presence::Above(12);
    c.hub.channels[1].capacity = 160;
    let mut extra = c.hub.channels[1].clone();
    extra.presence = Presence::Lazy;
    extra.id = 3;
    extra.slug = "expert".into();
    extra.label = "Expert".into();
    extra.capacity = 128;
    extra.lease_offset = 0;
    extra.pool = Pool::NamedCycle(c.mapcycle[4..].to_vec());
    c.hub.channels.push(extra.clone());
    extra.id = 4;
    extra.slug = "staff".into();
    extra.label = "Staff".into();
    extra.capacity = 8;
    extra.pool = Pool::Fixed("bhop_aztec".to_string());
    extra.access = restricted(Role::Moderator, Role::Moderator);
    c.hub.channels.push(extra);
    c.hub.max_worlds = 8;
    c.hub.tail_reserve = 3;
    c.auth.issuer = auth::Issuer::generate()?.public_key();
    let f = Fixture::with_maps(&c.mapcycle.iter().map(String::as_str).collect::<Vec<_>>())?;
    c.database = f.0.join("hub.sqlite");
    c.maps_dir = f.0.clone();
    c.cache_enabled = false;
    c.bind = "127.0.0.1:0".parse()?;
    c.hub.key_file = f.0.join("id.seed");
    c.hub.countdown_seconds = 1;
    Ok((f, c))
}
fn restricted(play: Role, watch: Role) -> Access {
    Access {
        play: AccessGate::Staff(play),
        watch: AccessGate::Staff(watch),
    }
}
fn role(f: &Fixture, n: i64, role: Role) -> Result<AccountId> {
    manage(f, Operation::Account(principal(n)?, Provision::Role(role)))?.context("provision role")
}
pub(super) fn principal(n: i64) -> Result<carve_db::Principal> {
    carve_db::Principal::new("carve-dev", "test", &n.to_string())
}
pub(super) fn manage(f: &Fixture, op: Operation) -> Result<Option<AccountId>> {
    authority::manage(ledger::Source::Sqlite(f.0.join("hub.sqlite")), op)
}
pub(super) fn ticket(issuer: &auth::Issuer, n: i64, name: &str) -> Result<auth::Ticket> {
    issuer.mint(n, "test", name, "dev", "carve", auth::now() + 1800)
}
fn sid(r: &Remote) -> Result<SessionId> {
    r.resume()
        .and_then(|v| v.session_id())
        .context("no signed grant")
}
fn wait(
    h: &mut RuntimeHarness,
    now: Instant,
    predicate: impl Fn(&RuntimeHarness) -> bool,
) -> Result<()> {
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
fn accept(h: &mut RuntimeHarness, r: &mut Remote) -> Result<()> {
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
fn configured_map_timer_horizons_fit_word_27() -> Result<()> {
    let (_, mut c) = fleet()?;
    for channel in &mut c.hub.channels {
        channel.lease_offset = 0;
    }
    c.hub.rotation_seconds = 65535;
    c.hub.overtime_seconds = 65535;
    c.hub.validate()?;
    c.hub.channels[0].lease_offset = 1;
    assert!(c.hub.validate().is_err());
    c.hub.rotation_seconds -= 1;
    c.hub.validate()?;
    c.hub.overtime_seconds += 1;
    assert!(c.hub.validate().is_err());
    c.hub.overtime_seconds -= 1;
    c.hub.channels[0].lease_offset = 0;
    for invalid in [65536, u32::MAX] {
        c.hub.rotation_seconds = invalid;
        assert!(c.hub.validate().is_err());
    }
    Ok(())
}

#[test]
fn binding_a_supplied_world_preserves_the_configured_network_policy() -> Result<()> {
    use carve_plugins::{IdentityScope, NetworkCompetition, ProofPolicy, RankedPolicy};
    use carve_sim::Style;
    let (_f, mut c) = fleet()?;
    let rule = c.hub.ruleset.as_mut().context("ruleset")?;
    rule.styles = vec![Style::Normal];
    rule.proof.require_ghost = false;
    c.verifier.max_ranked_ticks = 1873;
    let expected = RankedPolicy {
        styles: [Style::Normal].into(),
        proof: ProofPolicy::standard(true, false),
        max_ticks: 1873,
    };
    let name = c.mapcycle[0].clone();
    let mut world = c.prepare(None, None)?.load(&name)?;
    let check = |w: &World| -> Result<()> {
        let rules = w.host.competition().rules().context("missing rules")?;
        assert_eq!(rules.identity(), IdentityScope::Signed);
        assert_eq!(rules.policy(), expected);
        assert!(!rules.allows_style(Style::Scroll));
        assert!(
            rules.proof().retention().require_cin && rules.proof().retention().require_revision
        );
        Ok(())
    };
    check(&world)?;
    for styles in [
        vec![],
        vec![Style::Normal, Style::Normal],
        vec![Style::LowGravity],
    ] {
        let bad = RankedPolicy {
            styles: styles.into(),
            ..expected.clone()
        };
        assert!(
            world
                .host
                .configure_network(NetworkCompetition::Ranked, Some(bad))
                .is_err()
        );
        check(&world)?;
    }
    let bound = ServerRuntime::single(world, "127.0.0.1:0".parse()?)?;
    check(bound.landing().context("world")?)?;
    Ok(())
}

#[test]
fn typed_pools_ruleset_slot_validation_and_legacy_toml() -> Result<()> {
    let old: ServerConfig = toml::from_str(include_str!("../../../../config/server.toml"))?;
    old.hub.validate()?;
    assert!(old.hub.channels.is_empty());
    let (_f, mut c) = fleet()?;
    c.hub.validate()?;
    for mutation in 0..8 {
        let mut bad = c.hub.clone();
        match mutation {
            0 => bad.tail_reserve = 9,
            1 => bad.channels[0].presence = Presence::Lazy,
            2 => bad.channels[2].id = 2,
            3 => bad.channels[2].capacity = 501,
            4 => bad.channels[0].listing = Listing::Hidden,
            5 => bad.ruleset = None,
            6 => bad.tail_reserve = usize::MAX,
            _ => bad.channels[1].access.watch = AccessGate::Staff(Role::Player),
        }
        assert!(bad.validate().is_err(), "mutation {mutation}");
    }
    let (_f, mut missing) = fleet()?;
    missing.mapcycle.clear();
    assert!(missing.prepare(None, None).is_err());
    c.tickrate = Some(128.);
    assert!(RuntimeHarness::bind(c.prepare(None, None)?).is_err());
    let (_f, mut c) = fleet()?;
    c.mode = "surf".into();
    assert!(RuntimeHarness::bind(c.prepare(None, None)?).is_err());
    let (_f, mut c) = fleet()?;
    c.plugins.retain(|name| name != "zones");
    assert!(
        c.prepare(None, None)
            .is_err_and(|e| e.to_string().contains("ranked play requires zones"))
    );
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
    let h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    assert_eq!(h.pool(2), ["bhop_strvfe02"]);
    assert_eq!(h.snapshot().worlds, 1);
    assert_eq!(h.snapshot().arena_loads, 1);
    Ok(())
}

#[test]
fn live_arenas_survive_zero_cache_and_last_pin_releases() -> Result<()> {
    for mib in [0, 1] {
        let (_f, mut c) = fleet()?;
        c.hub.arena_cache_mb = mib;
        let h = RuntimeHarness::bind(c.prepare(None, None)?)?;
        let world = h.world(0);
        let name = &world.arena.name;
        let pin = h.warm(name).context("live weak reference")?;
        assert!(Arc::ptr_eq(&pin, &world.arena));
        let other = "bhop_aztec";
        let server = h.load(2, other)?;
        assert!(server.arena.bytes() < 1 << 20);
        let last = Arc::downgrade(&server.arena);
        drop(server);
        assert_eq!(last.upgrade().is_some(), mib != 0);
        let server = h.load(2, other)?;
        assert_eq!(h.snapshot().arena_loads, if mib == 0 { 3 } else { 2 });
        assert!(Arc::ptr_eq(&server.arena, &h.warm(other).unwrap()));
    }
    Ok(())
}

// The native preloader runs a separate, authenticated no-slot catalog
// exchange. Sockets that are handed an already loaded arena skip this path.
fn manifest(
    h: &mut RuntimeHarness,
    info: carve_net::ServerInfo,
    prior: Option<&auth::Resume>,
    ticket: Option<&auth::Ticket>,
) -> Result<carve_net::Manifest> {
    let addr = h.local_addr()?;
    thread::scope(|s| {
        let trust = auth::HubTrust::Pinned(vec![h.public_key()]);
        let task = s.spawn(move || {
            Remote::manifest_for(
                addr,
                "loader",
                info.identity,
                auth::Credentials {
                    ticket,
                    resume: prior,
                    trust: &trust,
                },
                || true,
            )
            .map_err(anyhow::Error::from)
        });
        let start = Instant::now();
        while !task.is_finished() {
            h.poll(Instant::now())?;
            ensure!(start.elapsed() < seconds(5), "catalog exchange timeout");
            thread::yield_now()
        }
        let (bound, manifest, key) = task.join().ok().context("manifest worker panicked")??;
        ensure!(
            key == h.public_key() && bound.identity == info.identity && bound.map == info.map,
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
    staff(&f, 401)?;
    let cert = ticket(&issuer, 401, "loader")?;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut user = connect_with(&mut h, 0, "loader", None, Some(&cert))?;
    let id = sid(&user)?;
    let home = user.info;
    h.navigate(id, Navigate::Channel(4), Instant::now())?;
    wait(&mut h, Instant::now(), |h| h.snapshot().worlds == 2)?;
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
    assert_eq!(data.content, h.world(1).arena.map.collision.content);
    assert_eq!(h.population(), 1);
    assert_eq!(h.status(1).traffic.joined, 0);
    assert_eq!(h.locate(id).unwrap().0, 0);
    accept(&mut h, &mut user)?;
    assert_eq!(user.resume().unwrap().scene().unwrap().map, offer.info.map);
    assert!(manifest(&mut h, offer.info, Some(&preview), Some(&cert)).is_err());
    let actual = manifest(&mut h, offer.info, user.resume(), Some(&cert))?;
    assert_eq!(actual.content, data.content);
    user = relog(&mut h, &mut user, "loader", &cert)?;
    assert_eq!(h.locate(id).unwrap().0, 1);
    revoke(&mut h, &f, 401)?;
    assert!(manifest(&mut h, offer.info, user.resume(), Some(&cert)).is_err());
    let public = manifest(&mut h, home, user.resume(), Some(&cert))?;
    assert_ne!(public.content, data.content);
    assert_eq!(h.population(), 1);
    Ok(())
}

#[test]
fn scoped_catalog_can_prepare_before_promotion_and_bad_summary_recovers() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut user = connect(&mut h, 0, "loader", None)?;
    let (i, p) = h.locate(sid(&user)?).unwrap();
    let start = Instant::now();
    h.plan(0, "bhop_eazy_v2", start + seconds(60));
    wait(&mut h, start, |h| h.snapshot().worlds == 2)?;
    pump(&mut h, &mut user, 10, None)?;
    let offer = user.transition().context("Prepare")?;
    let preview = user.resume().unwrap().preflight(offer);
    assert_eq!(h.status(1).state, Lifecycle::Preparing);
    let data = manifest(&mut h, offer.info, Some(&preview), None)?;
    assert_eq!(data.content, h.world(1).arena.map.collision.content);
    assert!(user.hub().is_some());
    h.corrupt_directory(i, p, start + seconds(60))?;
    pump(&mut h, &mut user, 10, None)?;
    assert!(user.hub().is_none());
    assert_eq!(user.summary_errors(), 1);
    h.publish();
    pump(&mut h, &mut user, 10, None)?;
    assert!(user.hub().is_some());
    assert_eq!(user.summary_errors(), 1);
    assert_eq!(h.population(), 1);
    Ok(())
}

fn discovery(h: &mut RuntimeHarness) -> Result<carve_net::ServerInfo> {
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
        let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
        let landing = h.head(0).context("no landing")?;
        let expert = h.head(2).context("no expert")?;
        h.world_mut(landing).join("first", false)?;
        h.world_mut(expert).join("second", false)?;
        h.world_mut(expert).join("third", false)?;
        let info = discovery(&mut h)?;
        assert_eq!((info.players, info.capacity), (3, 500));
        let target = match gravity {
            Gravity::Landing => landing,
            Gravity::MostPopulated => expert,
        };
        assert_eq!(info.map.as_str(), h.world(target).arena.name);
        assert_eq!(h.status(landing).info.capacity, 1);
        assert_eq!(h.status(expert).info.capacity, 3);
    }
    Ok(())
}

#[test]
fn independent_heads_coalesce_sleep_and_recover() -> Result<()> {
    let (f, c) = fleet()?;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut a = connect(&mut h, 0, "first", None)?;
    let mut b = connect(&mut h, 0, "second", None)?;
    let (x, y) = (sid(&a)?, sid(&b)?);
    let now = Instant::now();
    let panel = h.directory(x)?;
    assert_eq!(panel.landing, 1);
    assert_eq!(panel.worlds.len(), 4);
    assert!(
        panel.worlds[1..]
            .iter()
            .all(|w| w.state == DirectoryState::Dormant && w.epoch == 0)
    );
    assert_ne!(panel.worlds[3].flags & flags::LOCKED, 0);
    assert!(h.navigate(x, Navigate::Channel(4), now).is_err());
    assert!(h.snapshot().queued == 0 && h.channel(3).waiters == 0);
    for id in [x, x, y] {
        h.navigate(id, Navigate::Channel(3), now)?;
    }
    assert_eq!(h.snapshot().queued, 1);
    assert_eq!(h.channel(2).waiters, 2);
    assert!(h.waiting(2, x) && h.waiting(2, y));
    h.publish();
    assert_eq!(h.directory(x)?.worlds[2].state, DirectoryState::Preparing);
    assert_eq!(h.world(0).online(), 2);
    wait(&mut h, now, |h| h.head(2).is_some())?;
    accept(&mut h, &mut a)?;
    accept(&mut h, &mut b)?;
    let expert = h.head(2).unwrap();
    assert_eq!(h.world(expert).online(), 2);
    assert_eq!(h.snapshot().arena_loads, 2);
    for n in 0..9 {
        h.world_mut(0).join(&format!("extra{n}"), false)?;
    }
    h.schedule(now)?;
    assert!(h.head(1).is_none() && !h.snapshot().loading);
    let extra = h.world_mut(0).join("twelfth", false)?;
    wait(&mut h, now, |h| h.head(1).is_some())?;
    let intermediate = h.head(1).map(|i| h.status(i).id.generation);
    let original = h.head(2).map(|i| h.status(i).id.generation);
    h.request_rotation("beginner", "bhop_eazy_v2")?;
    wait(&mut h, now, |h| {
        matches!(h.channel(0).activation, Some((_, true)))
    })?;
    h.schedule(now + seconds(2))?;
    assert_eq!(h.world(h.head(0).unwrap()).arena.name, "bhop_eazy_v2");
    assert_eq!(h.head(1).map(|i| h.status(i).id.generation), intermediate);
    assert_eq!(h.head(2).map(|i| h.status(i).id.generation), original);
    assert!((0..h.world(expert).capacity()).all(|p| !h.travelling(expert, p)));
    h.request_rotation("expert", "bhop_aztec")?;
    wait(&mut h, now, |h| {
        matches!(h.channel(2).activation, Some((_, true)))
    })?;
    h.schedule(now + seconds(2))?;
    assert_eq!(h.head(1).map(|i| h.status(i).id.generation), intermediate);
    assert_eq!(h.channel(2).cursor, 1);
    for (client, id) in [(&mut a, x), (&mut b, y)] {
        assert!(h.world(expert).lookup(id).is_some());
        client.disconnect();
    }
    wait_for_disconnects(&mut h, expert)?;
    h.world_mut(0).leave(extra);
    h.schedule(now + seconds(4))?;
    let live = h.head(2).context("expert head")?;
    assert!(matches!(h.status(live).state, Lifecycle::Draining { .. }));
    h.schedule(now + GRACE + seconds(5))?;
    assert!(h.head(2).is_none() && h.head(1).is_none());
    assert_eq!(h.channel(2).cursor, 1);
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
    let h = RuntimeHarness::bind(resumed.prepare(None, None)?)?;
    assert_eq!(h.snapshot().worlds, 1);
    assert_eq!(h.world(0).arena.name, "bhop_eazy_v2");
    assert_eq!(h.channel(2).cursor, 1);
    assert_eq!(h.snapshot().arena_loads, 1);
    Ok(())
}
fn wait_for_disconnects(h: &mut RuntimeHarness, i: usize) -> Result<()> {
    let start = Instant::now();
    while h.world(i).online() != 0 {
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

fn relog(
    h: &mut RuntimeHarness,
    r: &mut Remote,
    name: &str,
    ticket: &auth::Ticket,
) -> Result<Remote> {
    let old = sid(r)?;
    let next = connect_with(h, 0, name, r.resume(), Some(ticket))?;
    assert_eq!(old, sid(&next)?);
    assert!(r.superseded_by(&next));
    Ok(next)
}
fn revoke(h: &mut RuntimeHarness, f: &Fixture, n: i64) -> Result<()> {
    let account = role(f, n, Role::Player)?;
    let start = Instant::now();
    loop {
        for i in 0..h.snapshot().worlds {
            h.world_mut(i).refresh_storage()?;
        }
        if (0..h.snapshot().worlds).all(|i| {
            !h.world(i)
                .host
                .access()
                .unwrap()
                .grants(account, auth::now() as i64)
                .moderate
        }) {
            break;
        }
        ensure!(start.elapsed() < seconds(4), "role still projected");
        thread::yield_now()
    }
    Ok(())
}
fn account(h: &RuntimeHarness, id: SessionId) -> AccountId {
    let (i, p) = h.locate(id).unwrap();
    h.world(i).session(p).unwrap().runner.id
}
fn switch(h: &mut RuntimeHarness, r: &mut Remote, channel: usize) -> Result<usize> {
    let id = sid(r)?;
    let now = Instant::now();
    h.navigate(id, Navigate::Channel(h.config().channels[channel].id), now)?;
    wait(h, now, |h| h.head(channel).is_some())?;
    accept(h, r)?;
    let target = h.head(channel).context("channel not ready")?;
    assert_eq!(h.locate(id).unwrap().0, target);
    assert_eq!(h.arrival(r.resume()), Some(target));
    Ok(target)
}
#[test]
fn duplicate_map_signed_routing_and_audience_isolation() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let owner = role(&f, 101, Role::Admin)?;
    let admin = staff(&f, 102)?;
    c.hub.channels[3].access = restricted(Role::Admin, Role::Moderator);
    c.hub.channels[3].listing = Listing::Hidden;
    c.hub.channels[3].pool = Pool::Fixed(c.mapcycle[0].clone());
    let mut review = c.hub.channels[3].clone();
    review.id = 5;
    review.slug = "review".into();
    review.label = "Review".into();
    review.capacity = 4;
    review.access = restricted(Role::Moderator, Role::Moderator);
    c.hub.channels.push(review);
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let a = ticket(&issuer, 101, "host")?;
    let b = ticket(&issuer, 102, "judge")?;
    let mut host = connect_with(&mut h, 0, "host", None, Some(&a))?;
    let mut judge = connect_with(&mut h, 0, "judge", None, Some(&b))?;
    let (x, y) = (sid(&host)?, sid(&judge)?);
    assert_eq!(account(&h, x), owner);
    assert_eq!(account(&h, y), admin);
    let staff = switch(&mut h, &mut host, 3)?;
    let hidden = switch(&mut h, &mut judge, 4)?;
    assert_eq!(h.snapshot().arena_loads, 1);
    let public = h.head(0).unwrap();
    let private = h.status(staff).id.generation;
    let review = h.status(hidden).id.generation;
    for (i, cap) in [(public, 500), (staff, 8), (hidden, 4)] {
        assert_eq!(h.world(i).capacity(), cap);
        assert!(Arc::ptr_eq(&h.world(i).arena, &h.world(public).arena));
        assert!(h.world(i).host.competition().ranked());
    }
    // A public map match is deliberately last. Force the same index
    // change the scheduler makes when reclaiming an older generation.
    h.swap_routes(public, hidden);
    let public = h.head(0).unwrap();
    let hidden = h.find(review).unwrap();
    let mut visitor = connect(&mut h, public, "visitor", None)?;
    let friend = connect_with(
        &mut h,
        public,
        "friend",
        None,
        Some(&ticket(&issuer, 103, "friend")?),
    )?;
    let (guest, z) = (sid(&visitor)?, sid(&friend)?);
    assert_eq!(h.locate(guest).unwrap().0, public);
    assert_eq!(h.locate(z).unwrap().0, public);
    assert_eq!(h.status(hidden).traffic.joined, 0);
    host = relog(&mut h, &mut host, "host", &a)?;
    judge = relog(&mut h, &mut judge, "judge", &b)?;
    assert_eq!(h.locate(x).unwrap().0, staff);
    assert_eq!(h.locate(y).unwrap().0, hidden);
    for id in [guest, z] {
        for nav in [
            Navigate::Channel(4),
            Navigate::World(private),
            Navigate::World(review),
            Navigate::Watch(x),
            Navigate::Watch(y),
        ] {
            assert!(h.navigate(id, nav, Instant::now()).is_err());
        }
    }
    for cmd in ["!spec host", "!spec judge"] {
        pump(&mut h, &mut visitor, 12, Some(cmd))?;
        assert!(visitor.transition().is_none());
        assert!(
            visitor
                .events()
                .latest()
                .unwrap()
                .line
                .text
                .contains("unavailable")
        );
    }
    h.publish();
    for r in [&mut visitor, &mut judge, &mut host] {
        pump(&mut h, r, 12, None)?;
    }
    let shared = visitor.hub().unwrap();
    assert_eq!(shared.total, 2);
    assert!(
        shared
            .worlds
            .iter()
            .all(|w| w.epoch != private && w.epoch != review)
    );
    for r in [&host, &judge] {
        let list = &r.hub().unwrap().worlds;
        assert!(list.iter().any(|w| w.epoch == private));
        assert!(list.iter().any(|w| w.epoch == review));
    }
    let watch = judge
        .hub()
        .unwrap()
        .worlds
        .iter()
        .find(|w| w.epoch == private)
        .unwrap();
    assert_ne!(watch.flags & flags::WATCH_ONLY, 0);
    assert!(watch.navigate(review).is_none());
    let before = h.snapshot().directory_encodes;
    h.publish();
    h.publish();
    assert_eq!(h.snapshot().directory_encodes, before);
    assert!(!h.metrics().contains(&format!("generation=\"{review}\"")));
    let response = discovery(&mut h)?;
    assert_eq!((response.players, response.capacity), (2, 500));
    assert_eq!(response.map, h.status(public).info.map);
    pump(&mut h, &mut judge, 10, Some(&format!("!spec live {x}")))?;
    accept(&mut h, &mut judge)?;
    pump(&mut h, &mut judge, 12, None)?;
    assert_eq!(judge.view().focus, Some(x));
    let (i, p) = h.locate(y).unwrap();
    assert!(h.watch_only(i, p));
    pump(&mut h, &mut judge, 6, Some("!r"))?;
    assert_ne!(
        h.world(i).session(p).unwrap().runner.phase(),
        carve_plugins::Phase::Running
    );
    revoke(&mut h, &f, 101)?;
    assert_eq!(h.locate(x).unwrap().0, staff);
    let returned = relog(&mut h, &mut host, "host", &a)?;
    assert_eq!(h.locate(sid(&returned)?).unwrap().0, public);
    assert_eq!(h.snapshot().arena_loads, 1);
    Ok(())
}

fn run_to_finish(h: &mut RuntimeHarness, r: &mut Remote, forward: f32) -> Result<carve_db::Board> {
    let board = run_to_edge(h, r, forward)?;
    h.flush()?;
    Ok(board)
}
fn run_to_edge(h: &mut RuntimeHarness, r: &mut Remote, forward: f32) -> Result<carve_db::Board> {
    let (i, p) = h.locate(sid(r)?).context("runner")?;
    let arena = h.world(i).arena.clone();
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
        h.release_at(i, t);
        h.advance_to(t)?;
        r.poll(&arena.map)?;
        let runner = &h.world(i).session(p).context("departed")?.runner;
        match runner.phase() {
            carve_plugins::Phase::Running => running = true,
            carve_plugins::Phase::Invalid => anyhow::bail!("run invalid"),
            carve_plugins::Phase::Finished => {
                let board = runner.board();
                ensure!(running, "no timed start");
                return Ok(board);
            }
            _ => {}
        }
    }
    anyhow::bail!("missing finish")
}

#[test]
fn listed_wr_survives_udp_disconnect_during_verification() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut witness = connect(&mut hub, 0, "witness", None)?;
    let mut runner = connect_with(
        &mut hub,
        0,
        "ace",
        None,
        Some(&ticket(&issuer, 619, "ace")?),
    )?;
    let id = sid(&runner)?;
    let (_, slot) = hub.locate(id).context("admission")?;
    let who = hub.world(0).session(slot).context("source")?.runner.id;
    assert!(who.0 > 0);
    let db = Sqlite::open(f.0.join("hub.sqlite"))?;
    hub.inject_verifier_delay(Duration::from_millis(250));
    let board = run_to_edge(&mut hub, &mut runner, 400.)?;
    let begin = Instant::now();
    while hub.snapshot().verifications == 0 {
        ensure!(begin.elapsed() < seconds(4), "verification did not start");
        thread::yield_now();
    }
    runner.disconnect();
    while hub.locate(id).is_some() {
        hub.poll(Instant::now())?;
        ensure!(begin.elapsed() < seconds(4), "runner still online");
    }
    assert!(db.best(board, None)?.is_none());
    assert_eq!(hub.population(), 1);
    pump(&mut hub, &mut witness, 10, None)?;
    hub.flush()?;
    let record = db.best(board, None)?.context("missing durable record")?;
    assert_eq!(record.run.player, who);
    let (run, splits, raw) = db.stored_inputs(record.id)?;
    let proof = carve_plugins::cin::verify(&hub.world(0).arena.map, &raw)?;
    assert_eq!(proof.run, record.run);
    let retained = carve_db::archive::Recording {
        run,
        splits,
        data: raw,
        revision: db.run_revision(record.id)?,
    };
    carve_plugins::cin::verify_pending(&retained, proof.manifest.course_sha256)?;
    let mismatch = carve_plugins::cin::verify_pending(&retained, [0; 32]).unwrap_err();
    assert!(!mismatch.is::<carve_db::UnsupportedProof>());
    let mut future = retained;
    for offset in [4, 7] {
        let mut bytes = carve_db::blob::unpack_inputs(&future.data)?;
        let saved = bytes[offset];
        bytes[offset] = b'~';
        future.data = carve_db::blob::pack_inputs(&bytes)?;
        let err =
            carve_plugins::cin::verify_pending(&future, proof.manifest.course_sha256).unwrap_err();
        assert!(err.is::<carve_db::UnsupportedProof>(), "{err:#}");
        bytes[offset] = saved;
        future.data = carve_db::blob::pack_inputs(&bytes)?;
    }
    assert_eq!(proof.signals.samples, u64::from(proof.applied));
    assert_eq!(hub.snapshot().verifications, 1);
    pump(&mut hub, &mut witness, 40, None)?;
    let mut last = None;
    let mut announcements = 0;
    while let Some(event) = witness.events().after(last) {
        last = Some(event.line.id);
        if event.tone == carve_net::ordered::NoticeTone::WR {
            assert!(
                event
                    .line
                    .text
                    .ends_with(&format!("record #{}", record.id.0))
            );
            announcements += 1;
        }
    }
    assert_eq!(announcements, 1);
    Ok(())
}

#[test]
fn signed_staff_finish_publishes_verified_records_and_pb_proofs() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let owner = staff(&f, 201)?;
    let other = staff(&f, 202)?;
    c.hub.channels[3].pool = Pool::Fixed(c.mapcycle[0].clone());
    c.hub.channels[3].listing = Listing::Hidden;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut host = connect_with(
        &mut hub,
        0,
        "host",
        None,
        Some(&ticket(&issuer, 201, "host")?),
    )?;
    let private = switch(&mut hub, &mut host, 3)?;
    let board = run_to_finish(&mut hub, &mut host, 400.)?;
    let db = Sqlite::open(f.0.join("hub.sqlite"))?;
    let wr = db.best(board, None)?.context("missing WR")?;
    assert_eq!(wr.run.player, owner);
    assert_eq!(hub.snapshot().verifications, 1);
    let (run, splits, raw) = db.stored_inputs(wr.id)?;
    let proof = carve_plugins::cin::verify(&hub.world(0).arena.map, &raw)?;
    assert_eq!(run, proof.run);
    assert_eq!(splits, proof.splits);
    assert!(!db.replay(wr.id)?.is_empty());
    let mut second = connect_with(
        &mut hub,
        0,
        "other",
        None,
        Some(&ticket(&issuer, 202, "other")?),
    )?;
    assert_eq!(switch(&mut hub, &mut second, 3)?, private);
    assert_eq!(run_to_finish(&mut hub, &mut second, 160.)?, board);
    let pb = db.rank(board, other)?.personal.context("missing PB")?;
    assert_eq!(pb.0, 2);
    assert!(pb.1.run.elapsed_ns > run.elapsed_ns);
    let (saved, splits, proof) = db.stored_inputs(pb.1.id)?;
    let playback = carve_plugins::cin::verify(&hub.world(0).arena.map, &proof)?;
    assert_eq!(playback.run, saved);
    assert_eq!(playback.splits, splits);
    assert!(!db.replay(pb.1.id)?.is_empty());
    assert_eq!(hub.snapshot().verifications, 1);
    assert_eq!(db.rank(board, owner)?.total, 2);
    let start = Instant::now();
    loop {
        for i in 0..hub.snapshot().worlds {
            hub.world_mut(i).refresh_storage()?;
        }
        if hub.world(0).host.standing(owner).is_some() {
            break;
        }
        ensure!(start.elapsed() < seconds(4), "rank not published");
        thread::yield_now()
    }
    assert_eq!(
        hub.world(0).host.boards().best(board, None)?.unwrap().run,
        run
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
        staff(&f, 301)?;
        c.hub.channels[2].access.play = AccessGate::Staff(Role::Moderator);
        let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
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
        let interrupt = |hub: &mut RuntimeHarness| -> Result<()> {
            if restart {
                let (i, p) = hub.locate(id).context("runner")?;
                let before = hub.attempt(id).context("old attempt")?;
                hub.world_mut(i).command(p, "!r")?;
                assert_ne!(before, hub.attempt(id).context("new attempt")?);
                Ok(())
            } else {
                revoke(hub, &f, 301)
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
            let arena = h.world(dest).arena.clone();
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
        assert_eq!(h.world(dest).online(), 0);
        assert_eq!(r.audio_session(), original);
        assert_eq!(h.traffic().transfers, 0);
    }
    Ok(())
}

#[test]
fn staff_gate_revocation_checks_admission_without_disrupting_an_attempt() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    staff(&f, 275)?;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut user = connect_with(
        &mut h,
        0,
        "official",
        None,
        Some(&ticket(&issuer, 275, "official")?),
    )?;
    let guest = connect(&mut h, 0, "guest", None)?;
    let x = sid(&user)?;
    assert!(
        h.navigate(sid(&guest)?, Navigate::Channel(4), Instant::now())
            .is_err()
    );
    assert_eq!(h.snapshot().queued, 0);
    let i = switch(&mut h, &mut user, 3)?;
    let arena = h.world(i).arena.clone();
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
        h.release_at(i, t);
        h.advance_to(t)?;
        user.poll(&arena.map)?;
    }
    let (_, slot) = h.locate(x).unwrap();
    assert!(h.world(i).session(slot).unwrap().protected_run());
    revoke(&mut h, &f, 275)?;
    assert!(h.world(i).session(slot).unwrap().protected_run());
    assert!(h.navigate(x, Navigate::Channel(4), Instant::now()).is_err());
    assert_eq!(h.locate(x), Some((i, slot)));
    Ok(())
}

#[test]
fn repeated_requests_coalesce_and_votes_stay_per_channel() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut a = connect(&mut h, 0, "Alpha", None)?;
    let mut b = connect(&mut h, 0, "Beta", None)?;
    let (x, y) = (sid(&a)?, sid(&b)?);
    let now = Instant::now();
    for id in [x, x, x, y] {
        h.navigate(id, Navigate::Channel(2), now)?;
        assert_eq!(h.snapshot().queued, 1);
    }
    assert_eq!(h.channel(1).waiters, 2);
    wait(&mut h, now, |h| h.head(1).is_some())?;
    accept(&mut h, &mut a)?;
    accept(&mut h, &mut b)?;
    let first = h.locate(x).unwrap().0;
    for id in [x, y] {
        let (j, p) = h.locate(id).unwrap();
        assert_eq!(j, first);
        assert!(h.world_mut(j).command(p, "!nominate bhop_eazy_v2").is_err());
        h.world_mut(j).command(p, "!nominate bhop_octagon")?;
        h.world_mut(j).command(p, "!rtv")?;
    }
    wait(&mut h, now, |h| h.snapshot().worlds == 3)?;
    assert_eq!(h.world(2).arena.name, "bhop_octagon");
    assert_eq!(h.status(2).state, Lifecycle::Preparing);
    assert_eq!(h.world(0).arena.name, "bhop_2easy");
    assert!(h.channel(0).due.is_none());
    let due = h.channel(1).due.unwrap();
    h.schedule(due)?;
    assert!(matches!(h.status(first).state, Lifecycle::Overtime { .. }));
    accept(&mut h, &mut a)?;
    accept(&mut h, &mut b)?;
    assert_eq!(h.world(2).online(), 2);
    Ok(())
}

#[test]
fn staff_channel_requires_a_role_and_locked_maps_refuse_votes() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    staff(&f, 441)?;
    staff(&f, 442)?;
    c.hub.channels[3].pool = Pool::Fixed(c.mapcycle[0].clone());
    c.hub.channels[3].control = Control::Locked;
    c.hub.channels[3].listing = Listing::Hidden;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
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
    let event = switch(&mut h, &mut a, 3)?;
    let epoch = h.status(event).id.generation;
    assert_eq!(h.snapshot().arena_loads, 1);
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
    let why = h.world_mut(i).command(p, "!rtv").unwrap_err();
    assert_eq!(why.to_string(), "Voting is closed in this world");
    assert!(h.world(i).host.requested_change().is_none());
    assert!(h.request_rotation("staff", "bhop_aztec").is_err());
    Ok(())
}

#[test]
fn lazy_wakes_do_not_borrow_heads_or_delay_a_rotation() -> Result<()> {
    let (_f, mut c) = fleet()?;
    c.hub.tail_reserve = 1;
    c.hub.max_worlds = 5;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let a = connect(&mut h, 0, "first", None)?;
    let b = connect(&mut h, 0, "second", None)?;
    let now = Instant::now();
    h.navigate(sid(&a)?, Navigate::Channel(2), now)?;
    h.navigate(sid(&b)?, Navigate::Channel(3), now)?;
    h.plan(0, "bhop_eazy_v2", now + seconds(1));
    h.rotate(0, now)?;
    assert_eq!(
        h.queued_maps().collect::<Vec<_>>(),
        ["bhop_eazy_v2", "bhop_lego2", "bhop_strvfe02"]
    );
    assert_eq!(h.snapshot().reservations, 4);
    let begun = Instant::now();
    h.inject_loader_delay(Duration::from_millis(25));
    wait(&mut h, now, |h| h.channel(0).ready.is_some())?;
    assert!(begun.elapsed() < seconds(1));
    assert!(h.head(1).is_none() && h.head(2).is_none());
    h.schedule(now + seconds(1))?;
    assert_eq!(h.world(h.head(0).unwrap()).arena.name, "bhop_eazy_v2");
    wait(&mut h, now + seconds(1), |h| {
        h.snapshot().queued == 0 && !h.snapshot().loading
    })?;
    assert_eq!(h.snapshot().reservations, 4);
    assert!(h.snapshot().reservations <= h.config().max_worlds);
    assert_eq!(h.world(h.head(2).unwrap()).arena.name, "bhop_strvfe02");
    assert_eq!(h.world(h.head(1).unwrap()).arena.name, "bhop_lego2");
    assert_eq!(h.snapshot().arena_loads, 4);
    Ok(())
}

#[test]
fn pending_rotation_waits_out_retirement_and_stale_preload_frees_reserve() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let start = Instant::now();
    let release = h.hold_retirement(2)?;
    h.request_rotation("expert", "bhop_aztec")?;
    wait(&mut h, start, |h| h.channel(2).due.is_some())?;
    for _ in 0..10 {
        h.schedule(start)?;
        assert_eq!(h.snapshot().reservations, 2);
        assert!(h.head(2).is_none());
    }
    release.send(())?;
    wait(&mut h, start, |h| {
        matches!(h.channel(2).activation, Some((_, true)))
    })?;
    h.schedule(start + seconds(2))?;
    assert_eq!(h.world(h.head(2).unwrap()).arena.name, "bhop_aztec");

    // A competing operator closed the command before Activate. The
    // unreferenced preloader must be reclaimed, even with no later requests.
    let now = start + seconds(3);
    h.plan_activation(0, "bhop_eazy_v2", now, i64::MAX);
    h.schedule(now)?;
    wait(&mut h, now, |h| {
        h.channel(0).due.is_none() && h.snapshot().retiring == 0
    })?;
    assert_eq!(h.world(h.head(0).unwrap()).arena.name, "bhop_2easy");
    assert!(
        h.snapshot().reservations
            == h.worlds()
                .filter(|(_, s, _, _)| !matches!(s, Lifecycle::Overtime { .. }))
                .count()
    );
    Ok(())
}

#[test]
fn channel_reservation_lasts_through_worker_teardown() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let client = connect(&mut h, 0, "guest", None)?;
    let id = sid(&client)?;
    let start = Instant::now();
    let tx = h.hold_retirement(2)?;
    let later = start + seconds(121);
    for _ in 0..50 {
        assert!(h.navigate(id, Navigate::Channel(3), later).is_err());
        assert_eq!(h.snapshot().reservations, 2);
    }
    tx.send(())?;
    wait(&mut h, start, |h| h.snapshot().retiring == 0)?;
    h.navigate(id, Navigate::Channel(3), later)?;
    assert_eq!(h.snapshot().reservations, 2);
    Ok(())
}

#[test]
fn signed_lazy_rotation_and_slow_map_evacuation_keep_the_route() -> Result<()> {
    let (_f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    c.hub.overrun_limit = 2;
    c.hub.channels[2].capacity = 8;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut r = connect_with(
        &mut h,
        0,
        "host",
        None,
        Some(&ticket(&issuer, 444, "host")?),
    )?;
    let id = sid(&r)?;
    let audio = r.audio_session();
    let initial = switch(&mut h, &mut r, 2)?;
    let now = Instant::now();
    h.plan(2, "bhop_aztec", now);
    wait(&mut h, now, |h| h.head(2) != Some(initial))?;
    accept(&mut h, &mut r)?;
    let next = h.head(2).context("rotated head")?;
    assert_eq!(h.locate(id), Some((next, 0)));
    assert_eq!(h.world(next).arena.name, "bhop_aztec");
    assert_eq!(h.world(next).capacity(), 8);
    assert!(h.world_mut(next).command(0, "!zone start 1").is_err());
    assert_eq!(h.world(next).host.physics(), h.world(0).host.physics());
    assert_eq!(h.world(initial).online(), 0);
    assert_eq!(r.audio_session(), audio);
    let sibling = connect(&mut h, 0, "witness", None)?;
    let ticks = h.status(0).traffic.ticks;
    let reserved = h.snapshot().reservations;
    h.inject_tick_delay(next, Duration::from_millis(12));
    pump(&mut h, &mut r, 1, None)?;
    assert!(!h.status(next).evacuating);
    pump(&mut h, &mut r, 1, None)?;
    h.inject_tick_delay(next, Duration::ZERO);
    assert!(h.status(next).evacuating);
    assert!(matches!(h.status(next).state, Lifecycle::Overtime { .. }));
    assert!(h.status(next).traffic.over_budget >= 2);
    assert!(h.status(0).traffic.ticks >= ticks + 2);
    assert!(!h.status(0).evacuating);
    assert_eq!(h.snapshot().reservations, reserved);
    accept(&mut h, &mut r)?;
    assert_eq!(r.audio_session(), audio);
    assert_eq!(h.locate(id).unwrap().0, h.head(0).unwrap());
    assert_eq!(h.population(), 2);
    assert!(
        h.navigate(sid(&sibling)?, Navigate::Channel(3), Instant::now())
            .is_err()
    );
    assert_eq!(h.snapshot().reservations, reserved);
    Ok(())
}

#[test]
fn tail_saturation_announces_extension_preserves_running_and_evacuates_at_deadline() -> Result<()> {
    let (_f, mut c) = fleet()?;
    c.hub.channels[1].presence = Presence::AlwaysHot;
    c.hub.tail_reserve = 1;
    c.hub.overtime_seconds = 180;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut athlete = connect(&mut h, 0, "athlete", None)?;
    let mut observer = connect(&mut h, 0, "observer", None)?;
    let mut afk = connect(&mut h, 0, "idle watcher", None)?;
    let z = sid(&afk)?;
    let x = sid(&athlete)?;
    let y = sid(&observer)?;
    let peer = h.world_mut(1).join("witness", false)?;
    let arena = h.world(0).arena.clone();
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
        h.release_at(0, t);
        h.advance_to(t)?;
        athlete.poll(&arena.map)?;
    }
    let (_, slot) = h.locate(x).unwrap();
    assert!(h.world(0).session(slot).unwrap().protected_run());
    pump(&mut h, &mut observer, 8, Some(&format!("!spec live {x}")))?;
    assert_eq!(observer.view().focus, Some(x));
    pump(&mut h, &mut afk, 8, Some(&format!("!spec live {x}")))?;
    assert_eq!(afk.view().focus, Some(x));
    let now = Instant::now();
    h.plan(0, "bhop_eazy_v2", now);
    wait(&mut h, now, |h| h.head(0) != Some(0))?;
    assert!(matches!(h.status(0).state, Lifecycle::Overtime { .. }));
    assert!(!h.travelling(0, slot));
    accept(&mut h, &mut observer)?;
    assert_eq!(h.locate(y).unwrap().0, h.head(0).unwrap());
    let idle = h.locate(z).context("AFK spectator")?.1;
    let away = seconds(h.config().afk_seconds + 1);
    assert!(h.travelling(0, idle));
    h.last_active(0, idle, now.checked_sub(away).context("clock")?)?;
    h.maintain_at(now);
    h.schedule(now)?;
    assert!(h.locate(z).is_none());
    assert_eq!(h.world(0).online(), 1);
    let when = now + seconds(1);
    h.plan(1, "bhop_octagon", when);
    h.schedule(when)?;
    assert!(h.channel(1).due.unwrap() > when);
    assert!(
        h.world(1)
            .session(peer)
            .unwrap()
            .runner
            .notices()
            .any(|n| n.text.as_str() == "Rotation delayed — protecting active runs")
    );
    assert!(!h.snapshot().loading && h.snapshot().queued == 0);
    assert_eq!(h.locate(x), Some((0, slot)));
    assert!(h.world(0).session(slot).unwrap().protected_run());
    assert!(
        h.navigate(y, Navigate::World(h.status(0).id.generation), when)
            .is_err()
    );
    // During the overtime grace window (before overtime_seconds), failing or
    // restarting does not auto-kick the runner and starts remain open.
    h.schedule(now + GRACE + seconds(1))?;
    assert!(h.world(0).session(slot).unwrap().protected_run());
    pump(&mut h, &mut athlete, 8, Some("!r"))?;
    assert!(!h.travelling(0, slot));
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
        h.release_at(0, t);
        h.advance_to(t)?;
        athlete.poll(&arena.map)?;
    }
    assert_eq!(
        h.world(0).session(slot).unwrap().runner.phase(),
        carve_plugins::Phase::Running
    );
    let limit = now + seconds(h.config().overtime_seconds);
    h.schedule(limit)?;
    assert!(h.status(0).evacuating);
    assert!(
        !h.world(0).session(slot).unwrap().protected_run(),
        "deadline must retire active runs and close starts"
    );
    assert!(h.locate(x).is_some());
    let expired = h.status(0).id.generation;
    h.schedule(limit + GRACE)?;
    assert!(h.locate(x).is_none());
    // The other channel is waiting for this slot. Once the unresponsive
    // session expires, the old tail can be reclaimed without waiting again.
    assert!(h.find(expired).is_none());
    println!(
        "reserved tail occupied • rotation announced and extended • spectator moved • 0 kicks during overtime grace • evacuated at hard deadline"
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
        c.hub.channels[3].pool = Pool::Fixed(c.mapcycle[0].clone());
        c.hub.channels[3].listing = Listing::Hidden;
    };
    configure(&mut c);
    let primary =
        StorageService::postgres(&dsn, FileBlobStore::new(root.join("blobs"))?, &c.mapcycle)?;
    let source = ledger::Source::Postgres(dsn.clone());
    let owner = authority::manage(
        source.clone(),
        Operation::Account(principal(511)?, Provision::Role(Role::Moderator)),
    )?
    .context("reserve")?;
    let mut origin = Sqlite::open(&c.database)?;
    let mut first = primary.world(&c.mapcycle[0], 42)?;
    let original = origin.map(&c.mapcycle[0], 42)?;
    let local = first.map(&c.mapcycle[0], 42)?;
    first.replace_zones(local, &origin.zones(original)?)?;
    primary.observe_drained(|| Ok(()))?;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut client = connect_with(
        &mut h,
        0,
        "host",
        None,
        Some(&ticket(&issuer, 511, "host")?),
    )?;
    let staff = switch(&mut h, &mut client, 3)?;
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
    let w = h.world(staff);
    let rules = w.host.competition().rules().context("signed rules")?;
    let expected = rules.expected(record.run.board)?;
    let mut attempt = carve_db::Submission {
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
    let revision = w
        .arena
        .map
        .revision(w.arena.identity.directory, w.arena.identity.supplement);
    assert!(!ghost.is_empty());
    let now = Instant::now();
    h.request_rotation("beginner", "bhop_eazy_v2")?;
    h.request_rotation("expert", "bhop_aztec")?;
    wait(&mut h, now, |h| {
        [0, 2]
            .into_iter()
            .all(|i| matches!(h.channel(i).activation, Some((_, true))))
    })?;
    assert_eq!(h.world(h.head(0).unwrap()).arena.name, "bhop_2easy");
    assert_eq!(h.world(h.head(2).unwrap()).arena.name, "bhop_strvfe02");
    drop(h);
    let (_, mut cold) = fleet()?;
    configure(&mut cold);
    let mut h = RuntimeHarness::bind(cold.prepare(None, None)?)?;
    assert_eq!(h.snapshot().worlds, 2);
    assert_eq!(h.world(h.head(0).unwrap()).arena.name, "bhop_eazy_v2");
    assert_eq!(h.world(h.head(2).unwrap()).arena.name, "bhop_aztec");
    wait(&mut h, Instant::now(), |h| {
        [0, 2].into_iter().all(|i| h.channel(i).finished_seq > 0)
    })?;
    assert_eq!(h.snapshot().arena_loads, 2);
    authority::manage(
        source.clone(),
        Operation::Account(principal(511)?, Provision::Role(Role::Player)),
    )?;
    let start = Instant::now();
    loop {
        first.poll()?;
        if !first
            .access()
            .unwrap()
            .grants(owner, auth::now() as i64)
            .moderate
        {
            break;
        }
        ensure!(start.elapsed() < seconds(4), "cross-service revoke");
        thread::yield_now();
    }
    println!(
        "PostgreSQL verified private WR and replay across services • activation before crash • 2 recovered heads • role revoked"
    );
    // Neither the plain service above nor the original Hub can recheck
    // this candidate. Only a direct Rotation::load starts a new verifier.
    drop(h);
    authority::manage(
        source,
        Operation::Review(record.id, authority::Eligibility::Invalidated),
    )?;
    first.mount(revision)?;
    let port = first.writer().context("test writer")?;
    attempt.verifier = Some(Arc::new(|_| {
        anyhow::bail!(carve_db::UnsupportedProof("older verifier"))
    }));
    port.dispatch(vec![attempt])?;
    assert!(
        port.next(true)
            .context("pending receipt")?
            .result
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .pending_review
    );
    let (_, mut direct) = fleet()?;
    configure(&mut direct);
    let name = direct.mapcycle[0].clone();
    let mut world = direct.prepare(None, None)?.load(&name)?;
    let start = Instant::now();
    loop {
        world.host.storage().poll()?;
        if let Some(verified) = world.host.storage().best(board, None)? {
            assert_ne!(verified.id, record.id);
            assert_eq!(verified.run, record.run);
            break;
        }
        ensure!(
            start.elapsed() < seconds(5),
            "direct rotation failed to recheck pending proof"
        );
        thread::sleep(Duration::from_millis(5));
    }
    println!("PostgreSQL direct Rotation::load rechecked a pending proof");
    Ok(())
}

#[test]
fn overlay_fuzzy_search_is_limited_to_the_channel_pool() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut user = connect(&mut h, 0, "player", None)?;
    pump(&mut h, &mut user, 12, Some("!maps lgo2"))?;
    assert!(user.sheet().is_none_or(|s| s.maps.is_empty()));
    switch(&mut h, &mut user, 1)?;
    pump(&mut h, &mut user, 12, Some("!maps lgo2"))?;
    let sheet = user.sheet().context("missing map sheet")?;
    assert_eq!(sheet.kind, carve_net::menu::Kind::Maps);
    assert!(sheet.maps.iter().any(|m| m.as_str() == "bhop_lego2"));
    assert!(
        sheet
            .maps
            .iter()
            .all(|m| h.pool(1).iter().any(|n| n == m.as_str()))
    );
    Ok(())
}

#[test]
fn last_runner_disconnect_maintain_delivers_idle_receipt() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut runner = connect_with(
        &mut hub,
        0,
        "ace",
        None,
        Some(&ticket(&issuer, 619, "ace")?),
    )?;
    hub.inject_verifier_delay(Duration::from_millis(150));
    let board = run_to_edge(&mut hub, &mut runner, 400.)?;
    runner.disconnect();
    let start = Instant::now();
    while hub.population() > 0 {
        hub.poll(Instant::now())?;
        ensure!(start.elapsed() < seconds(4), "still connected");
    }
    assert!(hub.world(0).host.records_pending());
    while hub.world(0).host.records_pending() {
        let now = Instant::now();
        hub.maintain_at(now);
        hub.schedule(now)?;
        ensure!(start.elapsed() < seconds(5), "idle receipt stalled");
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(hub.service().bytes_charged(), 0);
    assert!(hub.world_mut(0).host.storage().best(board, None)?.is_some());
    assert!(
        Sqlite::open(f.0.join("hub.sqlite"))?
            .best(board, None)?
            .is_some()
    );
    Ok(())
}

#[test]
fn shutdown_skips_quarantined_world_and_drains_healthy_sibling() -> Result<()> {
    let (f, mut c) = fleet()?;
    let issuer = auth::Issuer::generate()?;
    c.auth.issuer = issuer.public_key();
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let sibling = hub.load(0, "bhop_eazy_v2")?;
    let now = Instant::now();
    hub.mount(0, sibling, Lifecycle::Active, now)?;
    let mut healthy = connect_with(
        &mut hub,
        1,
        "ace",
        None,
        Some(&ticket(&issuer, 619, "ace")?),
    )?;
    let mut fault = connect_with(
        &mut hub,
        0,
        "pilot",
        None,
        Some(&ticket(&issuer, 620, "pilot")?),
    )?;
    hub.inject_verifier_delay(Duration::from_millis(250));
    let board = run_to_edge(&mut hub, &mut healthy, 400.)?;
    run_to_edge(&mut hub, &mut fault, 400.)?;
    assert!(hub.world(0).host.records_pending());
    hub.inject_panic(0);
    let error = hub.serve(Some(Duration::ZERO), None).unwrap_err();
    assert!(error.to_string().contains("record shutdown errors"));
    assert!(
        hub.world(0).host.records_pending(),
        "shutdown re-entered quarantined world"
    );
    assert!(!hub.world(1).host.records_pending());
    assert!(
        Sqlite::open(f.0.join("hub.sqlite"))?
            .best(board, None)?
            .is_some()
    );
    Ok(())
}

#[test]
fn recook_refreshes_live_and_retained_origins() -> Result<()> {
    use carve_bsp::collision::cooked;
    for mib in [0, 1] {
        let (f, mut c) = fleet()?;
        c.hub.arena_cache_mb = mib;
        let h = RuntimeHarness::bind(c.prepare(None, None)?)?;
        let name = "bhop_aztec";
        let server = h.load(2, name)?;
        let file = f.0.join(format!("{name}.cvmap-sim"));
        let original = std::fs::read(&file)?;
        let (level, manifest) = cooked::decode(&original)?;
        let recooked =
            cooked::cook_with_level(&level, manifest.source, cooked::Provenance::LocalCache, 19)?;
        assert_ne!(recooked, original);
        std::fs::write(&file, &recooked)?;
        let refreshed = h.load(2, name)?;
        let id = server.arena.identity;
        assert_eq!(id, refreshed.arena.identity);
        assert!(!Arc::ptr_eq(&server.arena, &refreshed.arena));
        assert!(Arc::ptr_eq(
            &refreshed.arena,
            &h.warm(name).context("cache")?
        ));
        assert_eq!(
            refreshed
                .arena
                .map
                .revision(id.directory, id.supplement)
                .encode()?,
            recooked
        );
        assert!(Arc::ptr_eq(&refreshed.arena, &h.load(2, name)?.arena));
    }
    Ok(())
}

#[test]
fn automatic_prepares_share_a_bounded_wave_before_and_after_promotion() -> Result<()> {
    for warm in [true, false] {
        let (_f, c) = fleet()?;
        let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
        let mut peers = vec![];
        for n in 0..9 {
            peers.push(connect(&mut hub, 0, &format!("runner{n}"), None)?);
        }
        let now = Instant::now();
        let name = "bhop_eazy_v2";
        let epoch = hub.mount(0, hub.load(0, name)?, Lifecycle::Preparing, now)?;
        let j = hub.find(epoch).context("destination")?;
        if warm {
            hub.plan(0, name, now + seconds(10));
            hub.prewarm(0, epoch, now)?;
        } else {
            hub.promote(0, j, now)?;
            hub.maintain_at(now);
        }
        // Initial burst of 4, then 16 ms per warm offer (<= 50% of GLOBAL 8 ms rate).
        for (ms, count) in [(0, 4), (8, 4), (16, 5), (48, 7), (80, 9)] {
            let at = now + Duration::from_millis(ms);
            hub.schedule(at)?;
            assert_eq!(
                peers
                    .iter()
                    .enumerate()
                    .filter(|(p, _)| hub.travelling(0, *p))
                    .count(),
                count,
                "prewarm={warm} at {ms}ms"
            );
        }
        if warm {
            assert_eq!(hub.cancel_plan(0), Some(epoch));
            hub.promote(0, j, Instant::now())?;
        }
        for r in &mut peers {
            accept(&mut hub, r)?;
            assert_eq!(r.info.map.as_str(), name);
            assert_eq!(hub.locate(sid(r)?).map(|p| p.0), hub.find(epoch));
        }
        assert_eq!(hub.traffic().transfers, 9);
        assert_eq!(hub.traffic().declined, 0);
    }
    Ok(())
}

#[test]
fn empty_lazy_head_discards_final_vote_before_wake() -> Result<()> {
    let (_f, c) = fleet()?;
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut user = connect(&mut hub, 0, "runner", None)?;
    let id = sid(&user)?;
    let j = switch(&mut hub, &mut user, 2)?;
    let (_, slot) = hub.locate(id).context("runner")?;
    hub.world_mut(j).command(slot, "!rtv")?;
    assert!(hub.world_mut(j).host.ballot().pending().is_some());
    user.disconnect();
    let start = Instant::now();
    while hub.locate(id).is_some() {
        hub.poll(Instant::now())?;
        ensure!(start.elapsed() < seconds(2), "missing disconnect");
    }
    hub.schedule(Instant::now())?;
    assert!(hub.world_mut(j).host.ballot().pending().is_none());
    assert!(hub.channel(2).due.is_none());
    Ok(())
}

#[test]
fn pre_end_extend_vote_adds_ten_minutes_or_triggers_map_vote() -> Result<()> {
    let (_f, mut c) = fleet()?;
    c.hub.rotation_seconds = 900;
    c.hub.countdown_seconds = 15;
    c.hub.overtime_seconds = 360;
    c.hub.channels[0].pool = Pool::NamedCycle(vec![
        "bhop_2easy".into(),
        "bhop_eazy_v2".into(),
        "bhop_aztec".into(),
    ]);
    c.hub.channels.truncate(1);
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let player = connect(&mut h, 0, "voter", None)?;
    let p_id = sid(&player)?;
    assert!(h.status(0).state.active());
    let lease = h.channel(0).lease.context("missing channel lease")?;
    let at_3min = lease - seconds(179);
    h.schedule(at_3min)?;
    assert_eq!(h.world(0).map_timer.kind, carve_net::MapTimerKind::Vote);
    let (_, slot) = h.locate(p_id).context("player")?;
    let account = h.world(0).session(slot).context("session")?.runner.id;
    let prompt = h
        .world(0)
        .vote_prompt(account)
        .context("missing extend vote")?;
    assert!(prompt.extend && prompt.count == 2);
    assert_eq!(prompt.options[0].label.as_str(), "Yes · Extend +10:00");

    let old_click = format!("!vote extend 1 {}", prompt.election_id);
    // Vote Yes (!1): adds ten minutes to the existing lease.
    h.world_mut(0).command(slot, "!1")?;
    h.schedule(at_3min + seconds(1))?;
    assert!(h.status(0).state.active());
    let extended = h.channel(0).lease.context("missing channel lease")?;
    assert_eq!(extended, lease + seconds(600));
    assert!(h.world(0).vote_prompt(account).is_none());
    assert_eq!(h.world(0).map_timer.kind, carve_net::MapTimerKind::Active);
    assert_eq!(h.world(0).map_timer.seconds, 778);

    // Advance to 3 min before the new lease -> Extend vote opens again.
    let at_next_3min = extended - seconds(179);
    h.schedule(at_next_3min)?;
    let prompt = h
        .world(0)
        .vote_prompt(account)
        .context("missing second extend vote")?;
    assert!(prompt.extend);
    assert!(h.world_mut(0).command(slot, &old_click).is_err());
    assert_eq!(h.world(0).vote_prompt(account), Some(prompt));

    // Vote No (!2): immediately transitions to Next Map Vote with both other maps.
    h.world_mut(0).command(slot, "!2")?;
    let map_vote = h
        .world(0)
        .vote_prompt(account)
        .context("missing map vote")?;
    assert!(!map_vote.extend && map_vote.count == 2);
    // A late UI click from the finished Extend stage must be rejected instead of
    // accidentally voting for map option #1.
    assert!(h.world_mut(0).command(slot, "!vote extend 1").is_err());
    assert!(h.world_mut(0).command(slot, "!extend").is_err());
    let chosen_name = map_vote.options[1].label.to_string();

    // Vote for option 2 via stage-tagged UI command -> schedules that exact map for lease expiry.
    h.world_mut(0).command(slot, "!vote map 2")?;
    assert!(h.world(0).vote_prompt(account).is_none());
    h.schedule(extended - seconds(10))?;
    wait(&mut h, extended + seconds(1), |h| h.head(0) != Some(0))?;
    let new_head = h.head(0).context("new head")?;
    assert_eq!(h.world(new_head).arena.name, chosen_name);
    let _ = player;
    Ok(())
}

#[test]
fn rtv_leaves_non_voters_for_six_minute_overtime_with_follow_and_no_kick_on_reset() -> Result<()> {
    let (_f, mut c) = fleet()?;
    c.hub.rotation_seconds = 900;
    c.hub.countdown_seconds = 1;
    c.hub.overtime_seconds = 360;
    c.hub.channels.truncate(1);
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut voter_a = connect(&mut h, 0, "voter_a", None)?;
    let mut voter_b = connect(&mut h, 0, "voter_b", None)?;
    let mut stayer = connect(&mut h, 0, "stayer", None)?;
    let a = sid(&voter_a)?;
    let b = sid(&voter_b)?;
    let s = sid(&stayer)?;

    // 2 of 3 players vote RTV (meets 3/5 threshold); stayer does NOT vote RTV.
    pump(&mut h, &mut voter_a, 4, Some("!rtv"))?;
    pump(&mut h, &mut voter_b, 4, Some("!rtv"))?;
    let now = Instant::now();
    h.schedule(now)?;
    wait(&mut h, now + seconds(2), |h| h.head(0) != Some(0))?;
    let new_head = h.head(0).context("promoted head")?;
    assert!(matches!(h.status(0).state, Lifecycle::Overtime { .. }));
    assert_eq!(h.world(0).map_timer.kind, carve_net::MapTimerKind::Overtime);
    assert!(h.world(0).map_timer.seconds >= 350);

    // RTV voters move to the new map; non-voter stayer stays on the previous map!
    accept(&mut h, &mut voter_a)?;
    accept(&mut h, &mut voter_b)?;
    assert_eq!(h.locate(a).unwrap().0, new_head);
    assert_eq!(h.locate(b).unwrap().0, new_head);
    assert_eq!(h.locate(s).unwrap().0, 0);
    let stayer_slot = h.locate(s).unwrap().1;
    assert!(!h.travelling(0, stayer_slot));

    // Stayer resets/fails multiple times during overtime: never auto-kicked!
    pump(&mut h, &mut stayer, 6, Some("!r"))?;
    h.maintain_at(now + seconds(60));
    h.schedule(now + seconds(60))?;
    assert_eq!(h.locate(s).unwrap().0, 0);
    assert!(!h.travelling(0, stayer_slot));

    // Stayer runs !follow -> moves directly to the new channel map!
    pump(&mut h, &mut stayer, 4, Some("!follow"))?;
    h.schedule(now + seconds(61))?;
    accept(&mut h, &mut stayer)?;
    assert_eq!(h.locate(s).unwrap().0, new_head);
    Ok(())
}

#[test]
fn rtv_multi_wave_prewarm_preserves_all_voters_across_fifteen_second_countdown() -> Result<()> {
    let (_f, mut c) = fleet()?;
    c.hub.rotation_seconds = 900;
    c.hub.countdown_seconds = 15;
    c.hub.overtime_seconds = 360;
    c.hub.channels.truncate(1);
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut voters = Vec::new();
    let mut stayers = Vec::new();
    // 12 players -> exact 3/5 RTV threshold is 8 voters (exceeds 4-offer wave budget).
    for i in 0..8 {
        voters.push(connect(&mut h, 0, &format!("rtv_v{i}"), None)?);
    }
    for i in 0..4 {
        stayers.push(connect(&mut h, 0, &format!("rtv_s{i}"), None)?);
    }
    let voter_ids: Vec<_> = voters.iter().map(sid).collect::<Result<_>>()?;
    let stayer_ids: Vec<_> = stayers.iter().map(sid).collect::<Result<_>>()?;

    // 8 of 12 vote RTV (meets 3/5 threshold on voter #8); exceeds a single prewarm wave.
    for v in &mut voters {
        pump(&mut h, v, 3, Some("!rtv"))?;
    }
    let now = Instant::now();
    // Repeatedly schedule during the 15s countdown (triggering multiple prewarm_wave passes)
    // and have an RTV voter press !r mid-countdown; all 7 voters must still transfer.
    h.schedule(now)?;
    wait(&mut h, now + seconds(1), |h| !h.snapshot().loading)?;
    for step in 1..=14 {
        let t = now + seconds(step);
        if step == 5 {
            pump(&mut h, &mut voters[0], 3, Some("!r"))?;
        }
        h.schedule(t)?;
        // Also ensure competing !extend / !rtv are rejected once planned.
        let slot0 = h.locate(voter_ids[0]).unwrap().1;
        assert!(h.world_mut(0).command(slot0, "!extend").is_err());
    }
    // Promotion happens at +15s; drive paced post-promotion transfers too.
    wait(&mut h, now + seconds(16), |h| h.head(0) != Some(0))?;
    let new_head = h.head(0).context("promoted head")?;
    for step in 17..=22 {
        h.schedule(now + seconds(step))?;
    }
    for (v, &id) in voters.iter_mut().zip(&voter_ids) {
        accept(&mut h, v)?;
        assert_eq!(
            h.locate(id).unwrap().0,
            new_head,
            "every RTV voter must move across multi-wave prewarm"
        );
    }
    for &id in &stayer_ids {
        let (world, slot) = h.locate(id).unwrap();
        assert_eq!(world, 0, "non-voters must remain in overtime");
        assert!(!h.travelling(0, slot));
    }
    Ok(())
}

#[cfg(feature = "postgres")]
fn pg_fleet() -> Result<(Fixture, ServerConfig, carve_db::StorageService)> {
    use carve_db::{FileBlobStore, StorageService};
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
    c.postgres_env = Some("CARVE_TEST_POSTGRES".into());
    c.blob_dir = Some(root.join("blobs"));
    let primary =
        StorageService::postgres(&dsn, FileBlobStore::new(root.join("blobs"))?, &c.mapcycle)?;
    let mut local = Sqlite::open(&c.database)?;
    for (i, name) in c.mapcycle.iter().take(2).enumerate() {
        let directory = 42 + i as u32;
        let mut db = primary.world(name, directory)?;
        let old = local.map(name, directory)?;
        let map = db.map(name, directory)?;
        db.replace_zones(map, &local.zones(old)?)?;
    }
    primary.observe_drained(|| Ok(()))?;
    Ok((f, c, primary))
}

#[test]
fn transfer_admission_panic_leaves_sibling_channels_and_exchange_budgets_intact() -> Result<()> {
    let (_f, mut c) = fleet()?;
    c.hub.channels[1].presence = Presence::AlwaysHot;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let mut user = connect(&mut h, 0, "source", None)?;
    let mut sibling = connect(&mut h, 0, "sibling", None)?;
    let id = sid(&user)?;
    h.navigate(id, Navigate::Channel(2), Instant::now())?;
    pump(&mut h, &mut user, 6, None)?;
    let destination = user.transition().context("missing prepare")?.destination;
    user.prepared(world::Prepared {
        destination,
        ready: true,
    })?;
    pump(&mut h, &mut user, 6, None)?;
    assert_eq!(
        user.transition().context("missing commit")?.phase,
        Phase::Commit
    );
    h.assert_isolated_join_panic(id, destination)?;
    let before = sibling.stats().snapshots;
    pump(&mut h, &mut sibling, 6, None)?;
    assert!(sibling.stats().snapshots > before);
    assert_eq!(h.locate(id).map(|p| p.0), h.head(0));
    assert_eq!(h.traffic().transfers, 0);
    Ok(())
}

#[test]
fn extend_vote_adds_the_same_time_up_to_the_timer_limit() -> Result<()> {
    for duration in [901, 65_535] {
        let (_f, mut c) = fleet()?;
        c.hub.channels.truncate(1);
        c.hub.channels[0].lease_offset = 0;
        c.hub.rotation_seconds = duration;
        let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
        let p = h.world_mut(0).join("test", false)?;
        let viewer = h.world(0).session(p).context("viewer")?.runner.id;
        let t = h.channel(0).lease.context("lease")? - seconds(180);
        h.schedule(t)?;
        let prompt = h.world(0).vote_prompt(viewer).context("vote")?;
        assert_eq!(prompt.options[0].label.as_str(), "Yes · Extend +10:00");
        h.world_mut(0).command(p, "!1")?;
        h.schedule(t)?;
        assert_eq!(h.channel(0).lease, Some(t + seconds(780)));
        assert_eq!(h.world(0).map_timer.seconds, 780);
        assert!(
            h.world(0)
                .session(p)
                .context("winner")?
                .runner
                .latest_notice()
                .text
                .ends_with("+10:00")
        );
    }
    Ok(())
}

#[test]
fn automatic_stages_expire_without_a_simulation_tick_and_ineligible_heads_do_no_rebuilds()
-> Result<()> {
    for active in [true, false] {
        let (_f, mut c) = fleet()?;
        c.hub.channels.truncate(1);
        c.hub.channels[0].pool = if active {
            Pool::NamedCycle(vec![
                "bhop_2easy".into(),
                "bhop_eazy_v2".into(),
                "bhop_lego2".into(),
            ])
        } else {
            Pool::Fixed("bhop_2easy".into())
        };
        let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
        let p = h.world_mut(0).join("test", false)?;
        let viewer = h.world(0).session(p).context("viewer")?.runner.id;
        let t = h.channel(0).lease.context("lease")? - seconds(180);
        h.schedule(t)?;
        let count = allocation_counter::measure(|| {
            for _ in 0..100 {
                h.rotate(0, t).unwrap();
            }
        });
        assert_eq!(count.count_total, 0);
        assert_eq!(h.channel(0).candidate_builds, 1);
        assert_eq!(h.world(0).vote_prompt(viewer).is_some(), active);
        if active {
            h.schedule(t + seconds(29))?;
            assert!(h.world(0).vote_prompt(viewer).context("extend")?.extend);
            h.schedule(t + seconds(30))?;
            assert!(!h.world(0).vote_prompt(viewer).context("map")?.extend);
            h.schedule(t + seconds(60))?;
            assert!(h.world(0).vote_prompt(viewer).is_none());
            h.world_mut(0).command(p, "!nextmap")?;
            assert!(
                h.world(0)
                    .session(p)
                    .unwrap()
                    .runner
                    .latest_notice()
                    .text
                    .contains("bhop_eazy_v2")
            );
        }
        assert_eq!(h.status(0).traffic.ticks, 0);
    }
    Ok(())
}

#[test]
fn rtv_winner_and_consent_survive_tail_delay_and_failed_preload() -> Result<()> {
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    let now = Instant::now();
    add(&mut h, 2, Lifecycle::Active)?;
    let stayer = h.world_mut(1).join("stayer", false)?;
    h.detach(1, now)?;
    let p = h.world_mut(0).join("voter", false)?;
    h.world_mut(0).command(p, "!nominate epsilon")?;
    h.world_mut(0).command(p, "!rtv")?;
    h.schedule(now)?;
    let selected = h.channel(0);
    let due = selected.due.context("delay")?;
    assert_eq!(due, now + seconds(300));
    assert!(selected.election.is_some());
    assert_eq!(selected.voters, Some(1));
    h.world_mut(1).leave(stayer);
    let path = f.0.join(format!("{}.cvmap-sim", MAPS[3]));
    let original = fs::read(&path)?;
    fs::write(&path, b"broken fixture")?;
    let t = now + GRACE;
    wait(&mut h, t, |h| h.snapshot().loading)?;
    wait(&mut h, t, |h| !h.snapshot().loading)?;
    assert_eq!(h.snapshot().worlds, 1);
    assert_eq!(h.channel(0).voters, Some(1));
    assert_eq!(h.channel(0).election, selected.election);
    assert_eq!(h.channel(0).due, Some(due));
    assert!(h.world_mut(0).command(p, "!extend").is_err());
    fs::write(&path, original)?;
    wait(&mut h, t + seconds(10), |h| h.channel(0).ready.is_some())?;
    h.schedule(due)?;
    assert_eq!(h.world(h.head(0).context("head")?).arena.name, MAPS[3]);
    assert!(h.channel(0).due.is_none());
    Ok(())
}

#[test]
fn elected_missing_map_unlocks_after_three_failed_loads() -> Result<()> {
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    let p = h.world_mut(0).join("voter", false)?;
    h.world_mut(0).command(p, "!nominate epsilon")?;
    h.world_mut(0).command(p, "!rtv")?;
    fs::write(
        f.0.join(format!("{}.cvmap-sim", MAPS[3])),
        b"broken fixture",
    )?;
    let start = Instant::now();
    for n in 0..3 {
        let t = start + seconds(n * 10);
        wait(&mut h, t, |h| h.snapshot().loading)?;
        wait(&mut h, t, |h| !h.snapshot().loading)?;
        if n < 2 {
            assert!(h.channel(0).due.is_some());
            assert!(h.world_mut(0).command(p, "!extend").is_err());
        } else {
            assert_eq!(
                h.channel(0).lease,
                Some(t + seconds(h.config().rotation_seconds))
            );
        }
    }
    assert!(h.channel(0).due.is_none());
    assert!(h.channel(0).election.is_none());
    h.schedule(start + seconds(31))?;
    assert!(!h.snapshot().loading);
    h.world_mut(0).command(p, "!extend")?;
    Ok(())
}

#[test]
fn elected_public_map_conflict_releases_the_ballot_immediately() -> Result<()> {
    let (_f, mut c) = fleet()?;
    c.hub.channels.truncate(2);
    c.hub.channels[0].pool = Pool::NamedCycle(vec![
        "bhop_2easy".into(),
        "bhop_eazy_v2".into(),
        "bhop_lego2".into(),
    ]);
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let p = h.world_mut(0).join("voter", false)?;
    h.world_mut(0).command(p, "!nominate lego2")?;
    h.world_mut(0).command(p, "!rtv")?;
    let now = Instant::now();
    let other = h.load(1, "bhop_lego2")?;
    h.mount(1, other, Lifecycle::Active, now)?;
    h.schedule(now)?;
    assert!(h.channel(0).due.is_none() && h.channel(0).election.is_none());
    assert_eq!(
        h.channel(0).lease,
        Some(now + seconds(h.config().rotation_seconds))
    );
    assert!(!h.snapshot().loading);
    h.world_mut(0).command(p, "!nominate eazy_v2")?;
    h.world_mut(0).command(p, "!rtv")?;
    h.schedule(now + seconds(11))?;
    assert!(h.channel(0).election.is_some() && h.channel(0).due.is_some());
    Ok(())
}
