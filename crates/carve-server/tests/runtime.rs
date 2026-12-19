#![cfg(feature = "test-support")]
//! End-to-end tests use real sockets and the production scheduler.
mod fixtures;
mod runtime {
    use super::*;
    mod channels;
    #[cfg(feature = "postgres")]
    mod durability;
    mod floor_hub;
    mod seek;
    mod soak;
}

use anyhow::{Context, Result, ensure};
use carve_db::{AccountId, AdminPort, BoardReader, Sqlite};
use carve_net::{
    Remote, SessionId, Text, TickInput, auth,
    world::{self, Navigate, Phase},
};
use carve_server::{
    Arena, Server, ServerConfig, ServerRuntime, Session, World,
    runtime::{GRACE, Lifecycle, WorldId},
    test_support::RuntimeHarness,
};
use carve_sim::UserCmd;
use fixtures::{Fixture, MAPS};
use std::{
    fs,
    net::UdpSocket,
    thread,
    time::{Duration, Instant},
};

fn seconds(n: u32) -> Duration {
    Duration::from_secs(u64::from(n))
}
impl Fixture {
    fn hub(&self) -> Result<RuntimeHarness> {
        RuntimeHarness::bind(self.config().prepare(None, None)?)
    }
}
fn add(h: &mut RuntimeHarness, index: usize, state: Lifecycle) -> Result<u32> {
    let w = h.load(0, MAPS[index])?;
    h.mount(0, w, state, Instant::now())
}
fn connect(
    h: &mut RuntimeHarness,
    i: usize,
    name: &str,
    prior: Option<&auth::Resume>,
) -> Result<Remote> {
    connect_with(h, i, name, prior, None)
}
fn connect_with(
    h: &mut RuntimeHarness,
    i: usize,
    name: &str,
    prior: Option<&auth::Resume>,
    ticket: Option<&auth::Ticket>,
) -> Result<Remote> {
    let addr = h.local_addr()?;
    let source = h.arrival(prior).context("no public landing")?;
    let arena = h.world(source).arena.clone();
    let mut client = thread::scope(|s| {
        let trust = auth::HubTrust::Pinned(vec![h.public_key()]);
        let worker = s.spawn(move || {
            Remote::connect_resume(
                addr,
                name,
                arena.identity,
                &arena.map,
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
        while !worker.is_finished() {
            h.step(Instant::now())?;
            ensure!(
                start.elapsed() < seconds(7),
                "RuntimeHarness connection timed out"
            );
            thread::yield_now()
        }
        worker.join().ok().context("client panicked")?
    })?;
    if prior.is_none() && source != i {
        travel(h, &mut client, Navigate::World(h.status(i).id.generation))?;
    }
    Ok(client)
}
fn travel(h: &mut RuntimeHarness, r: &mut Remote, nav: Navigate) -> Result<()> {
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
fn complete(h: &mut RuntimeHarness, r: &mut Remote, now: impl Fn() -> Instant) -> Result<()> {
    let offer = r.transition().context("missing commit")?;
    let i = h
        .find(offer.destination.world_epoch)
        .context("destination lost")?;
    let arena = h.world(i).arena.clone();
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
    h.navigate(
        r.resume().unwrap().session_id().unwrap(),
        Navigate::World(h.status(1).id.generation),
        Instant::now(),
    )?;
    pump(&mut h, &mut r, 6, None)?;
    let destination = r.transition().context("prepare")?.destination;
    r.prepared(world::Prepared {
        destination,
        ready: true,
    })?;
    pump(&mut h, &mut r, 6, None)?;
    let offer = r.transition().context("commit")?;
    let arena = h.world(1).arena.clone();
    assert!(!r.poll_commit(&arena.map, offer)?);
    h.cancel_travel(0, 0)?;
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
fn pump(h: &mut RuntimeHarness, r: &mut Remote, ticks: u32, command: Option<&str>) -> Result<()> {
    let i = r
        .resume()
        .and_then(|p| p.session_id())
        .and_then(|id| h.locate(id))
        .map(|(i, _)| i)
        .or_else(|| {
            h.worlds()
                .position(|(_, _, name, _)| name == r.info.map.as_str())
        })
        .context("map")?;
    let arena = h.world(i).arena.clone();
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
        h.release_all(now);
        h.advance_to(now)?;
        r.poll(&arena.map)?;
    }
    Ok(())
}
fn await_ready(h: &mut RuntimeHarness, id: u32, expected: bool) -> Result<()> {
    let start = Instant::now();
    loop {
        let now = Instant::now();
        h.step(now)?;
        if h.find(id).is_some() == expected && !h.snapshot().loading {
            break;
        }
        ensure!(start.elapsed() < seconds(5), "map worker did not finish");
        thread::yield_now();
    }
    Ok(())
}
#[test]
fn signed_transfer_cross_world_spectate_preserves_route_and_identity() -> Result<()> {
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
    hub.detach(1, Instant::now());
    let target = runner.resume().unwrap().session_id().unwrap();
    let mut watcher = connect(&mut hub, 0, "camera", None)?;
    let session = watcher.resume().unwrap().session_id().unwrap();
    let account = hub.world(0).session(0).unwrap().runner.id;
    pump(&mut hub, &mut runner, 15, None)?;
    pump(&mut hub, &mut watcher, 15, None)?;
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
    assert!(hub.world(0).lookup(session).is_none());
    assert_eq!(hub.world(1).session(1).unwrap().runner.id, account);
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
    let slot = h.world(0).lookup(session).context("runner")?;
    h.world_mut(0)
        .session_mut(slot)
        .unwrap()
        .runner
        .player
        .position
        .x = 456.;
    h.last_seen(0, slot, Instant::now() - seconds(119))?;
    h.tick(0, Instant::now());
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
    assert!(RuntimeHarness::bind(c.prepare(None, None)?).is_err());
    let mut hub = f.hub()?;
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    socket.connect(hub.local_addr()?)?;
    socket.set_read_timeout(Some(seconds(2)))?;
    let mut hello = carve_net::encode::hello(
        0,
        carve_net::Hello::new(3, hub.status(0).info.identity, "old".try_into()?),
    )
    .unwrap();
    hello[13..15].copy_from_slice(&[18, 18]);
    hello[15..19].copy_from_slice(&0xfffu32.to_le_bytes());
    let n = hello.len() - 4;
    let crc = crc32fast::hash(&hello[..n]);
    hello[n..].copy_from_slice(&crc.to_le_bytes());
    socket.send(&hello)?;
    hub.poll(Instant::now())?;
    let mut packet = [0; carve_net::MAX_PACKET];
    let len = socket.recv(&mut packet)?;
    let reject = carve_net::decode(&packet[..len]).context("upgrade response")?;
    assert_eq!(
        reject.rejection().unwrap().text.as_str(),
        "Upgrade Carve • this server requires CRV20 + CRS2"
    );
    assert_eq!(hub.status(0).traffic.exchanges, 0);
    assert_eq!(hub.population(), 0);
    Ok(())
}

#[test]
fn rotate_back_to_occupied_overtime_promotes_existing_world_and_only_one_electorate() -> Result<()>
{
    let dir = Fixture::new()?;
    let mut h = dir.hub()?;
    let now = Instant::now();
    let first = h.status(0).id;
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
    assert!(matches!(h.status(0).state, Lifecycle::Overtime { .. }));
    assert_eq!(h.status(1).id.generation, second);
    let _ = h.world_mut(0).command(0, "!rtv");
    assert!(h.world(0).host.requested_change().is_none());
    h.plan(0, MAPS[0], now);
    h.rotate(0, now)?;
    h.rotate(0, now)?;
    assert!(h.status(0).state.active());
    assert_eq!(h.status(0).id, first);
    assert_eq!(h.snapshot().worlds, 2);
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
    assert_eq!(h.worlds().filter(|(_, s, _, _)| s.active()).count(), 1);
    Ok(())
}

#[test]
fn resource_ceiling_defers_load_and_invalid_map_rolls_back() -> Result<()> {
    let dir = Fixture::new()?;
    let mut c = dir.config();
    c.hub.max_worlds = 2;
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let now = Instant::now();
    add(&mut h, 1, Lifecycle::Draining { since: now })?;
    h.plan(0, MAPS[2], now);
    h.schedule(now)?;
    assert!(!h.snapshot().loading && h.channel(0).due.is_some());
    fs::write(dir.0.join(format!("{}.cvmap-sim", MAPS[2])), b"corrupt")?;
    let start = Instant::now();
    while !h.snapshot().loading {
        h.schedule(now + GRACE)?;
        ensure!(
            start.elapsed() < seconds(2),
            "retirement never released the slot"
        );
        thread::yield_now();
    }
    assert!(h.snapshot().retiring == 0);
    let generation = h.snapshot().next_generation;
    await_ready(&mut h, generation, false)?;
    assert_eq!(h.head(0), Some(0));
    assert_eq!(h.snapshot().worlds, 1);
    assert!(h.channel(0).due.is_none());
    Ok(())
}

#[test]
fn two_static_channels_survive_a_drop_to_fourteen_and_drain_after_grace() -> Result<()> {
    use carve_server::runtime::{Control, Pool, Presence, Ruleset, Spec};
    let f = Fixture::new()?;
    let mut c = f.config();
    c.mode = "bhop".into();
    c.hub.ruleset = Some(Ruleset {
        styles: carve_plugins::NETWORK_STYLES.into(),
        proof: carve_plugins::ProofPolicy::standard(true, true),
        mode: carve_sim::Mode::Bhop,
        tickrate: carve_sim::TickRate::Hundred,
    });
    c.hub.channels = [0, 1, 3]
        .into_iter()
        .map(|n| Spec {
            id: n as u16 + 1,
            slug: format!("lane{n}"),
            label: format!("Lane {n}"),
            capacity: 128,
            presence: if n == 0 {
                Presence::AlwaysHot
            } else {
                Presence::Above(30)
            },
            control: Control::Vote,
            pool: Pool::Fixed(MAPS[n].into()),
            access: Default::default(),
            listing: Default::default(),
            lease_offset: 0,
        })
        .collect();
    let mut h = RuntimeHarness::bind(c.prepare(None, None)?)?;
    for n in 0..61 {
        h.world_mut(0).join(&format!("runner{n}"), false)?;
    }
    let now = Instant::now();
    let generation = h.snapshot().next_generation;
    h.schedule(now)?;
    await_ready(&mut h, generation, true)?;
    await_ready(&mut h, generation + 1, true)?;
    assert_eq!(h.snapshot().worlds, 3);
    for n in 14..61 {
        h.world_mut(0).leave(n);
    }
    let drop = now + seconds(4);
    h.schedule(drop)?;
    assert_eq!(h.population(), 14);
    assert_eq!(
        h.worlds()
            .filter(|(_, s, _, _)| matches!(s, Lifecycle::Draining { .. }))
            .count(),
        2
    );
    h.schedule(drop + GRACE - Duration::from_nanos(1))?;
    assert_eq!(h.snapshot().worlds, 3);
    h.schedule(drop + GRACE)?;
    assert_eq!(h.snapshot().worlds, 1);
    assert_eq!(h.population(), 14);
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
    let epoch = h.status(1).id.generation;
    r.navigate(Navigate::World(epoch))?;
    pump(&mut h, &mut r, 12, None)?;
    let transfer = r.transition().context("prepare")?;
    r.prepared(world::Prepared {
        destination: transfer.destination,
        ready: false,
    })?;
    pump(&mut h, &mut r, 10, None)?;
    assert!(r.transition().is_none());
    assert_eq!(h.world(0).online(), 1);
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
    h.last_active(0, 0, now - seconds(500))?;
    h.maintain_at(now);
    h.schedule(now)?;
    assert_eq!(h.world(0).online(), 0);
    h.inject_panic(0);
    pump(&mut h, &mut active, 10, None)?;
    assert_eq!(h.snapshot().worlds, 1);
    assert_eq!(h.head(0), Some(0));
    assert_eq!(h.world(0).arena.name, MAPS[1]);
    assert!(h.status(0).traffic.ticks >= 10);
    Ok(())
}

#[test]
fn overtime_survives_zone_edit_afk_and_auto_transfer_and_verifies_original_proof() -> Result<()> {
    let dir = Fixture::new()?;
    let issuer = auth::Issuer::generate()?;
    let mut config = dir.config();
    config.auth.issuer = issuer.public_key();
    let mut hub = RuntimeHarness::bind(config.prepare(None, None)?)?;
    let ticket = issuer.mint(77, "test", "runner", "dev", "carve", auth::now() + 60)?;
    let mut r = connect_with(&mut hub, 0, "runner", None, Some(&ticket))?;
    let _ = add(&mut hub, 1, Lifecycle::Preparing)?;
    let arena = hub.world(0).arena.clone();
    pump(&mut hub, &mut r, 12, None)?;
    let other = hub.status(1).id;
    let original = hub.status(0).id;
    let now = Instant::now();
    hub.plan(0, MAPS[1], now + seconds(30));
    hub.prewarm(0, other.generation, now)?;
    assert!(hub.travelling(0, 0));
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
        hub.release_at(0, t);
        hub.step(t)?;
        r.poll(&arena.map)?;
    }
    let running = carve_sim::game::Phase::Running;
    assert_eq!(hub.world(0).session(0).unwrap().runner.phase(), running);
    assert!(!hub.travelling(0, 0));
    hub.last_active(0, 0, now - seconds(500))?;
    hub.maintain_at(now);
    hub.schedule(Instant::now())?;
    assert_eq!(hub.population(), 1);
    let ready = hub.cancel_plan(0).context("missing preload")?;
    assert_eq!(ready, other.generation);
    hub.promote(0, 1, Instant::now())?;
    assert!(matches!(hub.status(0).state, Lifecycle::Overtime { .. }));
    assert_eq!(hub.world(0).session(0).unwrap().runner.phase(), running);
    let src = hub.world_mut(0);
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
    assert_ne!(original.course, hub.status(0).id.course);
    assert_eq!(original.generation, hub.status(0).id.generation);
    let runner = &hub.world(0).session(0).unwrap().runner;
    assert_eq!(runner.phase(), running);
    assert_eq!(runner.active_layout(), original.course);
    assert_eq!(runner.board(), board);
    assert_eq!(r.client.course().unwrap().rules.digest(), course);
    assert_eq!(hub.status(1).id, other);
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
        hub.release_at(0, t);
        hub.step(t)?;
        r.poll(&arena.map)?;
        if hub.world(0).session(0).unwrap().runner.phase() == carve_plugins::Phase::Finished {
            break;
        }
    }
    let src = hub.world_mut(0);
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
    let runner = &hub.world(0).session(0).unwrap().runner;
    assert_eq!(runner.active_layout(), hub.status(0).id.course);
    assert_ne!(runner.board(), board);
    assert_eq!(
        r.client.course().unwrap().rules.digest(),
        runner.active_course().unwrap().digest()
    );
    assert_eq!(hub.status(1).id, other);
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
    let old = hub.status(0).id;
    let src = hub.world_mut(0);
    let main = src.host.courses().track(0).unwrap().digest();
    let mapper = src.join("mapper", true)?;
    src.command(mapper, "!zone start 1")?;
    pump(&mut hub, &mut r, 20, None)?;
    let world = hub.status(0);
    let courses = hub.world(0).host.courses();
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
    assert_eq!(world.id, WorldId::of(hub.world(0), old.hub)?);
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
    let src = h.world_mut(0);
    src.set_owners(&[55])?;
    let owner = src.join_as(carve_db::AccountId(55), "issuer", "owner", false)?;
    src.command(owner, "!ban subject 60s ip transfer test")?;
    let start = Instant::now();
    while src.session(0).is_some() {
        src.refresh_storage()?;
        ensure!(start.elapsed() < seconds(3), "ban was not projected");
        thread::yield_now()
    }
    let e = connect(&mut h, 1, "subject", r.resume())
        .err()
        .context("banned transfer admitted")?;
    assert!(e.to_string().contains("banned"), "{e}");
    assert_eq!(h.world(1).online(), 0);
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
        while !matches!(h.channel(0).activation, Some((_, true))) {
            h.schedule(start)?;
            ensure!(start.elapsed() < seconds(4), "no activation");
            thread::yield_now()
        }
        let (seq, _) = h.channel(0).activation.unwrap();
        let db = rusqlite::Connection::open(f.0.join("hub.sqlite"))?;
        let marker: i64 = db.query_row(
            "SELECT activated FROM hub_commands WHERE seq=?",
            [seq],
            |r| r.get(0),
        )?;
        let due = h.channel(0).due.unwrap();
        db.execute_batch("BEGIN IMMEDIATE")?;
        h.activate(seq)?;
        // The worker is blocked in SQL, followed by a full queue.
        // Require 64 queued idempotent activations in addition to the blocked
        // activation. An earlier Full can still include the activation.
        for _ in 0..64 {
            while h.activate(seq).is_err() {
                ensure!(
                    start.elapsed() < seconds(4),
                    "worker did not dequeue activation"
                );
                thread::yield_now()
            }
        }
        assert!(h.activate(seq).is_err());
        h.schedule(due)?;
        let ticks = h.status(0).traffic.ticks;
        for i in 1..=24 {
            h.step(due + Duration::from_millis(i * 10))?;
        }
        assert!(h.status(0).traffic.ticks >= ticks + 20);
        assert_eq!(h.channel(0).acknowledge, Some((seq, true)));
        assert_eq!(h.head(0), Some(1));
        db.execute_batch("COMMIT")?;
        if crash {
            // No ACK has reached the worker. Lose all volatile state.
            drop(h);
            h = f.hub()?;
            assert_eq!(h.snapshot().worlds, 1);
            assert_eq!(h.world(0).arena.name, MAPS[1]);
            assert_eq!(h.snapshot().next_generation, h.status(0).id.generation + 1);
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
        assert_eq!(h.world(h.head(0).unwrap()).arena.name, MAPS[1]);
        assert!(h.channel(0).due.is_none() && h.channel(0).pending == 0);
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
    let due = h.channel(0).due.unwrap();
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
    let map = h.world(1).arena.clone();
    h.poll(Instant::now())?;
    assert!(!live.poll_commit(&map.map, live.transition().unwrap())?);
    let mut lost = [0; carve_net::MAX_PACKET + 1];
    let wait = Instant::now();
    let n = loop {
        match h.discard_datagram(&mut lost) {
            Ok(n) => break n,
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
    use carve_net::chat::{DIRECT, WORLD, bit};
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    add(
        &mut h,
        1,
        Lifecycle::Active {
            lease: Instant::now() + seconds(60),
        },
    )?;
    h.world_mut(1).lease_channel("training")?;
    let mut sender = connect(&mut h, 1, "Chris", None)?;
    let mut mate = connect(&mut h, 0, "Sam", None)?;
    let mut outsider = connect(&mut h, 0, "Alex", None)?;
    let peer = mate.resume().unwrap().session_id().unwrap();
    let author = sender.resume().unwrap().session_id().unwrap();
    outsider.subscribe(u64::MAX)?;
    pump(&mut h, &mut outsider, 12, None)?;
    pump(&mut h, &mut sender, 14, None)?;
    assert_eq!(sender.channels().resolve("training"), Some(16));
    let saw = |h: &RuntimeHarness, slot: usize, text: &str| {
        h.world(0)
            .session(slot)
            .unwrap()
            .runner
            .notices()
            .any(|n| n.text.contains(text))
    };
    pump(&mut h, &mut sender, 10, Some("say world only"))?;
    assert!(!saw(&h, 0, "world only") && !saw(&h, 1, "world only"));
    pump(
        &mut h,
        &mut sender,
        10,
        Some(&format!("say /pm #{peer} confidential")),
    )?;
    assert!(saw(&h, 0, "confidential") && !saw(&h, 1, "confidential"));
    pump(&mut h, &mut mate, 14, None)?;
    let view = mate.events().latest().context("DM")?;
    assert_eq!(view.span.author, author);
    assert_eq!(view.span.channel, DIRECT);
    assert_eq!(
        view.span.parts(&view.line.text),
        Some(("Chris", "confidential"))
    );
    mate.subscribe(bit(WORLD))?;
    pump(&mut h, &mut mate, 12, None)?;
    assert_eq!(
        h.world(0).session(0).unwrap().subscriptions(),
        1 | bit(WORLD)
    );
    pump(&mut h, &mut sender, 8, Some("/hub broadcast"))?;
    assert!(!saw(&h, 0, "broadcast") && saw(&h, 1, "broadcast"));
    mate.subscribe(u64::MAX)?;
    pump(&mut h, &mut mate, 10, None)?;
    pump(&mut h, &mut sender, 8, Some("/pm absent old group"))?;
    assert!(!saw(&h, 0, "old group") && !saw(&h, 1, "old group"));
    Ok(())
}

#[test]
fn signed_reconnect_retains_identity_and_releases_old_route() -> Result<()> {
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    let mut a = connect(&mut h, 0, "lead", None)?;
    let mut b = connect(&mut h, 0, "away", None)?;
    let prior = b.resume().cloned().context("grant")?;
    let user = prior.session_id().context("session")?;
    let token = b.audio_session();
    b.disconnect();
    pump(&mut h, &mut a, 10, None)?;
    assert_eq!(h.population(), 1);
    let mut restored = connect(&mut h, 0, "away", Some(&prior))?;
    pump(&mut h, &mut restored, 16, None)?;
    assert_eq!(
        restored.resume().and_then(auth::Resume::session_id),
        Some(user)
    );
    assert_ne!(restored.audio_session(), token);
    assert_eq!(h.population(), 2);
    assert_eq!(h.locate(user), Some((0, 1)));
    assert!(restored.stats().snapshots >= 12);
    Ok(())
}

#[test]
fn planted_delay_counts_from_release() -> Result<()> {
    let f = Fixture::new()?;
    let mut hub = f.hub()?;
    let now = Instant::now();
    let delay = Duration::from_millis(1);
    hub.inject_tick_delay(0, delay);
    let sibling = Duration::from_micros(680);
    let lag = hub.released_tick(0, now, now - sibling);
    assert!(lag >= delay + sibling);
    assert_eq!(hub.status(0).traffic.ticks, 1);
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
    let mut hub = RuntimeHarness::bind(cfg.prepare(None, None)?)?;
    let mut remote = connect(&mut hub, 0, "reader", None)?;
    let server = hub.world_mut(0);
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
    let server = hub.world_mut(0);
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
    let owner = hub
        .world_mut(0)
        .join_as(AccountId(1), "issuer", "owner", false)?;
    hub.world_mut(0).set_owners(&[1])?;
    let first = hub
        .world_mut(1)
        .join_as(AccountId(2), "issuer", "first", false)?;
    let id = hub.world(1).session(first).context("first")?.session;
    let second = hub
        .world_mut(1)
        .join_as(AccountId(id.0.into()), "issuer", "second", false)?;
    let guest = hub.world_mut(0).join("ordinary", false)?;
    let send = |hub: &mut RuntimeHarness, slot, cmd: &str| -> Result<()> {
        hub.world_mut(0).command(slot, cmd)?;
        hub.drain_commands(Instant::now());
        Ok(())
    };
    send(&mut hub, guest, &format!("!kick #{id} invalid"))?;
    assert_eq!(hub.world(1).online(), 2);
    send(&mut hub, owner, &format!("!kick @{id} account"))?;
    assert!(hub.world(1).session(first).is_some());
    assert!(hub.world(1).session(second).is_none());
    send(&mut hub, owner, &format!("!kick #{id} session"))?;
    assert!(hub.world(1).session(first).is_none());
    Ok(())
}

#[test]
#[ignore = "qualification on a host with explicit UDP queue limits"]
fn socket_limits_and_fair_scheduled_release() -> Result<()> {
    let f = Fixture::new()?;
    let mut cfg = f.config();
    cfg.hub.capacity = 500;
    let mut h = RuntimeHarness::bind(cfg.prepare(None, None)?)?;
    let standalone = ServerRuntime::single(h.load(0, MAPS[2])?, "127.0.0.1:0".parse()?)?;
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
    for i in 0..h.snapshot().worlds {
        h.world_mut(i).join(&format!("actor{i}"), false)?;
    }
    h.release_all(now);
    h.inject_tick_delay(0, Duration::from_millis(1));
    let probe = UdpSocket::bind("127.0.0.1:0")?;
    let addr = h.local_addr()?;
    for _ in 0..256 {
        probe.send_to(&[0], addr)?;
    }
    h.drain_until(now, Instant::now())?;
    assert_eq!((h.traffic().received, h.traffic().deadline_yields), (0, 1));
    h.step(now)?;
    assert!(h.status(1).timings.max >= 1_000_000);
    h.poll(now)?;
    assert_eq!(h.traffic().received, 256);
    let sibling = h.status(1).timings.max;
    h.inject_tick_delay(0, Duration::ZERO);
    // Starting 42 ms late on a 10 ms world expires four wall-clock
    // deadlines. Four catch-up steps followed by a fifth must preserve dt.
    let release = h.status(0).next;
    let later = release + Duration::from_millis(42);
    h.step(later)?;
    h.step(later)?;
    for i in 0..h.snapshot().worlds {
        let t = h.status(i).traffic;
        assert_eq!(
            (t.late_resets, t.over_budget, t.max_streak, t.ticks),
            (4, 4, 4, 6),
            "{t:?}"
        );
        assert_eq!(h.world(i).clock(), 6);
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
    let mut cfg = f.config();
    cfg.hub.tail_reserve = 3;
    let mut h = RuntimeHarness::bind(cfg.prepare(None, None)?)?;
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
    draining.set_capacity(h.config().capacity)?;
    h.mount(0, draining, Lifecycle::Draining { since: now - GRACE }, now)?;
    h.finish_cancelled_load(0, abandoned)?;
    h.world_mut(0).join("sibling", false)?;
    let dt = h.status(0).info.physics.rate.interval();
    let release = Instant::now();
    h.release_at(0, release);
    rejected.set_capacity(h.config().capacity)?;
    assert!(h.mount(0, rejected, Lifecycle::Preparing, release).is_err());
    h.schedule(release)?;
    ensure!(
        !h.snapshot().loading && h.snapshot().worlds == 1 && h.snapshot().retiring == 3,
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
    let max = h.status(0).timings.max;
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
    let mut c = dir.config();
    c.auth.issuer = auth::Issuer::generate()?.public_key();
    let mut hub = RuntimeHarness::bind(c.prepare(None, None)?)?;
    let server = hub.world_mut(0);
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
        server.refresh_storage()?;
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

#[test]
fn dead_storage_fails_closed_before_next_release() -> Result<()> {
    let f = Fixture::new()?;
    let mut h = f.hub()?;
    let _runner = connect(&mut h, 0, "runner", None)?;
    h.service().stop_worker();
    let t = Instant::now();
    while h.service().is_alive() {
        ensure!(t.elapsed() < seconds(3), "worker still active");
        thread::yield_now();
    }
    let error = h.step(Instant::now()).unwrap_err();
    assert!(error.to_string().contains("carve-storage"));
    assert_eq!(h.population(), 0);
    assert!(h.poll(Instant::now()).is_err());
    Ok(())
}

#[test]
fn aggregate_shedding_does_not_charge_late_siblings() -> Result<()> {
    let f = Fixture::new()?;
    let mut hub = f.hub()?;
    add(
        &mut hub,
        1,
        Lifecycle::Overtime {
            since: Instant::now(),
        },
    )?;
    for i in 0..2 {
        hub.world_mut(i).join("active", false)?;
        hub.inject_tick_delay(i, Duration::from_millis(5));
    }
    let now = Instant::now();
    hub.release_all(now);
    hub.advance_to(now)?;
    assert_eq!(hub.tick_load(0).1, 2);
    assert_eq!(hub.tick_load(1).1, 2);
    hub.inject_tick_delay(0, Duration::from_millis(14));
    hub.inject_tick_delay(1, Duration::ZERO);
    let at = Instant::now();
    hub.release_all(at);
    hub.advance_to(at)?;
    assert!(hub.tick_load(0).0 > 0);
    assert_eq!(hub.tick_load(1).0, 0);
    assert!(!hub.status(1).evacuating);
    Ok(())
}

#[test]
fn quarantined_or_panicking_destination_never_steals_the_source_route() -> Result<()> {
    struct Fault;
    impl carve_plugins::Plugin for Fault {
        fn on_join(&mut self, _: &mut carve_plugins::Services<'_>, _: &mut carve_plugins::Runner) {
            panic!("injected destination join");
        }
    }
    for already_quarantined in [false, true] {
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
        let session = r.resume().context("session")?.session_id().context("id")?;
        h.navigate(
            session,
            Navigate::World(h.status(1).id.generation),
            Instant::now(),
        )?;
        pump(&mut h, &mut r, 6, None)?;
        let destination = r.transition().context("prepare")?.destination;
        r.prepared(world::Prepared {
            destination,
            ready: true,
        })?;
        pump(&mut h, &mut r, 6, None)?;
        let offer = r.transition().context("commit")?;
        assert_eq!(offer.phase, Phase::Commit);
        let arena = h.world(1).arena.clone();
        if already_quarantined {
            h.inject_panic(1);
        } else {
            h.world_mut(1).host.register(Fault)?;
        }
        let start = Instant::now();
        while r.transition().is_some() {
            assert!(!r.poll_commit(&arena.map, offer)?);
            h.poll(Instant::now())?;
            h.transfers(Instant::now());
            ensure!(start.elapsed() < seconds(2), "cancel timed out");
        }
        assert!(h.status(1).quarantined);
        assert!(h.promote(0, 1, Instant::now()).is_err());
        assert_eq!(h.head(0), Some(0));
        assert!(!h.status(0).quarantined);
        assert_eq!(h.world(0).lookup(session), Some(0));
        let before = r.stats().snapshots;
        pump(&mut h, &mut r, 6, None)?;
        assert!(r.stats().snapshots > before);
        assert_eq!(h.traffic().transfers, 0);
    }
    Ok(())
}
