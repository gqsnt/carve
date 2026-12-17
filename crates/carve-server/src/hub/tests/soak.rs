//! Row 9 diagnostic only. This synthetic clock cannot measure Hub deadlines.
//! W1-M22. Real signed loopback clients, one authority thread. Advance
//! the Hub clock by 10 ms per pass, independent of host scheduling. Every
//! test world here is a 100 Hz synthetic flat course in the parent fixture.
use super::*;
use carve_net::group::{Stage, Status};
use carve_sim::game::Phase as RunPhase;

struct Rider {
    id: SessionId,
    world: usize,
    client: Remote,
    accepted: Option<Destination>,
}
struct Soak {
    hub: Hub,
    riders: Vec<Rider>,
    now: Instant,
    frames: u64,
    reconnects: usize,
    transfers: usize,
    max_commit: Duration,
    max_probes: usize,
}
fn name(i: usize) -> String {
    format!("Pilot{i:03}")
}
fn attach(
    h: &mut Hub,
    now: Instant,
    i: usize,
    target: usize,
    prior: Option<&auth::Resume>,
    ticket: Option<&auth::Ticket>,
) -> Result<Rider> {
    let addr = h.local_addr()?;
    let arena = h.worlds[target].game.server.arena.clone();
    let client = thread::scope(|s| -> Result<Remote> {
        let worker = s.spawn(move || {
            Remote::connect_resume(
                addr,
                &name(i),
                arena.identity,
                &arena.map,
                ticket,
                prior,
                || true,
            )
        });
        let start = Instant::now();
        while !worker.is_finished() {
            h.poll(now)?;
            ensure!(start.elapsed() < seconds(7), "Hub connection timed out");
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

impl Soak {
    fn new(f: &Fixture, n: usize) -> Result<Self> {
        let mut cfg = f.config();
        cfg.hub.capacity = n;
        let mut hub = Hub::bind(cfg.prepare(None, None)?)?;
        let now = Instant::now();
        let mut riders = Vec::with_capacity(n);
        for i in 0..n {
            riders.push(
                attach(&mut hub, now, i, 0, None, None)
                    .with_context(|| format!("join {}", i + 1))?,
            );
        }
        assert_eq!(hub.population(), n);
        Ok(Self {
            hub,
            riders,
            now,
            frames: 0,
            reconnects: 0,
            transfers: 0,
            max_commit: Duration::ZERO,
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
    // Return the measured time in the Hub (including socket operations).
    // Drain in chunks to avoid requiring any change to kernel UDP limits.
    fn tick(&mut self, mut play: impl FnMut(usize) -> (UserCmd, Option<Text>)) -> Result<Duration> {
        self.now += Duration::from_millis(10);
        let mut server = Duration::ZERO;
        let h = &mut self.hub;
        for (i, r) in self.riders.iter_mut().enumerate() {
            let (cmd, line) = play(i);
            r.client
                .step(&h.worlds[r.world].game.server.arena.map, cmd, line)?;
            if i % 32 == 31 {
                let begin = Instant::now();
                h.poll(self.now)?;
                server += begin.elapsed();
            }
        }
        let start = Instant::now();
        h.step(self.now)?;
        server += start.elapsed();
        self.frames += 1;
        for w in &h.worlds {
            assert!(!w.quarantined);
            self.max_probes = self.max_probes.max(w.game.grid.probes);
        }
        for (i, r) in self.riders.iter_mut().enumerate() {
            r.client.poll(&h.worlds[r.world].game.server.arena.map)?;
            if let Some(t) = r.client.transition() {
                match t.phase {
                    Phase::Prepare if r.accepted != Some(t.destination) => {
                        let target = h.find(t.destination.world_epoch).context("stale epoch")?;
                        assert_eq!(h.worlds[target].game.info.identity, t.info.identity);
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
                        self.max_commit = self.max_commit.max(then.elapsed());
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
        Ok(server)
    }
    fn check(&self) {
        let t = self.hub.traffic();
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
        let map = &self.hub.worlds[0].game.server;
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
        let map = &self.hub.worlds[0].game.server;
        assert!((0..n).all(|i| map.session(i).unwrap().runner.player.speed() > 100.));
        samples.sort_unstable();
        let us = |pct: usize| samples[pct * samples.len() / 100 - 1] as f64 / 1000.;
        let mbps = (after.bytes_sent - before.bytes_sent) as f64 * 8. / 12e6;
        println!(
            "single world {n}p, dense max {dense} probes, 1200 active ticks, signed UDP Hub p50/95/99 {:.3}/{:.3}/{:.3} us, {mbps:.4} Mbps, {} snapshots",
            us(50),
            us(95),
            us(99),
            after.snapshots - before.snapshots
        );
        self.check();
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

impl Soak {
    fn rotation(&mut self) -> Result<()> {
        let n = self.riders.len();
        let k = ((n - 4) / 2).min(200);
        let (grinder, stay, watcher, rally) = (2 * k, n - 3, n - 2, n - 1);
        let chase = format!("!spec #{}", self.riders[grinder].id);
        let first = self.hub.worlds[0].epoch();
        let mut turns = 0;
        let mut request = None;
        let mut next = 165;
        let mut chase_at = None;
        let mut watched = 0;
        let mut elapsed = 0;
        let mut concurrent = 0;
        let mut overtime = 0;
        let mut completed = false;
        let mut seeded = false;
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
                && self.riders[rally].world != 0
                && (turns == 0 || watched > 0 && beta)
            {
                let target = MAPS[usize::from(turns != 1)];
                self.hub.request(target)?;
                request = Some(target);
            }
            self.tick(|i| {
                let command = match (i, t) {
                    (_, 0) => line("!r"),
                    (_, 20) if i < k => line("!race"),
                    (_, 20) if i < grinder => line("!knockout"),
                    (0, 86) => line("!race start"),
                    (_, 86) if i == k => line("!knockout start"),
                    (_, 135) if i == rally => line("!rally bhop_epsilon"),
                    _ if i == watcher && spectate => line(&chase),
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
            if request == Some(self.hub.worlds[landing].name()) {
                turns += 1;
                next = t + 125;
                request = None;
            }
            if t == 12 {
                // All ungrouped drivers above turned 135° together. Check
                // the burst was observed as well as the absence of drops.
                let world = &self.hub.worlds[0].game.server;
                for r in &self.riders[grinder..stay] {
                    let runner = &world.session(world.lookup(r.id).unwrap()).unwrap().runner;
                    let signals = runner.signals().context("missing signals")?;
                    assert_eq!((signals.flags[2], signals.dropped), (1, 0));
                }
                println!("simultaneous review signals={} dropped=0", stay - grinder);
            }
            if t == 80 {
                for r in &self.riders[..grinder] {
                    let g = r.client.standings().context("missing grid")?;
                    assert_eq!((g.rows.len(), g.phase), (k, Stage::Forming));
                }
            }
            if t > 180 {
                let w = &self.hub.worlds[0];
                assert_eq!(w.epoch(), first);
                let r = &self.riders[grinder];
                assert!(
                    r.world == 0 && r.client.transition().is_none(),
                    "active run prompted"
                );
                let s = &w.game.server;
                let id = s.lookup(r.id).unwrap();
                let hud = s.view(id, 0).unwrap().hud;
                assert_eq!(hud.phase, RunPhase::Running);
                assert!(hud.elapsed_ns > elapsed, "run reset on {t}");
                elapsed = hud.elapsed_ns;
                if matches!(w.state, Lifecycle::Overtime { .. }) {
                    overtime += 1;
                }
                let a = self.riders[0]
                    .client
                    .standings()
                    .context("lost running grid")?;
                let b = self.riders[k]
                    .client
                    .standings()
                    .context("lost knockout grid")?;
                if a.phase == Stage::Running && b.phase == Stage::Running {
                    concurrent += 1;
                }
                if a.phase == Stage::Complete {
                    assert_eq!(a.rows[0].status, Status::Winner);
                    assert!(
                        a.rows
                            .iter()
                            .all(|p| matches!(p.status, Status::Winner | Status::Finished))
                    );
                    completed = true;
                }
                seeded |= b.round > 0 && b.rows.iter().any(|p| p.status == Status::Out);
                if self.riders[watcher].client.view().focus == Some(r.id) {
                    assert_eq!(self.riders[watcher].world, 0);
                    watched += 1;
                }
            }
        }
        let t = self.hub.traffic();
        println!(
            "soak {n}p, {} frames, {turns} rotations, {overtime} Overtime ticks, {k}+{k} grid entries, {concurrent} concurrent race ticks, {} transfers, max preloaded in-place commit {:.3} ms, {} resumes, {watched} cross-world viewing ticks, max {} probes, {t:?}",
            self.frames,
            self.transfers,
            self.max_commit.as_secs_f64() * 1000.,
            self.reconnects,
            self.max_probes
        );
        assert!(completed && seeded);
        assert_eq!((turns, self.transfers, self.reconnects), (3, 4, 2));
        assert!(overtime > 1500 && watched > 1200 && concurrent > 500);
        assert!(self.max_commit < Duration::from_millis(200));
        assert_eq!(self.hub.worlds.len(), 3);
        assert_eq!(self.hub.rally_count(), 1);
        assert!(matches!(
            self.hub.worlds[0].state,
            Lifecycle::Overtime { .. }
        ));
        assert_eq!(self.hub.worlds[self.hub.head(0).unwrap()].name(), MAPS[1]);
        self.check();
        Ok(())
    }
}

#[test]
#[ignore = "Release synthetic clock, 500 real UDP clients and authenticated room owners"]
fn multichannel_500() -> Result<()> {
    let (f, mut cfg) = channels::fleet()?;
    let issuer = auth::Issuer::generate()?;
    cfg.auth.issuer = issuer.public_key();
    for n in 1..=3 {
        channels::entitle(&f, n)?;
    }
    channels::staff(&f, 4)?;
    let mut hub = Hub::bind(cfg.prepare(None, None)?)?;
    let now = Instant::now();
    let mut riders = Vec::with_capacity(500);
    for i in 0..500 {
        let cert = (i < 4)
            .then(|| channels::ticket(&issuer, i as i64 + 1, &name(i)))
            .transpose()?;
        riders.push(attach(&mut hub, now, i, 0, None, cert.as_ref())?);
    }
    let mut s = Soak {
        hub,
        riders,
        now,
        frames: 0,
        reconnects: 0,
        transfers: 0,
        max_commit: Duration::ZERO,
        max_probes: 0,
    };
    for frame in 0..500 {
        if (110..338).contains(&frame) {
            let client = &mut s.riders[frame - 110 + 4].client;
            client.navigate(Navigate::Channel(if frame < 238 { 2 } else { 3 }))?;
        }
        s.tick(|i| {
            let command = match (i, frame) {
                (0, 100) | (1, 102) => line("!room bhop_2easy private"),
                (2, 104) => line("!room bhop_octagon"),
                (3, 106) => line("!room staff bhop_2easy"),
                _ => None,
            };
            (UserCmd::default(), command)
        })?;
    }
    assert_eq!(s.transfers, 232);
    assert_eq!(s.hub.worlds.len(), 7);
    for (i, pop) in [268, 128, 100].into_iter().enumerate() {
        let w = &s.hub.worlds[s.hub.head(i).context("missing head")?];
        assert_eq!(w.population(), pop);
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
    assert_eq!(public.hidden_rooms, 3);
    assert_eq!(public.worlds.len(), 4);
    for (n, r) in s.riders.iter().enumerate() {
        assert_eq!(
            r.client.hub(),
            Some(&public),
            "shared directory mismatch on client {n}"
        );
        let panel = r.client.personal().context("no personal publication")?;
        assert_eq!(
            panel.private_worlds.len(),
            match n {
                0..=2 => 1,
                3 => 4,
                _ => 0,
            }
        );
        assert_eq!(r.client.summary_errors(), 0);
    }
    let encodes = s.hub.directory.public_encodes;
    let personal = s.hub.directory.personal_encodes;
    for _ in 0..8 {
        s.hub.publish(s.now);
    }
    assert_eq!(s.hub.directory.public_encodes, encodes);
    assert_eq!(s.hub.directory.personal_encodes, personal);
    let expert = s.hub.channels[2].head;
    s.hub.changelevel("beginner", "bhop_eazy_v2")?;
    for _ in 0..380 {
        s.tick(|_| (UserCmd::default(), None))?;
    }
    assert_eq!(s.transfers, 500);
    assert_eq!(s.hub.worlds[s.hub.head(0).unwrap()].name(), "bhop_eazy_v2");
    assert_eq!(s.hub.worlds[s.hub.head(1).unwrap()].name(), "bhop_lego2");
    s.hub.changelevel("intermediate", "bhop_octagon")?;
    for _ in 0..420 {
        s.tick(|_| (UserCmd::default(), None))?;
    }
    assert_eq!(s.transfers, 628);
    assert_eq!(s.hub.worlds[s.hub.head(1).unwrap()].name(), "bhop_octagon");
    assert_eq!(s.hub.channels[2].head, expert);
    for (i, r) in s.riders.iter().enumerate() {
        assert_eq!(s.hub.locate(r.id).unwrap().0, r.world);
        if i < 4 {
            assert!(places.contains(&r.world));
        }
        let w = &s.hub.worlds[r.world];
        assert_eq!(s.hub.grants[&r.id].epoch, w.epoch());
        assert_eq!(r.client.hub(), s.riders[499].client.hub());
        assert_eq!(r.client.summary_errors(), 0);
    }
    assert_eq!(s.hub.rotation.arena_loads(), 5);
    assert_eq!(s.hub.traffic().joined, 500);
    assert_eq!(s.hub.traffic().transfers, 628);
    assert!(s.max_commit < Duration::from_millis(200));
    println!(
        "synthetic 100 Hz • 6 synthetic catalog maps • {} frames • 500 clients • 3 channels, 3 VIP rooms, 1 staff • 2 promotions • {} transfers • max preloaded Commit→Enter {:.3} ms • {} shared encodes, {} personal encodes • {:?}",
        s.frames,
        s.transfers,
        s.max_commit.as_secs_f64() * 1000.,
        s.hub.directory.public_encodes,
        s.hub.directory.personal_encodes,
        s.hub.traffic()
    );
    s.check();
    Ok(())
}
