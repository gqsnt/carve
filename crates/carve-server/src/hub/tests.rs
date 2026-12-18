mod channels;
#[cfg(feature = "postgres")]
mod durability;
mod floor_hub;
mod seek;
use super::*;
use carve_bsp::{
    Entities, Mat3, Model,
    collision::{
        CollisionBuilder, Level, SOLID,
        cooked::{self, Provenance, Source},
    },
};
use carve_db::{AdminPort, BoardReader, MediaReader};
use carve_net::Remote;
use carve_sim::{Bounds, UserCmd, Vec3, game::Pose};
use std::{fs, path::PathBuf};

struct Fixture(PathBuf);
const MAPS: [&str; 4] = ["bhop_alpha", "bhop_beta", "surf_delta", "bhop_epsilon"];
impl Fixture {
    fn new() -> Result<Self> {
        Self::with_maps(&MAPS)
    }
    fn with_maps(maps: &[&str]) -> Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../scratch")
            .join(format!(
                "hub-{}-{seq}-{}",
                std::process::id(),
                std::time::UNIX_EPOCH.elapsed()?.as_nanos()
            ));
        fs::create_dir_all(&dir)?;
        let mut db = Sqlite::open(dir.join("hub.sqlite"))?;
        for (i, name) in maps.iter().enumerate() {
            let directory = i as u32 + 42;
            let mut b = CollisionBuilder::default();
            let bounds = Bounds::new(Vec3::splat(-30000.), Vec3::new(30000., 30000., 0.));
            b.cuboid(bounds, SOLID, 0)?;
            let mut collision = b.finish();
            collision.content.map_sha256 = [directory as u8; 32];
            let level = Level {
                collision,
                entities: Entities::parse(
                    br#"{ "classname" "worldspawn" }
                { "classname" "info_player_terrorist" "origin" "0 0 1" }"#
                        .to_vec(),
                )?,
                models: vec![Model {
                    bounds,
                    origin: Vec3::ZERO,
                    rotation: Mat3::IDENTITY,
                    head: -1,
                    faces: 0..0,
                    entity: Some(0),
                }],
            };
            fs::write(
                dir.join(format!("{name}.cvmap-sim")),
                cooked::cook(
                    &level,
                    Source {
                        directory,
                        gameplay: 99,
                        supplement: 0,
                    },
                    Provenance::LocalCache,
                )?,
            )?;
            let map = db.map(name, directory)?;
            use carve_db::{Zone, ZoneKind};
            let zone = |x, kind| Zone {
                kind,
                number: u16::from(kind != ZoneKind::Start),
                branch: 0,
                track: 0,
                brush: 0,
                meta: Default::default(),
                spawn: (kind == ZoneKind::Start).then_some(Pose {
                    position: Vec3::Z,
                    ..Pose::default()
                }),
                bounds: Bounds::point(Vec3::new(x, 0., 32.)).expand(Vec3::new(1., 60., 50.)),
                speed_limit: 350.,
            };
            db.replace_zones(
                map,
                &[
                    zone(0., ZoneKind::Start),
                    zone(140., ZoneKind::Checkpoint),
                    zone(1800., ZoneKind::Finish),
                ],
            )?;
        }
        Ok(Self(dir))
    }
    fn config(&self) -> ServerConfig {
        ServerConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            database: self.0.join("hub.sqlite"),
            maps_dir: self.0.clone(),
            cache_enabled: false,
            mapcycle: MAPS.map(str::to_owned).into(),
            hub: Config {
                enabled: true,
                capacity: 128,
                key_file: self.0.join("id.seed"),
                rotation_seconds: 3600,
                rally_enabled: true,
                countdown_seconds: 1,
                ..Default::default()
            },
            ..Default::default()
        }
    }
    fn hub(&self) -> Result<Hub> {
        Hub::bind(self.config().prepare(None, None)?)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn add(h: &mut Hub, index: usize, state: Lifecycle) -> Result<u32> {
    let load = h.reserve(
        h.channels[0].target.clone(),
        MAPS[index].into(),
        Purpose::Rotate(0),
        None,
    )?;
    let server = h.rotation.load_world(&load.name, &load.target, None)?;
    h.attach(server, load, state, Instant::now())
}
fn connect(h: &mut Hub, i: usize, name: &str, prior: Option<&auth::Resume>) -> Result<Remote> {
    connect_with(h, i, name, prior, None)
}
fn connect_with(
    h: &mut Hub,
    i: usize,
    name: &str,
    prior: Option<&auth::Resume>,
    ticket: Option<&auth::Ticket>,
) -> Result<Remote> {
    let addr = h.local_addr()?;
    let source = prior
        .and_then(|r| r.session_id())
        .and_then(|id| h.grants.get(&id))
        .and_then(|g| h.find(g.epoch))
        .or_else(|| h.gravity())
        .context("no public landing")?;
    let arena = h.worlds[source].game.server.arena.clone();
    let mut client = thread::scope(|s| {
        let worker = s.spawn(move || {
            Remote::connect_resume(
                addr,
                name,
                arena.identity,
                &arena.map,
                ticket,
                prior,
                || true,
            )
        });
        let start = Instant::now();
        while !worker.is_finished() {
            h.step(Instant::now())?;
            ensure!(start.elapsed() < seconds(7), "Hub connection timed out");
            thread::yield_now()
        }
        worker.join().ok().context("client panicked")?
    })?;
    if prior.is_none() && source != i {
        travel(h, &mut client, Navigate::World(h.worlds[i].epoch()))?;
    }
    Ok(client)
}
fn travel(h: &mut Hub, r: &mut Remote, nav: Navigate) -> Result<()> {
    r.navigate(nav)?;
    pump(h, r, 12, None)?;
    let offer = r.transition().context("missing travel prepare")?;
    ensure!(offer.phase == Phase::Prepare, "expected prepare");
    r.prepared(world::Prepared {
        destination: offer.destination,
        ready: true,
    })?;
    pump(h, r, 8, None)?;
    ensure!(
        r.transition().is_some_and(|p| p.phase == Phase::Commit),
        "expected commit"
    );
    complete(h, r, Instant::now)
}
fn complete(h: &mut Hub, r: &mut Remote, now: impl Fn() -> Instant) -> Result<()> {
    let offer = r.transition().context("missing commit")?;
    let i = h
        .find(offer.destination.world_epoch)
        .context("destination lost")?;
    let arena = h.worlds[i].game.server.arena.clone();
    let start = Instant::now();
    loop {
        if r.poll_commit(&arena.map, offer)? {
            return Ok(());
        }
        h.poll(now())?;
        h.transfers(now());
        ensure!(start.elapsed() < seconds(2), "commit timed out");
        thread::yield_now()
    }
}

#[test]
fn cancelled_enter_rolls_back_on_original_route() -> Result<()> {
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    add(
        &mut h,
        1,
        Lifecycle::Active {
            lease: Instant::now() + seconds(60),
        },
    )?;
    let mut r = connect(&mut h, 0, "guest", None)?;
    let token = r.audio_session();
    h.prepare(0, 0, 1, false, None, Instant::now())?;
    pump(&mut h, &mut r, 6, None)?;
    let destination = r.transition().context("prepare")?.destination;
    r.prepared(world::Prepared {
        destination,
        ready: true,
    })?;
    pump(&mut h, &mut r, 6, None)?;
    let offer = r.transition().context("commit")?;
    let arena = h.worlds[1].game.server.arena.clone();
    assert!(!r.poll_commit(&arena.map, offer)?);
    h.worlds[0].game.peers[0].as_mut().unwrap().travel = None;
    let start = Instant::now();
    while r.transition().is_some() {
        h.poll(Instant::now())?;
        h.transfers(Instant::now());
        assert!(!r.poll_commit(&arena.map, offer)?);
        ensure!(start.elapsed() < seconds(2), "cancel timed out");
        thread::yield_now();
    }
    assert!(r.transition().is_none());
    let before = r.stats().snapshots;
    pump(&mut h, &mut r, 6, None)?;
    assert!(r.stats().snapshots > before);
    assert_eq!(h.traffic().transfers, 0);
    assert_eq!(token, r.audio_session());
    Ok(())
}
fn pump(h: &mut Hub, r: &mut Remote, ticks: u32, command: Option<&str>) -> Result<()> {
    let i = r
        .resume()
        .and_then(|p| p.session_id())
        .and_then(|id| h.locate(id))
        .map(|(i, _)| i)
        .or_else(|| h.index(&r.info.map))
        .context("map")?;
    let arena = h.worlds[i].game.server.arena.clone();
    for n in 0..ticks {
        let prev = h.traffic().received;
        r.step(
            &arena.map,
            UserCmd::default(),
            if n == 0 {
                command.and_then(|s| Text::from(s).ok())
            } else {
                None
            },
        )?;
        let wait = Instant::now();
        while h.traffic().received == prev {
            h.poll(Instant::now())?;
            ensure!(wait.elapsed() < seconds(2), "pump server receive timed out");
            thread::yield_now();
        }
        let now = Instant::now();
        for w in &mut h.worlds {
            w.next = now
        }
        h.step(now)?;
        r.poll(&arena.map)?;
    }
    Ok(())
}
fn await_ready(h: &mut Hub, id: u32, expected: bool) -> Result<()> {
    let start = Instant::now();
    loop {
        let now = Instant::now();
        h.step(now)?;
        if h.worlds.iter().any(|w| w.epoch() == id) == expected && h.job.is_none() {
            break;
        }
        ensure!(start.elapsed() < seconds(5), "map worker did not finish");
        thread::yield_now();
    }
    Ok(())
}
#[test]
fn signed_transfer_cross_world_spectate_and_party_follow() -> Result<()> {
    let dir = Fixture::new()?;
    let mut hub = dir.hub()?;
    add(
        &mut hub,
        1,
        Lifecycle::Active {
            lease: Instant::now() + seconds(60),
        },
    )?;
    let mut runner = connect(&mut hub, 1, "athlete", None)?;
    hub.worlds[1].state = Lifecycle::Overtime {
        since: Instant::now(),
    };
    let target = runner.resume().unwrap().session_id().unwrap();
    let mut watcher = connect(&mut hub, 0, "camera", None)?;
    let session = watcher.resume().unwrap().session_id().unwrap();
    let account = hub.worlds[0].game.server.session(0).unwrap().runner.id;
    pump(
        &mut hub,
        &mut runner,
        15,
        Some(&format!("!party invite #{session}")),
    )?;
    pump(&mut hub, &mut watcher, 15, Some("!party accept"))?;
    assert_eq!(watcher.personal().unwrap().party[0].session, target);
    pump(
        &mut hub,
        &mut watcher,
        12,
        Some(&format!("!spec #{target}")),
    )?;
    let plan = watcher.transition().context("no Prepare")?;
    assert_eq!(plan.phase, Phase::Prepare);
    watcher.prepared(world::Prepared {
        destination: plan.destination,
        ready: true,
    })?;
    pump(&mut hub, &mut watcher, 7, None)?;
    assert_eq!(watcher.transition().unwrap().phase, Phase::Commit);
    let mut joined = watcher;
    let route = joined.audio_session();
    complete(&mut hub, &mut joined, Instant::now)?;
    assert_eq!(route, joined.audio_session());
    println!("signed commit session={session} route_unchanged=true");
    pump(&mut hub, &mut joined, 14, None)?;
    assert_eq!(joined.resume().unwrap().session_id().unwrap(), session);
    assert_eq!(joined.view().focus, Some(target));
    assert_eq!(hub.population(), 2);
    assert!(hub.worlds[0].game.server.lookup(session).is_none());
    assert_eq!(
        hub.worlds[1].game.server.session(1).unwrap().runner.id,
        account
    );
    assert_eq!(joined.personal().unwrap().party.len(), 2);
    assert!(hub.metrics().contains("carve_world_egress_bytes_total"));
    let stats = hub.traffic();
    assert_eq!((stats.joined, stats.transfers, stats.exchanges), (2, 2, 2));
    assert!(stats.context_updates >= stats.joined + stats.transfers);
    assert!(
        stats.snapshots > 20
            && stats.sent > stats.snapshots
            && stats.bytes_sent > 0
            && stats.send_errors == 0
    );
    Ok(())
}

#[test]
fn crash_rebind_and_persisted_key_rolling_restart() -> Result<()> {
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    let mut r = connect(&mut h, 0, "traveller", None)?;
    let session = r.resume().unwrap().session_id().unwrap();
    let grant = r.resume().cloned().unwrap();
    let slot = h.worlds[0].game.server.lookup(session).context("runner")?;
    h.worlds[0]
        .game
        .server
        .session_mut(slot)
        .unwrap()
        .runner
        .player
        .position
        .x = 456.;
    let prior = h.worlds[0].game.peers[slot].as_mut().unwrap();
    prior.last = Instant::now() - seconds(119);
    h.worlds[0].game.tick(Instant::now());
    assert_eq!(h.population(), 1);
    let again = connect(&mut h, 0, "traveller", Some(&grant))?;
    assert_eq!(again.resume().unwrap().session_id().unwrap(), session);
    assert_eq!(again.view().player.position.x, 456.);
    let prev = h.traffic().received;
    r.disconnect();
    let wait = Instant::now();
    while h.traffic().received == prev {
        h.step(Instant::now())?;
        ensure!(wait.elapsed() < seconds(2), "stale disconnect timed out");
        thread::yield_now();
    }
    assert_eq!(h.population(), 1);
    drop(h);
    let mut backup = f.hub()?;
    assert_eq!(backup.public_key(), grant.server());
    let live = connect(&mut backup, 0, "traveller", again.resume())?;
    assert_eq!(live.resume().unwrap().session_id().unwrap(), session);
    let other = Fixture::new()?;
    let mut wrong = other.hub()?;
    assert!(connect(&mut wrong, 0, "traveller", Some(&grant)).is_err());
    Ok(())
}

#[test]
fn new_client_required_before_any_key_or_admission_work() -> Result<()> {
    let f = Fixture::new()?;
    let mut c = f.config();
    c.hub.min_version = carve_net::VERSION + 1;
    let mut hub = Hub::bind(c.prepare(None, None)?)?;
    let error = connect(&mut hub, 0, "old", None)
        .err()
        .context("old protocol accepted")?;
    assert!(error.to_string().contains("Upgrade Carve"), "{error}");
    assert_eq!(hub.worlds[0].game.traffic.exchanges, 0);
    assert_eq!(hub.population(), 0);
    Ok(())
}

#[test]
fn rotate_back_to_occupied_overtime_promotes_existing_world_and_only_one_electorate() -> Result<()>
{
    let dir = Fixture::new()?;
    let mut h = dir.hub()?;
    let now = Instant::now();
    let first = h.worlds[0].id;
    let second = add(
        &mut h,
        1,
        Lifecycle::Active {
            lease: now + seconds(10),
        },
    )?;
    let _a = connect(&mut h, 0, "grinder", None)?;
    let _b = connect(&mut h, 1, "rally", None)?;
    h.promote(0, 1, now)?;
    assert!(matches!(h.worlds[0].state, Lifecycle::Overtime { .. }));
    assert_eq!(h.worlds[1].id.generation, second);
    let _ = h.worlds[0].game.server.command(0, "!rtv");
    assert!(h.worlds[0].game.server.host.requested_change().is_none());
    h.channels[0].planned = Some(RotationPlan {
        map: MAPS[0].into(),
        due: now,
        ack: None,
        ready: None,
    });
    h.rotate(0, now)?;
    h.rotate(0, now)?;
    assert!(h.worlds[0].state.active());
    assert_eq!(h.worlds[0].id, first);
    assert_eq!(h.worlds.len(), 2);
    assert!(
        add(
            &mut h,
            0,
            Lifecycle::Overtime {
                since: Instant::now()
            }
        )
        .is_err()
    );
    assert_eq!(h.worlds.iter().filter(|w| w.state.active()).count(), 1);
    Ok(())
}

#[test]
fn resource_ceiling_defers_load_and_invalid_map_rolls_back() -> Result<()> {
    let dir = Fixture::new()?;
    let mut c = dir.config();
    c.hub.max_worlds = 2;
    c.hub.rally_enabled = false;
    let mut h = Hub::bind(c.prepare(None, None)?)?;
    let now = Instant::now();
    add(&mut h, 1, Lifecycle::Draining { since: now })?;
    h.channels[0].planned = Some(RotationPlan {
        map: MAPS[2].into(),
        due: now,
        ack: None,
        ready: None,
    });
    h.schedule(now)?;
    assert!(h.job.is_none() && h.channels[0].planned.is_some());
    fs::write(dir.0.join(format!("{}.cvmap-sim", MAPS[2])), b"corrupt")?;
    let start = Instant::now();
    while h.job.is_none() {
        h.schedule(now + GRACE)?;
        ensure!(
            start.elapsed() < seconds(2),
            "retirement never released the slot"
        );
        thread::yield_now();
    }
    assert!(h.retiring.is_empty());
    let generation = h.next_generation;
    await_ready(&mut h, generation, false)?;
    assert_eq!(h.head(0), Some(0));
    assert_eq!(h.worlds.len(), 1);
    assert!(h.channels[0].planned.is_none());
    Ok(())
}

#[test]
fn two_rallies_drop_to_fourteen_finish_without_eviction() -> Result<()> {
    let dir = Fixture::new()?;
    let mut h = dir.hub()?;
    let now = Instant::now();
    for n in 0..61 {
        h.worlds[0].game.server.join(&format!("runner{n}"), false)?;
    }
    for i in [0, 1] {
        let id = h.worlds[0].game.server.session(i).unwrap().session;
        h.enqueue(id, MAPS[i + 1], now)?;
    }
    h.rallies.budget(now - seconds(3), 61);
    h.schedule(now)?;
    let generation = h.next_generation;
    await_ready(&mut h, generation, true)?;
    await_ready(&mut h, generation + 1, true)?;
    assert_eq!(h.rally_count(), 2);
    for n in 14..61 {
        h.worlds[0].game.server.leave(n)
    }
    h.schedule(now + seconds(4))?;
    assert_eq!(h.population(), 14);
    assert_eq!(h.rally_count(), 2);
    let expiry = h
        .worlds
        .iter()
        .filter_map(|w| match w.state {
            Lifecycle::Active { lease } if w.reservation.slot == Slot::Dynamic => Some(lease),
            _ => None,
        })
        .max()
        .context("missing Rally")?;
    h.schedule(expiry - Duration::from_nanos(1))?;
    assert!(h.rally_count() >= 1);
    h.schedule(expiry)?;
    assert_eq!(h.rally_count(), 0);
    Ok(())
}

#[test]
fn disconnect_mid_transfer_and_failed_prepare_leave_source_intact() -> Result<()> {
    let dir = Fixture::new()?;
    let mut h = dir.hub()?;
    let mut r = connect(&mut h, 0, "late", None)?;
    add(
        &mut h,
        1,
        Lifecycle::Active {
            lease: Instant::now() + seconds(60),
        },
    )?;
    let epoch = h.worlds[1].epoch();
    r.navigate(Navigate::World(epoch))?;
    pump(&mut h, &mut r, 12, None)?;
    let transfer = r.transition().context("prepare")?;
    r.prepared(world::Prepared {
        destination: transfer.destination,
        ready: false,
    })?;
    pump(&mut h, &mut r, 10, None)?;
    assert!(r.transition().is_none());
    assert_eq!(h.worlds[0].population(), 1);
    r.navigate(Navigate::World(epoch))?;
    pump(&mut h, &mut r, 12, None)?;
    assert!(r.transition().is_some());
    let prev = h.traffic().received;
    r.disconnect();
    let wait = Instant::now();
    while h.traffic().received == prev {
        h.step(Instant::now())?;
        ensure!(wait.elapsed() < seconds(2), "disconnect timed out");
        thread::yield_now();
    }
    assert_eq!(h.population(), 0);
    Ok(())
}

#[test]
fn afk_eviction_and_panic_quarantine_do_not_stop_another_world() -> Result<()> {
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    let now = Instant::now();
    add(
        &mut h,
        1,
        Lifecycle::Active {
            lease: now + seconds(500),
        },
    )?;
    let mut active = connect(&mut h, 1, "active", None)?;
    let _idle = connect(&mut h, 0, "idle", None)?;
    h.worlds[0].game.peers[0].as_mut().unwrap().last_active = now - seconds(500);
    h.housekeeping = now;
    h.schedule(now)?;
    assert_eq!(h.worlds[0].population(), 0);
    h.worlds[0].guard(|_| panic!("intentional per-world panic fixture"));
    pump(&mut h, &mut active, 10, None)?;
    assert_eq!(h.worlds.len(), 1);
    assert_eq!(h.head(0), Some(0));
    assert_eq!(h.worlds[0].name(), MAPS[1]);
    assert!(h.worlds[0].game.traffic.ticks >= 10);
    Ok(())
}

#[test]
fn overtime_survives_zone_edit_afk_and_auto_transfer_and_verifies_original_proof() -> Result<()> {
    let dir = Fixture::new()?;
    let issuer = auth::Issuer::generate()?;
    let mut config = dir.config();
    config.auth.issuer = issuer.public_key();
    let mut hub = Hub::bind(config.prepare(None, None)?)?;
    let ticket = issuer.mint(77, "test", "runner", "dev", "carve", auth::now() + 60)?;
    let mut r = connect_with(&mut hub, 0, "runner", None, Some(&ticket))?;
    let _ = add(&mut hub, 1, Lifecycle::Preparing)?;
    let arena = hub.worlds[0].game.server.arena.clone();
    pump(&mut hub, &mut r, 12, None)?;
    let other = hub.worlds[1].id;
    let original = hub.worlds[0].id;
    let now = Instant::now();
    hub.channels[0].planned = Some(RotationPlan {
        map: MAPS[1].into(),
        due: now + seconds(30),
        ack: None,
        ready: None,
    });
    hub.prewarm(0, other.generation, now)?;
    assert!(
        hub.worlds[0].game.peers[0]
            .as_ref()
            .unwrap()
            .travel
            .is_some()
    );
    for _ in 0..50 {
        r.step(
            &arena.map,
            UserCmd {
                forward: 400.,
                ..Default::default()
            },
            None,
        )?;
        let t = Instant::now();
        hub.worlds[0].next = t;
        hub.step(t)?;
        r.poll(&arena.map)?;
    }
    let running = carve_sim::game::Phase::Running;
    assert_eq!(
        hub.worlds[0].game.server.session(0).unwrap().runner.phase(),
        running
    );
    let p = hub.worlds[0].game.peers[0].as_mut().unwrap();
    assert!(p.travel.is_none());
    p.last_active = now - seconds(500);
    hub.housekeeping = now;
    hub.schedule(Instant::now())?;
    assert_eq!(hub.population(), 1);
    let ready = hub.channels[0]
        .planned
        .take()
        .and_then(|p| p.ready)
        .context("missing preload")?;
    assert_eq!(ready, other.generation);
    hub.promote(0, 1, Instant::now())?;
    assert!(matches!(hub.worlds[0].state, Lifecycle::Overtime { .. }));
    assert_eq!(
        hub.worlds[0].game.server.session(0).unwrap().runner.phase(),
        running
    );
    let src = &mut hub.worlds[0].game.server;
    let board = src.session(0).unwrap().runner.board();
    let course = src
        .session(0)
        .unwrap()
        .runner
        .active_course()
        .unwrap()
        .digest();
    assert_eq!(r.client.course().unwrap().rules.digest(), course);
    let mapper = src.join("mapper", true)?;
    src.command(mapper, "!zone autobhop 1")?;
    pump(&mut hub, &mut r, 20, None)?;
    assert_ne!(original.course, hub.worlds[0].id.course);
    assert_eq!(original.generation, hub.worlds[0].id.generation);
    let runner = &hub.worlds[0].game.server.session(0).unwrap().runner;
    assert_eq!(runner.phase(), running);
    assert_eq!(runner.active_layout(), original.course);
    assert_eq!(runner.board(), board);
    assert_eq!(r.client.course().unwrap().rules.digest(), course);
    assert_eq!(hub.worlds[1].id, other);
    for _ in 0..1100 {
        r.step(
            &arena.map,
            UserCmd {
                forward: 400.,
                ..Default::default()
            },
            None,
        )?;
        let t = Instant::now();
        hub.worlds[0].next = t;
        hub.step(t)?;
        r.poll(&arena.map)?;
        if hub.worlds[0].game.server.session(0).unwrap().runner.phase()
            == carve_plugins::Phase::Finished
        {
            break;
        }
    }
    let src = &mut hub.worlds[0].game.server;
    assert_eq!(
        src.session(0).unwrap().runner.phase(),
        carve_plugins::Phase::Finished
    );
    src.flush_records()?;
    let db = Sqlite::open(dir.0.join("hub.sqlite"))?;
    let best = db.best(board, None)?.context("missing protected finish")?;
    let (run, splits, raw) = db.stored_inputs(best.id)?;
    let proof = carve_plugins::cin::verify(&arena.map, &raw)?;
    assert_eq!(run.board, board);
    assert_eq!(proof.run, run);
    assert_eq!(proof.splits, splits);
    assert_eq!(proof.manifest.course_sha256, course);
    assert_eq!(r.client.course().unwrap().rules.digest(), course);
    pump(&mut hub, &mut r, 24, Some("!r"))?;
    let runner = &hub.worlds[0].game.server.session(0).unwrap().runner;
    assert_eq!(runner.active_layout(), hub.worlds[0].id.course);
    assert_ne!(runner.board(), board);
    assert_eq!(
        r.client.course().unwrap().rules.digest(),
        runner.active_course().unwrap().digest()
    );
    assert_eq!(hub.worlds[1].id, other);
    println!(
        "Overtime verified {} ns under original layout, {} anchored checks, new layout active after reset",
        run.elapsed_ns, proof.checkpoints
    );
    Ok(())
}
#[test]
fn world_identity_includes_bonus_edits_even_when_main_is_unchanged() -> Result<()> {
    let dir = Fixture::new()?;
    let mut hub = dir.hub()?;
    let mut r = connect(&mut hub, 0, "runner", None)?;
    pump(&mut hub, &mut r, 12, None)?;
    let old = hub.worlds[0].id;
    let src = &mut hub.worlds[0].game.server;
    let main = src.host.courses().track(0).unwrap().digest();
    let mapper = src.join("mapper", true)?;
    src.command(mapper, "!zone start 1")?;
    pump(&mut hub, &mut r, 20, None)?;
    let world = &hub.worlds[0];
    let courses = world.game.server.host.courses();
    assert!(courses.track(1).is_some());
    assert_eq!(main, courses.track(0).unwrap().digest());
    assert_ne!(world.id.course, old.course);
    assert_eq!(
        WorldId {
            course: old.course,
            ..world.id
        },
        old
    );
    assert_eq!(world.id, WorldId::of(&world.game.server, old.hub)?);
    Ok(())
}
#[test]
fn committed_ban_mid_transfer_refuses_target_before_slot() -> Result<()> {
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    let mut r = connect(&mut h, 0, "subject", None)?;
    let g = add(
        &mut h,
        1,
        Lifecycle::Active {
            lease: Instant::now() + seconds(60),
        },
    )?;
    r.navigate(Navigate::World(g))?;
    pump(&mut h, &mut r, 10, None)?;
    let offer = r.transition().context("missing Prepare")?;
    r.prepared(world::Prepared {
        destination: offer.destination,
        ready: true,
    })?;
    pump(&mut h, &mut r, 10, None)?;
    assert_eq!(r.transition().unwrap().phase, Phase::Commit);
    let src = &mut h.worlds[0].game.server;
    src.set_owners(&[55])?;
    let owner = src.join_as(carve_db::AccountId(55), "issuer", "owner", false)?;
    src.command(owner, "!ban subject 60s ip transfer test")?;
    let start = Instant::now();
    while src.session(0).is_some() {
        src.poll_storage()?;
        ensure!(start.elapsed() < seconds(3), "ban was not projected");
        thread::yield_now()
    }
    let e = connect(&mut h, 1, "subject", r.resume())
        .err()
        .context("banned transfer admitted")?;
    assert!(e.to_string().contains("banned"), "{e}");
    assert_eq!(h.worlds[1].population(), 0);
    Ok(())
}

#[test]
fn blocked_outbox_retries_ack_and_recovers_crash_after_promotion() -> Result<()> {
    for crash in [true, false] {
        let f = Fixture::new()?;
        let mut h = f.hub()?;
        let _r = connect(&mut h, 0, "witness", None)?;
        h.request(MAPS[1])?;
        let start = Instant::now();
        while !matches!(h.channels[0].activation, Some((_, true))) {
            h.schedule(start)?;
            ensure!(start.elapsed() < seconds(4), "no activation");
            thread::yield_now()
        }
        let (seq, _) = h.channels[0].activation.unwrap();
        let db = rusqlite::Connection::open(f.0.join("hub.sqlite"))?;
        let marker: i64 = db.query_row(
            "SELECT activated FROM hub_commands WHERE seq=?",
            [seq],
            |r| r.get(0),
        )?;
        let due = h.channels[0].planned.as_ref().unwrap().due;
        db.execute_batch("BEGIN IMMEDIATE")?;
        h.control.activate(seq)?;
        // The worker is blocked in SQL, followed by a full queue.
        // Require 64 queued heartbeats in addition to the blocked
        // activation. An earlier Full can still include the activation.
        for _ in 0..64 {
            while h.control.population(1).is_err() {
                ensure!(
                    start.elapsed() < seconds(4),
                    "worker did not dequeue activation"
                );
                thread::yield_now()
            }
        }
        assert!(h.control.population(1).is_err());
        h.schedule(due)?;
        let ticks = h.worlds[0].game.traffic.ticks;
        for i in 1..=24 {
            h.step(due + Duration::from_millis(i * 10))?;
        }
        assert!(h.worlds[0].game.traffic.ticks >= ticks + 20);
        assert_eq!(h.channels[0].acknowledge, Some((seq, true)));
        assert_eq!(h.head(0), Some(1));
        db.execute_batch("COMMIT")?;
        if crash {
            // No ACK has reached the worker. Lose all volatile state.
            drop(h);
            h = f.hub()?;
            assert_eq!(h.worlds.len(), 1);
            assert_eq!(h.worlds[0].name(), MAPS[1]);
            assert_eq!(h.next_generation, h.worlds[0].epoch() + 1);
        }
        loop {
            h.schedule(Instant::now())?;
            let applied:i64=db.query_row("SELECT count(*) FROM hub_commands WHERE seq=? AND activated=? AND outcome='applied' AND completed IS NOT NULL",[seq,marker],|r|r.get(0))?;
            if applied == 1 {
                break;
            }
            ensure!(start.elapsed() < seconds(6), "applied ACK did not recover");
            thread::yield_now()
        }
        assert_eq!(h.worlds[h.head(0).unwrap()].name(), MAPS[1]);
        assert!(h.channels[0].planned.is_none() && h.channels[0].pending.is_empty());
        println!("outbox crash={crash} sibling_ticks>=20 activation=1 ack=1");
    }
    Ok(())
}

#[test]
fn persisted_rotation_and_preload_commit_are_live() -> Result<()> {
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    let mut r = connect(&mut h, 0, "rider", None)?;
    h.request(MAPS[1])?;
    let start = Instant::now();
    while r.transition().is_none() {
        pump(&mut h, &mut r, 1, None)?;
        ensure!(start.elapsed() < seconds(4), "no preload offer");
        thread::sleep(Duration::from_millis(1));
    }
    let prepare = r.transition().unwrap();
    assert_eq!(prepare.phase, Phase::Prepare);
    let due = h.channels[0].planned.as_ref().unwrap().due;
    r.prepared(world::Prepared {
        destination: prepare.destination,
        ready: true,
    })?;
    pump(&mut h, &mut r, 6, None)?;
    assert_eq!(r.transition().unwrap().phase, Phase::Prepare);
    while h.head(0) != Some(1) {
        h.schedule(due)?;
        ensure!(
            start.elapsed() < seconds(4),
            "durable rotation not activated"
        );
        thread::yield_now()
    }
    h.transfers(due);
    pump(&mut h, &mut r, 6, None)?;
    assert_eq!(r.transition().unwrap().phase, Phase::Commit);
    assert_eq!(h.head(0), Some(1));
    let mut live = r;
    let map = h.worlds[1].game.server.arena.clone();
    h.poll(Instant::now())?;
    assert!(!live.poll_commit(&map.map, live.transition().unwrap())?);
    let mut lost = [0; MAX_PACKET + 1];
    let wait = Instant::now();
    let n = loop {
        match h.socket.recv_from(&mut lost) {
            Ok((n, _)) => break n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                ensure!(wait.elapsed() < seconds(2), "missing initial commit packet");
                thread::yield_now();
            }
            Err(e) => return Err(e.into()),
        }
    };
    assert_eq!(
        auth::Session::routing(&lost[..n]),
        Some(live.audio_session())
    );
    complete(&mut h, &mut live, Instant::now)?;
    assert_eq!((h.traffic().joined, h.traffic().transfers), (1, 1));
    assert_eq!(live.view().world_epoch, prepare.destination.world_epoch);
    let db = rusqlite::Connection::open(f.0.join("hub.sqlite"))?;
    loop {
        let done:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM hub_commands WHERE outcome='applied' AND completed IS NOT NULL)",[],|r|r.get(0))?;
        if done {
            break;
        }
        ensure!(start.elapsed() < seconds(5), "missing durable Applied");
        thread::yield_now()
    }
    Ok(())
}

#[test]
fn signed_chat_across_worlds_with_untrusted_subscriptions() -> Result<()> {
    use carve_net::chat::{PARTY, WORLD, bit};
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    add(
        &mut h,
        1,
        Lifecycle::Active {
            lease: Instant::now() + seconds(60),
        },
    )?;
    h.worlds[1].game.server.lease_channel("training")?;
    let mut sender = connect(&mut h, 1, "Chris", None)?;
    let mut mate = connect(&mut h, 0, "Sam", None)?;
    let mut outsider = connect(&mut h, 0, "Alex", None)?;
    let peer = mate.resume().unwrap().session_id().unwrap();
    let author = sender.resume().unwrap().session_id().unwrap();
    outsider.subscribe(u64::MAX)?;
    pump(&mut h, &mut outsider, 12, None)?;
    pump(
        &mut h,
        &mut sender,
        14,
        Some(&format!("!party invite #{peer}")),
    )?;
    assert_eq!(sender.channels().resolve("training"), Some(16));
    pump(&mut h, &mut mate, 12, Some("say !party accept"))?;
    assert_eq!(mate.personal().unwrap().party.len(), 2);
    let saw = |h: &Hub, slot: usize, text: &str| {
        h.worlds[0]
            .game
            .server
            .session(slot)
            .unwrap()
            .runner
            .notices()
            .any(|n| n.text.contains(text))
    };
    pump(&mut h, &mut sender, 10, Some("say world only"))?;
    assert!(!saw(&h, 0, "world only") && !saw(&h, 1, "world only"));
    pump(&mut h, &mut sender, 10, Some("say /p confidential"))?;
    assert!(saw(&h, 0, "confidential") && !saw(&h, 1, "confidential"));
    pump(&mut h, &mut mate, 14, None)?;
    let view = mate.view();
    assert_eq!(view.span.author, author);
    assert_eq!(view.span.channel, PARTY);
    assert_eq!(
        view.span.parts(&view.notice.context("party line")?.text),
        Some(("Chris", "confidential"))
    );
    mate.subscribe(bit(WORLD))?;
    pump(&mut h, &mut mate, 12, None)?;
    assert_eq!(
        h.worlds[0].game.server.session(0).unwrap().subscriptions(),
        1 | bit(WORLD)
    );
    pump(&mut h, &mut sender, 8, Some("/hub broadcast"))?;
    assert!(!saw(&h, 0, "broadcast") && saw(&h, 1, "broadcast"));
    pump(&mut h, &mut mate, 8, Some("!party leave"))?;
    mate.subscribe(u64::MAX)?;
    pump(&mut h, &mut mate, 10, None)?;
    pump(&mut h, &mut sender, 8, Some("/p old group"))?;
    assert!(!saw(&h, 0, "old group") && !saw(&h, 1, "old group"));
    Ok(())
}

#[test]
fn signed_group_reconnect_retains_identity_and_release() -> Result<()> {
    let f = Fixture::new()?;
    let mut hub = f.hub()?;
    let mut a = connect(&mut hub, 0, "lead", None)?;
    let mut b = connect(&mut hub, 0, "away", None)?;
    let prior = b.resume().cloned().unwrap();
    let user = prior.session_id().unwrap();
    pump(&mut hub, &mut a, 12, Some("!race"))?;
    pump(&mut hub, &mut b, 12, Some("!race"))?;
    pump(&mut hub, &mut a, 18, Some("!race start"))?;
    pump(&mut hub, &mut b, 8, None)?;
    let before = b.view().group.context("missing grid")?;
    assert!(before.freeze_ticks > 100);
    b.disconnect();
    pump(&mut hub, &mut a, 10, None)?;
    assert_eq!(hub.population(), 1);
    let status = |h: &Hub| {
        h.worlds[0]
            .game
            .server
            .standings(0)
            .unwrap()
            .participant(user)
            .unwrap()
            .status
    };
    assert_eq!(status(&hub), carve_net::group::Status::Away);
    let mut restored = connect(&mut hub, 0, "away", Some(&prior))?;
    pump(&mut hub, &mut restored, 16, None)?;
    assert_eq!(status(&hub), carve_net::group::Status::Ready);
    let current = restored.view().group.unwrap();
    assert_eq!((current.id, current.user), (before.id, user));
    assert!(current.freeze_ticks < before.freeze_ticks);
    let ss = &hub.worlds[0].game.server;
    assert_eq!(
        ss.view(0, 0).unwrap().group.unwrap().freeze_ticks,
        ss.view(1, 0).unwrap().group.unwrap().freeze_ticks
    );
    assert_eq!(
        restored.standings().context("lost standings")?.rows.len(),
        2
    );
    Ok(())
}

#[test]
#[ignore = "32 signed UDP clients, seeding plus every round. Run in release."]
fn signed_32_full_race_and_knockout() -> Result<()> {
    use carve_net::group::{Stage, Status};
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    let mut clients = Vec::new();
    for i in 0..32 {
        clients.push(connect(&mut h, 0, &format!("Rider{i}"), None)?);
    }
    let arena = h.worlds[0].game.server.arena.clone();
    let mut played = 0u32;
    let mut tick =
        |h: &mut Hub, clients: &mut [Remote], op: Option<&str>, everyone: bool| -> Result<()> {
            for (i, c) in clients.iter_mut().enumerate() {
                let line = op
                    .filter(|_| i == 0 || everyone)
                    .and_then(|s| Text::from(s).ok());
                let forward = if c.view().group.is_some() && played > 25 {
                    400.
                } else {
                    0.
                };
                c.step(
                    &arena.map,
                    UserCmd {
                        forward,
                        ..UserCmd::default()
                    },
                    line,
                )?;
            }
            let now = Instant::now();
            h.worlds[0].next = now;
            h.step(now)?;
            for c in clients.iter_mut() {
                c.poll(&arena.map)?;
            }
            played += 1;
            Ok(())
        };
    for kind in ["race", "knockout"] {
        tick(&mut h, &mut clients, Some(&format!("!{kind}")), true)?;
        for _ in 0..35 {
            tick(&mut h, &mut clients, None, false)?;
        }
        for c in &clients {
            assert_eq!(c.standings().context("grid did not arrive")?.rows.len(), 32);
        }
        tick(&mut h, &mut clients, Some(&format!("!{kind} start")), false)?;
        let mut observed = false;
        let mut observed_seed = false;
        let mut observed_round = 0;
        for i in 0..22_000 {
            tick(&mut h, &mut clients, None, false)?;
            let c = &clients[0];
            let g = c.standings().context("lost the grid")?;
            if i == 100 {
                assert!(
                    clients
                        .iter()
                        .all(|c| c.view().group.is_some_and(|g| g.freeze_ticks > 0)
                            && c.view().player.velocity.length_squared() == 0.)
                );
            }
            if g.phase == Stage::Running && g.rows[0].gate > 0 {
                observed = true;
                observed_seed |= g.round == 0;
                observed_round = observed_round.max(g.round);
            }
            if g.phase == Stage::Complete {
                break;
            }
        }
        for _ in 0..22 {
            tick(&mut h, &mut clients, None, false)?;
        }
        let first = clients[0].standings().unwrap();
        assert_eq!(first.phase, Stage::Complete);
        assert!(observed);
        assert_eq!(first.rows[0].status, Status::Winner);
        let mut watching = 0;
        for c in &clients {
            assert_eq!(c.standings().unwrap(), first);
            if c.view().focus == Some(first.rows[0].user) {
                watching += 1;
            }
        }
        if kind == "knockout" {
            assert!(observed_seed);
            assert_eq!((observed_round, watching), (9, 31));
        }
        println!(
            "{kind} 32 signed UDP  round={observed_round} spectators={watching} winner={} ticks={}",
            first.rows[0].user, first.rows[0].ticks
        );
        tick(&mut h, &mut clients, Some(&format!("!{kind} end")), false)?;
        for _ in 0..8 {
            tick(&mut h, &mut clients, None, false)?;
        }
        assert!(clients.iter().all(|c| c.standings().is_none()));
    }
    let t = h.traffic();
    println!("{played} frames  {t:?}");
    assert_eq!(
        (t.io_overflows, t.plugin_errors, t.invalid, t.send_errors),
        (0, 0, 0, 0)
    );
    Ok(())
}

mod soak;

#[test]
fn planted_delay_counts_from_release() -> Result<()> {
    let f = Fixture::new()?;
    let mut hub = f.hub()?;
    let world = &mut hub.worlds[0].game;
    let now = Instant::now();
    world.planted_delay = Duration::from_millis(1);
    let sibling = Duration::from_micros(680);
    let lag = world.released_tick(now, now - sibling);
    assert!(lag >= world.planted_delay + sibling);
    assert_eq!(world.traffic.ticks, 1);
    println!(
        "NEGATIVE delay INVALID release_to_completion_ns={} prior_ns={}",
        lag.as_nanos(),
        sibling.as_nanos()
    );
    Ok(())
}

#[test]
fn landing_500_hidden_last_page_and_300_votes() -> Result<()> {
    let f = Fixture::new()?;
    let mut cfg = f.config();
    cfg.hub.capacity = 500;
    let mut hub = Hub::bind(cfg.prepare(None, None)?)?;
    let mut remote = connect(&mut hub, 0, "reader", None)?;
    let server = &mut hub.worlds[0].game.server;
    for n in 2..=500 {
        server.join(&format!("run-{n}"), false)?;
    }
    assert_eq!(server.online(), 500);
    server.command(0, "!hide on")?;
    assert!(server.view(0, 0).context("viewer")?.hud.hidden);
    let mut ids = std::collections::BTreeSet::new();
    for page in 0..16 {
        let scores = server
            .score_page(0, page, |_| None)
            .context("missing page")?;
        assert_eq!((scores.page(), scores.total), (page, 500));
        for row in scores.slots.iter().flatten() {
            assert!(ids.insert(row.session.0));
        }
    }
    assert_eq!(ids.len(), 500);
    let last = server.session(499).context("last runner")?.session;
    remote.score_page(15)?;
    let wait = Instant::now();
    while remote.scores().is_none() {
        pump(&mut hub, &mut remote, 1, None)?;
        ensure!(wait.elapsed() < seconds(2), "lost last page");
    }
    let board = remote.scores().context("lost last page")?;
    assert_eq!((board.page(), board.pages(), board.total), (15, 16, 500));
    assert_eq!(board.viewer, u8::MAX);
    assert_eq!(board.slots.iter().flatten().count(), 20);
    assert_eq!(board.slots[19].context("500th entry")?.session, last);
    let server = &mut hub.worlds[0].game.server;
    for n in 0..299 {
        server.command(n, "!rtv")?;
    }
    assert!(server.host.requested_change().is_none());
    server.command(299, "!rtv")?;
    assert!(server.host.requested_change().is_some());
    println!("Landing roster 500/500 hidden=true page=16/16 RTV 299=false 300=true");
    Ok(())
}

#[test]
fn moderation_across_worlds_separates_session_and_account_numbers() -> Result<()> {
    use carve_db::AccountId;
    let f = Fixture::new()?;
    let mut hub = f.hub()?;
    add(
        &mut hub,
        1,
        Lifecycle::Overtime {
            since: Instant::now(),
        },
    )?;
    let owner = hub.worlds[0]
        .game
        .server
        .join_as(AccountId(1), "issuer", "owner", false)?;
    hub.worlds[0].game.server.set_owners(&[1])?;
    let first = hub.worlds[1]
        .game
        .server
        .join_as(AccountId(2), "issuer", "first", false)?;
    let id = hub.worlds[1]
        .game
        .server
        .session(first)
        .context("first")?
        .session;
    let second =
        hub.worlds[1]
            .game
            .server
            .join_as(AccountId(id.0.into()), "issuer", "second", false)?;
    let guest = hub.worlds[0].game.server.join("ordinary", false)?;
    let send = |hub: &mut Hub, slot, cmd: &str| -> Result<()> {
        hub.worlds[0].game.server.command(slot, cmd)?;
        hub.drain_commands(Instant::now());
        Ok(())
    };
    send(&mut hub, guest, &format!("!kick #{id} invalid"))?;
    assert_eq!(hub.worlds[1].population(), 2);
    send(&mut hub, owner, &format!("!kick @{id} account"))?;
    assert!(hub.worlds[1].game.server.session(first).is_some());
    assert!(hub.worlds[1].game.server.session(second).is_none());
    send(&mut hub, owner, &format!("!kick #{id} session"))?;
    assert!(hub.worlds[1].game.server.session(first).is_none());
    Ok(())
}

#[test]
#[ignore = "qualification on a host with explicit UDP queue limits"]
fn socket_limits_and_fair_scheduled_release() -> Result<()> {
    let f = Fixture::new()?;
    let mut cfg = f.config();
    cfg.hub.capacity = 500;
    let mut h = Hub::bind(cfg.prepare(None, None)?)?;
    let standalone = Dedicated::bind(h.rotation.load(MAPS[2])?, "127.0.0.1:0".parse()?)?;
    for (name, b) in [("standalone", standalone.buffers()), ("hub", h.buffers())] {
        println!(
            "endpoint={name} requested={} rcvbuf={} sndbuf={} qualified={}",
            b.requested,
            b.receive,
            b.send,
            b.qualified()
        );
        ensure!(b.qualified(), "INVALID effective socket buffers");
    }
    let now = Instant::now();
    add(
        &mut h,
        1,
        Lifecycle::Active {
            lease: now + seconds(60),
        },
    )?;
    for (i, w) in h.worlds.iter_mut().enumerate() {
        w.game.server.join(&format!("actor{i}"), false)?;
        w.next = now;
        w.idle = false;
    }
    h.worlds[0].game.planted_delay = Duration::from_millis(1);
    let probe = UdpSocket::bind("127.0.0.1:0")?;
    let addr = h.local_addr()?;
    for _ in 0..256 {
        probe.send_to(&[0], addr)?;
    }
    h.drain_until(now, Instant::now())?;
    assert_eq!((h.traffic.received, h.traffic.deadline_yields), (0, 1));
    h.step(now)?;
    assert!(h.worlds[1].timings.max >= 1_000_000);
    h.poll(now)?;
    assert_eq!(h.traffic.received, 256);
    let sibling = h.worlds[1].timings.max;
    h.worlds[0].game.planted_delay = Duration::ZERO;
    // Starting 42 ms late on a 10 ms world expires four wall-clock
    // deadlines. Four catch-up steps followed by a fifth must preserve dt.
    let release = h.worlds[0].next;
    let later = release + Duration::from_millis(42);
    h.step(later)?;
    h.step(later)?;
    for world in &h.worlds {
        let t = world.game.traffic;
        assert_eq!(
            (t.late_resets, t.over_budget, t.max_streak, t.ticks),
            (4, 4, 4, 6),
            "{t:?}"
        );
        assert_eq!(world.game.server.clock(), 6);
    }
    println!(
        "overrun=4 late_resets=4 over_budget=4 simulation_ticks=6 sibling_ns={sibling} packets=256/256"
    );
    Ok(())
}

#[test]
#[ignore = "timed retirement witness, dedicated scheduler slice"]
fn delayed_preload_retirement_preserves_sibling_ticks() -> Result<()> {
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    let slow = |name: &str| -> Result<Server> {
        let arena = Arena::open(&f.0.join(format!("{name}.cvmap-sim")), None)?;
        let db = carve_db::delayed(
            Box::new(Sqlite::memory()?),
            name,
            arena.identity.directory,
            Duration::from_millis(120),
        )?;
        Server::new(arena, carve_sim::Physics::BHOP, db)
    };
    let mut abandoned = slow(MAPS[2])?;
    let mut rejected = slow(MAPS[0])?;
    let mut draining = slow(MAPS[1])?;
    let mut lookups = vec![];
    for s in [&mut abandoned, &mut rejected, &mut draining] {
        lookups.push(
            s.host
                .storage()
                .lookup(carve_db::Principal::new("loopback", "test", "retiring")?)?,
        );
    }
    let now = Instant::now();
    let reservation = h.reserve(
        h.channels[0].target.clone(),
        MAPS[1].into(),
        Purpose::Rotate(0),
        None,
    )?;
    draining.set_capacity(h.config().capacity)?;
    h.attach(
        draining,
        reservation,
        Lifecycle::Draining { since: now - GRACE },
        now,
    )?;
    let pending = |h: &Hub, n: usize| {
        h.reserve(
            h.template(SpawnPolicy::Rally)
                .context("missing template")?
                .clone(),
            MAPS[n].into(),
            Purpose::Room {
                caller: SessionId(554),
                previous: None,
            },
            None,
        )
    };
    h.job = Some(Job {
        load: pending(&h, 2)?,
        worker: thread::spawn(move || Ok(abandoned)),
    });
    while h.job.as_ref().is_some_and(|j| !j.worker.is_finished()) {
        thread::yield_now();
    }
    h.worlds[0].game.server.join("sibling", false)?;
    let dt = h.worlds[0].game.info.physics.rate.interval();
    let release = Instant::now();
    let w = &mut h.worlds[0];
    w.next = release;
    w.idle = false;
    rejected.set_capacity(h.config().capacity)?;
    assert!(
        h.attach(rejected, pending(&h, 0)?, Lifecycle::Preparing, release)
            .is_err()
    );
    h.schedule(release)?;
    ensure!(
        h.job.is_none() && h.worlds.len() == 1 && h.retiring.len() == 3,
        "retirement count"
    );
    for i in 0..5 {
        let due = release + i * dt;
        thread::sleep(due.saturating_duration_since(Instant::now()));
        h.step(Instant::now())?;
    }
    let t = h.traffic();
    let pending = lookups
        .iter()
        .map(|l| l.poll())
        .collect::<Result<Vec<_>>>()?;
    ensure!(pending.iter().all(Option::is_none), "missing storage delay");
    assert_eq!((t.ticks, t.late_resets, t.over_budget), (5, 0, 0));
    let max = h.worlds[0].timings.max;
    assert!(u128::from(max) < dt.as_nanos());
    drop(h);
    for l in lookups {
        ensure!(l.poll()?.is_some(), "lost lookup");
    }
    println!("retired=3 delayed_ms=120 siblings=5 late=0 peak_ns={max} drained=3");
    Ok(())
}

#[test]
fn unchanged_saved_zones_skip_compile_and_deletion_compiles_once() -> Result<()> {
    let dir = Fixture::new()?;
    let mut hub = dir.hub()?;
    let server = &mut hub.worlds[0].game.server;
    for i in 0..5 {
        assert_eq!(
            server.join_as(
                AccountId(i as i64 + 1),
                "issuer",
                &format!("runner{i}"),
                false
            )?,
            i
        );
    }
    let board = server.session(0).unwrap().runner.board();
    let mut batch = [None; 5];
    for tick in 1..=10_000 {
        if tick % 1000 == 1 {
            for i in 0..5 {
                server.command(i, "!r")?;
            }
        }
        for (i, p) in batch.iter_mut().enumerate() {
            *p = Some(carve_net::TickInput {
                tick,
                input: carve_net::Input {
                    view_epoch: server.session(i).unwrap().runner.view_epoch,
                    cmd: UserCmd {
                        forward: 400.,
                        ..Default::default()
                    },
                },
                line: None,
                missing: false,
            });
        }
        let stats = server.tick(&batch);
        assert_eq!((stats.players, stats.errors), (5, 0));
    }
    server.flush_records()?;
    let file = dir.0.join("hub.sqlite");
    let records = rusqlite::Connection::open(&file)?;
    assert_eq!(
        records.query_row(
            "SELECT count(*) FROM runs WHERE map=? AND stage=0",
            [board.map.0],
            |r| r.get::<_, i64>(0)
        )?,
        50
    );
    let mut db = Sqlite::open(&file)?;
    let zones = db.zones(board.map)?;
    assert!(!zones.is_empty());
    db.replace_zones(board.map, &zones)?;
    server
        .host
        .refresh_courses(&server.arena.map, server.arena.identity.directory)?;
    assert_eq!(server.host.courses_compiled(), 0);
    db.replace_zones(board.map, &[])?;
    let start = Instant::now();
    while server.host.courses_compiled() == 0 {
        server.poll_storage()?;
        ensure!(start.elapsed() < seconds(2), "missing deletion");
        thread::sleep(Duration::from_millis(2));
    }
    for _ in 0..16 {
        server
            .host
            .refresh_courses(&server.arena.map, server.arena.identity.directory)?;
    }
    assert_eq!(server.host.courses_compiled(), 1);
    assert_ne!(
        server.host.courses().source,
        carve_plugins::courses::Source::Saved
    );
    println!("ticks=10000 finishes=50 courses_compiled=0 deletion=1");
    Ok(())
}
