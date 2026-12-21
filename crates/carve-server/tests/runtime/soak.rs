//! Row 9 diagnostic only. This synthetic clock cannot measure runtime deadlines.
//! W1-M22. Real signed loopback clients, one authority thread. Advance
//! the scheduler clock by 10 ms per pass, independent of host scheduling. Every
//! test world here is a 100 Hz synthetic flat course in the parent fixture.
use super::*;
use carve_net::{
    latency::Histogram,
    world::{Destination, flags},
};
use carve_server::runtime::{Listing, Pool, Presence};
use carve_sim::game::Phase as RunPhase;
use std::collections::HashSet;

struct Rider {
    id: SessionId,
    world: usize,
    client: Remote,
    accepted: Option<Destination>,
}
struct Soak {
    hub: RuntimeHarness,
    riders: Vec<Rider>,
    now: Instant,
    frames: u64,
    reconnects: usize,
    transfers: usize,
    server_work: Histogram,
    commit: Histogram,
    max_probes: usize,
}
fn name(i: usize) -> String {
    format!("Pilot{i:03}")
}
fn attach(
    h: &mut RuntimeHarness,
    now: Instant,
    i: usize,
    target: usize,
    prior: Option<&auth::Resume>,
    ticket: Option<&auth::Ticket>,
) -> Result<Rider> {
    let addr = h.local_addr()?;
    let arena = h.world(target).arena.clone();
    let client = thread::scope(|s| -> Result<Remote> {
        let trust = auth::HubTrust::Pinned(vec![h.public_key()]);
        let worker = s.spawn(move || {
            Remote::connect_resume(
                addr,
                &name(i),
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
            h.poll(now)?;
            ensure!(
                start.elapsed() < seconds(7),
                "RuntimeHarness connection timed out"
            );
            thread::yield_now()
        }
        worker.join().ok().context("driver crashed")?
    })?;
    let id = client
        .resume()
        .and_then(|r| r.session_id())
        .context("no signed resume")?;
    if let Some(old) = prior {
        assert_eq!(Some(id), old.session_id());
    }
    Ok(Rider {
        id,
        world: target,
        client,
        accepted: None,
    })
}

#[test]
fn first_snapshot_includes_the_lease_on_the_admission_clock() -> Result<()> {
    let (_fixture, config) = channels::fleet()?;
    let mut hub = RuntimeHarness::bind(config.prepare(None, None)?)?;
    // Freeze the scheduler ahead of the host. A join must complete on
    // poll alone, without a retry, an input or a simulation tick.
    let now = Instant::now() + seconds(20);
    let rider = attach(&mut hub, now, 0, 0, None, None)?;
    assert_eq!(hub.population(), 1);
    assert_eq!(hub.traffic().ticks, 0);
    assert_eq!(hub.traffic().input_packets, 0);
    assert_eq!(hub.traffic().snapshots, 1);
    assert_eq!(hub.locate(rider.id), Some((0, 0)));
    Ok(())
}

#[test]
fn promotion_continues_the_paced_wave_before_housekeeping() -> Result<()> {
    let (_fixture, config) = channels::fleet()?;
    let mut hub = RuntimeHarness::bind(config.prepare(None, None)?)?;
    let now = Instant::now();
    let riders = (0..6)
        .map(|i| attach(&mut hub, now, i, 0, None, None))
        .collect::<Result<Vec<_>>>()?;
    let map = "bhop_eazy_v2";
    let warm = hub.load(0, map)?;
    let epoch = hub.mount(0, warm, Lifecycle::Preparing, now)?;
    hub.plan(0, map, now);
    hub.prewarm(0, epoch, now)?;
    hub.schedule(now)?;
    assert_eq!(hub.head(0), hub.find(epoch));
    // Four offers in the initial burst, then one per 16 ms. Detaching
    // must neither refill the bucket nor wait a second to resume.
    for (ms, count) in [(0, 4), (15, 4), (16, 5), (31, 5), (32, 6)] {
        hub.schedule(now + Duration::from_millis(ms))?;
        let offered = (0..riders.len()).filter(|&p| hub.travelling(0, p)).count();
        assert_eq!(offered, count, "at {ms} ms");
    }
    Ok(())
}

impl Soak {
    fn new(f: &Fixture, n: usize) -> Result<Self> {
        Self::with_lease(f, n, f.config().hub.rotation_seconds)
    }
    fn with_lease(f: &Fixture, n: usize, seconds: u32) -> Result<Self> {
        let mut cfg = f.config();
        cfg.hub.rotation_seconds = seconds;
        let issuer = auth::Issuer::generate()?;
        cfg.auth.issuer = issuer.public_key();
        cfg.mode = "bhop".into();
        cfg.tickrate = Some(100.);
        cfg.mapcycle = [MAPS[0], MAPS[1], MAPS[3]].map(str::to_owned).into();
        let demo: ServerConfig = toml::from_str(include_str!("../../../../config/bhop-eu.toml"))?;
        cfg.hub.ruleset = demo.hub.ruleset;
        cfg.hub.channels = demo.hub.channels;
        cfg.hub.channels[0].pool = Pool::NamedCycle(cfg.mapcycle[..2].to_vec());
        cfg.hub.channels[1].pool = Pool::Fixed(MAPS[3].into());
        cfg.hub.channels[1].presence = Presence::Lazy;
        cfg.hub.channels[1].lease_offset = 0;
        for spec in &mut cfg.hub.channels {
            spec.capacity = n as u16;
        }
        cfg.hub.tail_reserve = 3;
        cfg.hub.capacity = n;
        let mut hub = RuntimeHarness::bind(cfg.prepare(None, None)?)?;
        let mut now = Instant::now();
        let mut riders = Vec::with_capacity(n);
        for i in 0..n {
            // Signed runners make the simultaneous kernel signal check meaningful.
            let k = ((n - 4) / 2).min(200);
            let ticket = (2 * k..n - 3)
                .contains(&i)
                .then(|| channels::ticket(&issuer, i as i64 + 1, &name(i)))
                .transpose()?;
            riders.push(
                attach(&mut hub, now, i, 0, None, ticket.as_ref())
                    .with_context(|| format!("join {}", i + 1))?,
            );
            // Advance the same-source admission clock without simulating
            // any extra frames or changing the measured release cadence.
            now += Duration::from_millis(125);
        }
        hub.release_all(now + Duration::from_millis(10));
        assert_eq!(hub.population(), n);
        Ok(Self {
            hub,
            riders,
            now,
            frames: 0,
            reconnects: 0,
            transfers: 0,
            server_work: Histogram::default(),
            commit: Histogram::default(),
            max_probes: 0,
        })
    }
    fn resume(&mut self, i: usize, bye: bool) -> Result<()> {
        let r = &mut self.riders[i];
        let prior = r.client.resume().cloned().context("grant")?;
        if bye {
            r.client.disconnect();
            self.hub.poll(self.now)?;
            assert_eq!(self.hub.population(), self.riders.len() - 1);
        }
        let target = self.riders[i].world;
        let next = attach(&mut self.hub, self.now, i, target, Some(&prior), None)?;
        assert!(self.riders[i].client.superseded_by(&next.client));
        self.riders[i] = next;
        self.reconnects += 1;
        Ok(())
    }
    // Return the measured time in the RuntimeHarness (including socket operations).
    // Drain in chunks to avoid requiring any change to kernel UDP limits.
    fn tick(&mut self, mut play: impl FnMut(usize) -> (UserCmd, Option<Text>)) -> Result<Duration> {
        self.now += Duration::from_millis(10);
        let mut server = Duration::ZERO;
        let h = &mut self.hub;
        for (i, r) in self.riders.iter_mut().enumerate() {
            let (cmd, line) = play(i);
            r.client.step(&h.world(r.world).arena.map, cmd, line)?;
            if i % 32 == 31 {
                let begin = Instant::now();
                h.poll(self.now)?;
                server += begin.elapsed();
            }
        }
        let start = Instant::now();
        h.advance_to(self.now)?;
        server += start.elapsed();
        self.frames += 1;
        for i in 0..h.snapshot().worlds {
            let w = h.status(i);
            assert!(!w.quarantined);
            self.max_probes = self.max_probes.max(w.probes);
        }
        for (i, r) in self.riders.iter_mut().enumerate() {
            r.client.poll(&h.world(r.world).arena.map)?;
            if let Some(t) = r.client.transition() {
                match t.phase {
                    Phase::Prepare if r.accepted != Some(t.destination) => {
                        let target = h.find(t.destination.world_epoch).context("stale epoch")?;
                        assert_eq!(h.status(target).info.identity, t.info.identity);
                        r.client.prepared(world::Prepared {
                            destination: t.destination,
                            ready: true,
                        })?;
                        r.accepted = Some(t.destination);
                    }
                    Phase::Commit => {
                        assert_eq!(r.accepted, Some(t.destination));
                        let target = h.find(t.destination.world_epoch).context("commit lost")?;
                        let then = Instant::now();
                        let token = r.client.audio_session();
                        complete(h, &mut r.client, || self.now)?;
                        assert_eq!(token, r.client.audio_session());
                        r.world = target;
                        r.accepted = None;
                        self.commit.record(then.elapsed());
                        self.transfers += 1;
                    }
                    _ => {}
                }
            }
            if i % 32 == 31 {
                let begin = Instant::now();
                h.poll(self.now)?;
                server += begin.elapsed();
            }
        }
        assert_eq!(h.population(), self.riders.len());
        self.server_work.record(server);
        Ok(server)
    }
    fn check(&self, phase: &str) {
        let t = self.hub.traffic();
        assert_eq!(self.server_work.count, self.frames);
        assert_eq!(self.commit.count, self.transfers as u64);
        // Measure the server slices and commit handshakes separately. This
        // injected clock cannot serve as a wall-clock deadline measurement.
        for (name, hist) in [("server", &self.server_work), ("commit", &self.commit)] {
            if hist.count > 0 {
                println!(
                    "work phase={phase} players={} kind={name} count={} p50_ns={} p95_ns={} p99_ns={} p999_ns={} max_ns={} gaps={} send_errors={} late_resets={}",
                    self.riders.len(),
                    hist.count,
                    hist.permille(500),
                    hist.permille(950),
                    hist.permille(990),
                    hist.permille(999),
                    hist.max,
                    t.gaps,
                    t.send_errors,
                    t.late_resets
                );
            }
        }
        assert_eq!((t.late_resets, t.over_budget), (0, 0), "{t:?}");
        assert!(t.context_updates >= t.joined && t.joined > 0, "{t:?}");
        assert_eq!(
            (
                t.io_overflows,
                t.plugin_errors,
                t.invalid,
                t.send_errors,
                t.gaps
            ),
            (0, 0, 0, 0, 0),
            "{t:?}"
        );
        for r in &self.riders {
            let stats = r.client.stats();
            assert_eq!((stats.invalid, stats.blocked), (0, 0), "{stats:?}");
        }
    }
    fn single(&mut self) -> Result<()> {
        let n = self.riders.len();
        for _ in 0..200 {
            self.tick(|_| (UserCmd::default(), None))?;
        }
        let map = self.hub.world(0);
        let origin = map.session(0).unwrap().runner.player.position;
        for r in &self.riders {
            let i = map.lookup(r.id).unwrap();
            assert_eq!(map.session(i).unwrap().runner.player.position, origin);
            let mut ids = r.client.peer_ids();
            ids.sort_unstable();
            assert_eq!(ids[0].0, 0);
            assert!(ids.windows(2).all(|p| p[0] != p[1]));
            assert!(!ids.contains(&r.id));
            assert_eq!(r.client.peers().iter().flatten().count(), 31);
        }
        let dense = self.max_probes;
        assert!(dense <= n * 64, "dense selection cost {dense}");
        let mut samples = Vec::new();
        let before = self.hub.traffic();
        for t in 0..1200 {
            let cost = self.tick(|i| {
                let mut cmd = drive();
                cmd.yaw = (((i + 3 * t / 50) % 31) as f32 - 15.) * 2.;
                (cmd, None)
            })?;
            samples.push(cost.as_nanos() as u64);
        }
        let after = self.hub.traffic();
        assert_eq!(after.ticks - before.ticks, 1200);
        assert_eq!(after.snapshots - before.snapshots, 1200 * n as u64);
        let map = self.hub.world(0);
        assert!((0..n).all(|i| map.session(i).unwrap().runner.player.speed() > 100.));
        samples.sort_unstable();
        let us = |pct: usize| samples[pct * samples.len() / 100 - 1] as f64 / 1000.;
        let mbps = (after.bytes_sent - before.bytes_sent) as f64 * 8. / 12e6;
        println!(
            "single world {n}p, dense max {dense} probes, 1200 active ticks, signed UDP runtime p50/95/99 {:.3}/{:.3}/{:.3} us, {mbps:.4} Mbps, {} snapshots",
            us(50),
            us(95),
            us(99),
            after.snapshots - before.snapshots
        );
        self.check("single");
        Ok(())
    }
}
fn drive() -> UserCmd {
    UserCmd {
        forward: 400.,
        ..Default::default()
    }
}
fn line(text: &str) -> Option<Text> {
    Some(Text::from(text).unwrap())
}

#[test]
#[ignore = "W1-M22. Real signed UDP and ephemeral SQLite worlds. Use --release."]
fn hub_population_soak() -> Result<()> {
    eprintln!("Row 9 diagnostic only, synthetic clock. No capacity or deadline claim.");
    for n in [32, 64, 150, 500] {
        let fixture = Fixture::new()?;
        let mut trial = Soak::new(&fixture, n)?;
        trial.single()?;
        trial.rotation()?;
    }
    Ok(())
}

#[test]
fn ballot_survives_focus_late_join_and_reconnect_then_explicitly_closes() -> Result<()> {
    ballot_delivery(8)
}

#[test]
#[ignore = "Release synthetic clock, 500 real UDP clients"]
fn ballot_delivery_500() -> Result<()> {
    ballot_delivery(500)
}

fn ballot_delivery(n: usize) -> Result<()> {
    // Open at first release, accounting for the 125 ms admission spacing.
    let f = Fixture::new()?;
    let mut s = Soak::with_lease(&f, n, 180 + n as u32 / 8)?;
    let idle = |_| (UserCmd::default(), None);
    for _ in 0..20 {
        s.tick(idle)?;
    }
    let first = s.riders[0].client.vote_prompt().context("missing ballot")?;
    assert!(first.extend && first.my_vote == 0);
    assert!(s.riders.iter().all(|r| {
        r.client
            .vote_prompt()
            .is_some_and(|p| p.election_id == first.election_id)
    }));
    let before = s.hub.traffic();
    let mut samples = Vec::new();
    for _ in 0..300 {
        samples.push(s.tick(idle)?.as_micros());
    }
    let after = s.hub.traffic();
    assert_eq!(after.ballot_updates, before.ballot_updates);
    assert_eq!(after.context_updates, before.context_updates);
    let next = s.riders[0]
        .client
        .vote_prompt()
        .context("missing countdown")?;
    assert!(next.seconds_left <= first.seconds_left - 3);
    samples.sort_unstable();
    println!(
        "{} 100 Hz {n}p synthetic scheduler, 300 ticks, countdown {} -> {} s, ballot updates {}, context updates {}, server us p50/95/99/max {}/{}/{}/{}, >=10 ms {}",
        MAPS[0],
        first.seconds_left,
        next.seconds_left,
        after.ballot_updates - before.ballot_updates,
        after.context_updates - before.context_updates,
        samples[149],
        samples[284],
        samples[296],
        samples[299],
        samples.iter().filter(|&&v| v >= 10000).count()
    );
    let old = *s.riders[0].client.context().context("card")?;
    let target = s.riders[1].id;
    let slot = s.hub.locate(s.riders[0].id).context("viewer")?.1;
    s.hub.world_mut(0).watch(slot, target)?;
    let click = format!("!vote extend 1 {}", first.election_id);
    s.hub.world_mut(0).command(slot, &click)?;
    s.tick(idle)?;
    assert!(s.hub.traffic().ballot_updates > after.ballot_updates);
    // A replacement connection and a fresh admission both require the
    // current Active value even though the world revision is unchanged.
    s.resume(2, true)?;
    s.resume(3, false)?;
    for _ in 0..40 {
        s.tick(idle)?;
    }
    let viewer = &s.riders[0].client;
    assert_eq!(viewer.view().focus, Some(target));
    assert!(!old.matches(&viewer.view()));
    assert!(
        viewer
            .context()
            .context("watched card")?
            .matches(&viewer.view())
    );
    for (i, r) in s.riders.iter().enumerate() {
        let p = r.client.vote_prompt().context("lost active ballot")?;
        assert_eq!(p.election_id, first.election_id);
        assert_eq!(p.options[0].votes, 1, "tally {i}");
        assert_eq!(p.my_vote, u8::from(i == 0), "choice {i}");
    }
    let live = s.hub.traffic().ballot_updates;
    for r in &s.riders[1..] {
        let (_, slot) = s.hub.locate(r.id).context("no voter")?;
        s.hub.world_mut(0).command(slot, &click)?;
    }
    for _ in 0..20 {
        s.tick(idle)?;
    }
    assert_eq!(s.hub.traffic().ballot_updates - live, n as u64);
    assert!(s.riders.iter().all(|r| r.client.vote_prompt().is_none()));
    s.check("ballot");
    println!(
        "explicit closes {n}, resumes {}, {:?}",
        s.reconnects,
        s.hub.traffic()
    );
    Ok(())
}

impl Soak {
    fn rotation(&mut self) -> Result<()> {
        let n = self.riders.len();
        let k = ((n - 4) / 2).min(200);
        let (grinder, stay, watcher, traveller) = (2 * k, n - 3, n - 2, n - 1);
        let chase = format!("!spec live {}", self.riders[grinder].id);
        let first = self.hub.status(0).id.generation;
        let mut turns = 0;
        let mut request = None;
        let mut next = 165;
        let mut chase_at = None;
        let mut watched = 0;
        let mut elapsed = 0;
        let mut concurrent = 0;
        let mut overtime = 0;
        let mut completed = false;
        let mut started = false;
        let mut finished_at = vec![None::<usize>; grinder];
        let mut followed = vec![false; grinder];
        let mut running_in_overtime = vec![false; grinder];
        let mut overtime_finishers = 0usize;
        let mut retained = 0usize;
        for t in 0..3600 {
            if t == 118 {
                self.resume(1, true)?;
            }
            if t == 155 {
                self.resume(k + 1, false)?;
            }
            let beta = self.riders[stay].world != 0;
            let spectate = self.riders[watcher].world != 0 && chase_at.is_none();
            if spectate {
                chase_at = Some(t);
            }
            if t >= next
                && request.is_none()
                && turns < 3
                && self.riders[traveller].world != 0
                && (turns == 0 || watched > 0 && beta)
            {
                let target = MAPS[usize::from(turns != 1)];
                self.hub.request(target)?;
                request = Some(target);
            }
            let overtime_now = matches!(self.hub.status(0).state, Lifecycle::Overtime { .. });
            if !overtime_now {
                running_in_overtime.fill(false);
            }
            let mut follow_now = vec![false; grinder];
            if t > 180 && overtime_now {
                for i in 0..grinder {
                    if self.riders[i].world != 0 {
                        continue;
                    }
                    let phase = self.riders[i].client.view().hud.phase;
                    if phase == RunPhase::Running {
                        running_in_overtime[i] = true;
                    } else if phase == RunPhase::Finished && running_in_overtime[i] {
                        let since = match finished_at[i] {
                            Some(tick) => tick,
                            None => {
                                overtime_finishers += 1;
                                finished_at[i] = Some(t);
                                t
                            }
                        };
                        if t >= since + 5 + (i % 8) && !followed[i] {
                            assert!(
                                self.riders[i].client.transition().is_none(),
                                "overtime runner auto-kicked on finish"
                            );
                            retained += 1;
                            followed[i] = true;
                            follow_now[i] = true;
                        }
                    }
                }
            }
            self.tick(|i| {
                let command = match (i, t) {
                    (_, 0) => line("!r"),
                    (_, 135) if i == traveller => line("!channel 2"),
                    _ if i == watcher && spectate => line(&chase),
                    _ if i < grinder && follow_now[i] => line("!follow"),
                    _ => None,
                };
                let cmd = if i < grinder && t >= 96 {
                    drive()
                } else if (grinder..stay).contains(&i) || (i == stay && beta) {
                    UserCmd {
                        forward: 400.,
                        yaw: 135.,
                        ..UserCmd::default()
                    }
                } else {
                    UserCmd::default()
                };
                (cmd, command)
            })
            .with_context(|| format!("{n} players tick {t}"))?;
            let landing = self.hub.head(0).context("missing landing")?;
            if request == Some(self.hub.world(landing).arena.name.as_str()) {
                turns += 1;
                next = t + 125;
                request = None;
            }
            if t == 12 {
                // Every signed driver who turned 135° must see the flag.
                let world = self.hub.world(0);
                for r in &self.riders[grinder..stay] {
                    let runner = &world.session(world.lookup(r.id).unwrap()).unwrap().runner;
                    let signals = runner.signals().context("missing signals")?;
                    assert_eq!(signals.flags[2], 1);
                }
                println!("simultaneous review signals={}", stay - grinder);
            }
            if t == 145 {
                // Both cohorts must start on this world before promotion.
                let map = self.hub.world(0);
                for r in &self.riders[..grinder] {
                    let p = map.lookup(r.id).context("missing driver")?;
                    assert_eq!(map.view(p, 0).unwrap().hud.phase, RunPhase::Running);
                }
                started = true;
            }
            if t > 180 {
                let w = self.hub.status(0);
                assert_eq!(w.id.generation, first);
                let r = &self.riders[grinder];
                assert!(
                    r.world == 0 && r.client.transition().is_none(),
                    "active run prompted"
                );
                let s = self.hub.world(0);
                let id = s.lookup(r.id).unwrap();
                let hud = s.view(id, 0).unwrap().hud;
                assert_eq!(hud.phase, RunPhase::Running);
                assert!(hud.elapsed_ns > elapsed, "run reset on {t}");
                elapsed = hud.elapsed_ns;
                if matches!(w.state, Lifecycle::Overtime { .. }) {
                    overtime += 1;
                }
                let phase = |i: usize| self.riders[i].client.view().hud.phase;
                if [0, k].into_iter().all(|i| phase(i) == RunPhase::Running) {
                    concurrent += 1;
                }
                // Overtime keeps finished runners until !follow or hard deadline.
                completed |= self.riders[..grinder].iter().all(|r| r.world != 0);
                if self.riders[watcher].client.view().focus == Some(r.id) {
                    assert_eq!(self.riders[watcher].world, 0);
                    watched += 1;
                }
            }
        }
        let t = self.hub.traffic();
        println!(
            "soak {n}p, {} frames, {turns} rotations, {overtime} Overtime ticks, {k}+{k} runners, {concurrent} concurrent running ticks, {} transfers, {retained}/{overtime_finishers} overtime follow, max preloaded in-place commit {:.3} ms, {} resumes, {watched} cross-world viewing ticks, max {} probes, {t:?}",
            self.frames,
            self.transfers,
            self.commit.max as f64 / 1e6,
            self.reconnects,
            self.max_probes
        );
        assert!(
            started && completed && retained == overtime_finishers,
            "started={started} completed={completed} retained={retained} overtime_finishers={overtime_finishers}"
        );
        assert_eq!(
            (turns, self.transfers, self.reconnects),
            (3, 4 + grinder, 2)
        );
        assert!(overtime > 1500 && watched > 1200 && concurrent > 500);
        assert!(self.commit.max < 200_000_000);
        assert_eq!(self.hub.snapshot().worlds, 3);
        assert_eq!(self.hub.head(1), Some(self.riders[traveller].world));
        assert!(matches!(
            self.hub.status(0).state,
            Lifecycle::Overtime { .. }
        ));
        assert_eq!(
            self.hub.world(self.hub.head(0).unwrap()).arena.name,
            MAPS[1]
        );
        self.check("population_total");
        Ok(())
    }
}

#[test]
#[ignore = "Release synthetic clock, 500 real UDP clients and authenticated staff"]
fn multichannel_500() -> Result<()> {
    let (f, mut cfg) = channels::fleet()?;
    let issuer = auth::Issuer::generate()?;
    cfg.auth.issuer = issuer.public_key();
    for n in 1..=4 {
        channels::staff(&f, n)?;
    }
    // Three extra private heads including duplicate map identities, with
    // the same aggregate populations and transfer pressure as the old soak.
    cfg.hub.channels[3].pool = Pool::Fixed("bhop_2easy".into());
    cfg.hub.max_worlds = 10;
    for (n, map) in ["bhop_2easy", "bhop_octagon", "bhop_2easy"]
        .into_iter()
        .enumerate()
    {
        let mut head = cfg.hub.channels[3].clone();
        head.listing = Listing::Hidden;
        head.id = 5 + n as u16;
        head.slug = format!("staff{}", head.id);
        head.label = head.slug.clone();
        head.pool = Pool::Fixed(map.into());
        cfg.hub.channels.push(head);
    }
    let mut hub = RuntimeHarness::bind(cfg.prepare(None, None)?)?;
    let mut now = Instant::now();
    let mut riders = Vec::with_capacity(500);
    for i in 0..500 {
        let cert = (i < 4)
            .then(|| channels::ticket(&issuer, i as i64 + 1, &name(i)))
            .transpose()?;
        riders.push(attach(&mut hub, now, i, 0, None, cert.as_ref())?);
        now += Duration::from_millis(125);
    }
    hub.release_all(now + Duration::from_millis(10));
    let mut s = Soak {
        hub,
        riders,
        now,
        frames: 0,
        reconnects: 0,
        transfers: 0,
        server_work: Histogram::default(),
        commit: Histogram::default(),
        max_probes: 0,
    };
    for frame in 0..500 {
        // At one plain offer per 16 ms plus the initial four, the
        // 268 automatic transfers need at least 4.224 s. Start prewarming
        // during the last 800 ms of idle play, within the 1 s countdown.
        if frame == 420 {
            assert_eq!(s.transfers, 232);
            assert_eq!(s.hub.snapshot().worlds, 7);
            s.hub.request_rotation("beginner", "bhop_eazy_v2")?;
        }
        if (110..338).contains(&frame) {
            let client = &mut s.riders[frame - 110 + 4].client;
            client.navigate(Navigate::Channel(if frame < 238 { 2 } else { 3 }))?;
        }
        s.tick(|i| {
            let command = match (i, frame) {
                (0, 100) => line("!channel 5"),
                (1, 102) => line("!channel 6"),
                (2, 104) => line("!channel 7"),
                (3, 106) => line("!channel 4"),
                _ => None,
            };
            (UserCmd::default(), command)
        })?;
    }
    // No early commit, no unpaced wave, no extra simulation frames.
    assert_eq!(s.transfers, 232);
    assert_eq!(s.hub.snapshot().worlds, 8);
    let warming = s.riders.iter().filter(|r| r.accepted.is_some()).count();
    assert!((36..=53).contains(&warming), "prewarmed {warming}");
    assert_eq!(s.hub.world(s.hub.head(0).unwrap()).arena.name, "bhop_2easy");
    for (i, pop) in [268, 128, 100].into_iter().enumerate() {
        assert_eq!(
            s.hub.world(s.hub.head(i).context("missing head")?).online(),
            pop
        );
    }
    let places = s.riders[..4]
        .iter()
        .map(|r| r.world)
        .collect::<HashSet<_>>();
    assert_eq!(places.len(), 4);
    let public = s.riders[499]
        .client
        .hub()
        .context("no public view")?
        .clone();
    assert_eq!(public.worlds.len(), 4);
    assert!(public.worlds[3].flags & flags::LOCKED != 0);
    let staff = s.riders[0]
        .client
        .hub()
        .context("missing staff view")?
        .clone();
    assert_eq!(staff.worlds.len(), 7);
    assert!(staff.worlds.iter().all(|r| r.flags & flags::LOCKED == 0));
    for (n, r) in s.riders.iter().enumerate() {
        assert_eq!(
            r.client.hub(),
            Some(if n < 4 { &staff } else { &public }),
            "directory mismatch for client {n}"
        );
        assert_eq!(r.client.summary_errors(), 0);
    }
    let encodes = s.hub.snapshot().directory_encodes;
    for _ in 0..8 {
        s.hub.publish();
    }
    assert_eq!(s.hub.snapshot().directory_encodes, encodes);
    let expert = s.hub.status(s.hub.head(2).unwrap()).id;
    for _ in 0..380 {
        s.tick(|_| (UserCmd::default(), None))?;
    }
    assert_eq!(s.frames, 880);
    assert_eq!(s.transfers, 500);
    assert_eq!(
        s.hub.world(s.hub.head(0).unwrap()).arena.name,
        "bhop_eazy_v2"
    );
    assert_eq!(s.hub.world(s.hub.head(1).unwrap()).arena.name, "bhop_lego2");
    s.hub.request_rotation("intermediate", "bhop_octagon")?;
    for _ in 0..420 {
        s.tick(|_| (UserCmd::default(), None))?;
    }
    assert_eq!(s.frames, 1300);
    assert_eq!(s.transfers, 628);
    assert_eq!(
        s.hub.world(s.hub.head(1).unwrap()).arena.name,
        "bhop_octagon"
    );
    assert_eq!(s.hub.status(s.hub.head(2).unwrap()).id, expert);
    for (i, r) in s.riders.iter().enumerate() {
        assert_eq!(s.hub.locate(r.id).unwrap().0, r.world);
        if i < 4 {
            assert!(places.contains(&r.world));
        }
        let w = s.hub.status(r.world);
        assert_eq!(s.hub.granted_epoch(r.id), Some(w.id.generation));
        assert_eq!(
            r.client.hub(),
            s.riders[if i < 4 { 0 } else { 499 }].client.hub()
        );
        assert_eq!(r.client.summary_errors(), 0);
    }
    assert_eq!(s.hub.snapshot().arena_loads, 5);
    assert_eq!(s.hub.traffic().joined, 500);
    assert_eq!(s.hub.traffic().transfers, 628);
    assert!(s.commit.max < 200_000_000);
    println!(
        "synthetic 100 Hz • 6 synthetic catalog maps • {} frames • 500 clients • 3 public and 4 restricted channels • 2 promotions • {} transfers • max preloaded Commit→Enter {:.3} ms • {} shared directory encodes • {:?}",
        s.frames,
        s.transfers,
        s.commit.max as f64 / 1e6,
        s.hub.snapshot().directory_encodes,
        s.hub.traffic()
    );
    s.check("multichannel");
    Ok(())
}
