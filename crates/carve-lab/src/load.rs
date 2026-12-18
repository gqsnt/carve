//! Open-loop replay against an operator's test world. Only full authenticated
//! game sessions, with one issued ticket per seat. No packet synthesis.
use anyhow::{Context, Result, ensure};
use carve_bsp::collision::cooked;
use carve_net::{
    HubTrust, Identity, NetError, RejectReason, Remote, auth::Ticket, latency::Histogram,
};
use carve_sim::{
    Physics, UserCmd,
    game::{Map, Phase},
};
use std::{
    ffi::OsString,
    net::SocketAddr,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

const USAGE: &str = "replay-load ip:port map.cvmap-sim run.cin ticket-directory players [workers]";
const TAIL: usize = 32;

struct Scenario {
    address: SocketAddr,
    map: Map,
    identity: Identity,
    physics: Physics,
    tickets: PathBuf,
    players: usize,
    workers: usize,
    inputs: Vec<UserCmd>,
}
struct Seat {
    client: Remote,
    offset: Duration,
    snapshot: Option<Instant>,
    poll: Option<Instant>,
    finished: bool,
    resumed: bool,
}

impl Seat {
    fn observe(&mut self, map: &Map, dt: Duration, stats: &mut Measures) -> Result<()> {
        let began = Instant::now();
        if let Some(last) = self.poll.replace(began) {
            stats.observer.record(began.duration_since(last));
        }
        self.client.poll_observed(map, |now| {
            if let Some(last) = self.snapshot.replace(now) {
                let gap = now.duration_since(last);
                stats.arrivals.record(gap);
                stats.jitter.record(gap.abs_diff(dt));
            }
        })?;
        let hud = self.client.client.authority.hud;
        self.finished |= hud.phase == Phase::Finished && hud.elapsed_ns > 0;

        Ok(())
    }
}

impl Scenario {
    fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self> {
        let address = args
            .next()
            .context(USAGE)?
            .into_string()
            .ok()
            .context(USAGE)?
            .parse()?;
        let (level, manifest) = cooked::open(&PathBuf::from(args.next().context(USAGE)?))?;
        let source = manifest.source;
        let identity = Identity {
            directory: source.directory,
            gameplay: source.gameplay,
            supplement: source.supplement,
            gameplay_sha256: level.collision.content.map_sha256,
            supplement_sha256: level.collision.content.supplement_sha256,
        };
        let map = Map::compile(level)?.with_gameplay_crc(identity.gameplay);
        let path = PathBuf::from(args.next().context(USAGE)?);
        let data = crate::wr::read(&path, carve_db::MAX_REPLAY)?;
        let (proof, inputs) = carve_plugins::cin::applied_commands(&map, &data)?;
        let physics = proof.manifest.physics;
        let tickets = PathBuf::from(args.next().context(USAGE)?);
        let players: usize = args
            .next()
            .context(USAGE)?
            .into_string()
            .ok()
            .context(USAGE)?
            .parse()?;
        let workers = match args.next() {
            Some(s) => s.into_string().ok().context(USAGE)?.parse()?,
            None => 4.min(players),
        };
        ensure!(
            args.next().is_none()
                && (1..=carve_net::MAX_RUNNERS).contains(&players)
                && (1..=players.min(16)).contains(&workers),
            USAGE
        );
        Ok(Self {
            address,
            map,
            identity,
            physics,
            tickets,
            players,
            workers,
            inputs,
        })
    }

    fn attach(&self, i: usize, trust: &HubTrust) -> Result<Seat> {
        let name = format!("Runner{i:03}");
        let ticket = Ticket::load(&self.tickets.join(format!("{name}.ticket")))?;
        let attach = |prior| -> Result<_> {
            let start = Instant::now();
            loop {
                let result = Remote::connect_resume(
                    self.address,
                    &name,
                    self.identity,
                    &self.map,
                    carve_net::auth::Credentials {
                        ticket: Some(&ticket),
                        resume: prior,
                        trust,
                    },
                    || true,
                );
                match result {
                    Err(NetError::Rejected {
                        reason: RejectReason::RateLimited,
                        ..
                    }) if start.elapsed() < Duration::from_secs(2) => {
                        thread::sleep(Duration::from_millis(125))
                    }
                    other => return Ok(other?),
                }
            }
        };
        let mut client = attach(None)?;
        ensure!(
            client.physics == self.physics,
            "record and server physics differ"
        );
        let resumed = i.is_multiple_of(32);
        if resumed {
            let prior = client
                .resume()
                .context("test server must sign resume grants")?;
            let next = attach(Some(prior))?;
            ensure!(
                client.superseded_by(&next),
                "resume did not preserve session"
            );
            client = next;
        }
        let offset = self.physics.rate.interval() * i as u32 / self.players as u32;
        Ok(Seat {
            client,
            offset,
            snapshot: None,
            poll: None,
            finished: false,
            resumed,
        })
    }

    fn prepare(&self) -> Result<Vec<Vec<Seat>>> {
        // A single source shares one admission bucket. Stage the roster
        // before the measured release, pinning the first verified signer.
        let mut trust = HubTrust::first_contact();
        let mut groups = (0..self.workers).map(|_| Vec::new()).collect::<Vec<_>>();
        let mut last = Instant::now();
        for i in 0..self.players {
            let seat = self.attach(i, &trust)?;
            if i == 0 {
                trust = HubTrust::Pinned(vec![
                    seat.client.resume().context("missing signer")?.server(),
                ]);
            }
            groups[i % self.workers].push(seat);
            if last.elapsed() >= Duration::from_secs(1) {
                for player in groups.iter_mut().flatten() {
                    player.client.poll(&self.map)?;
                    if player.client.age() >= Duration::from_secs(4) {
                        player.client.retry_snapshot()?;
                    }
                }
                last = Instant::now();
            }
        }
        Ok(groups)
    }

    fn drive(&self, start: Instant, mut seats: Vec<Seat>) -> Result<Measures> {
        let mut stats = Measures::default();
        let dt = self.physics.rate.interval();
        // Pre-drain all admission-time traffic before the common release.
        for seat in &mut seats {
            seat.client.poll(&self.map)?;
        }
        // Observe arrivals independently of each runner's send cadence.
        // Include poll spacing as the resolution of this userspace sensor.
        wait_until(start - dt);
        let mut next_rx = 0;
        for frame in 0..self.inputs.len() + TAIL {
            let cmd = self.inputs.get(frame).copied().unwrap_or_default();
            let tick = start + dt * frame as u32;
            for i in 0..seats.len() {
                let release = tick + seats[i].offset;
                while Instant::now() < release {
                    seats[next_rx].observe(&self.map, dt, &mut stats)?;
                    next_rx = (next_rx + 1) % seats.len();
                }
                let seat = &mut seats[i];
                seat.client.step(&self.map, cmd, None)?;
                let late = release.elapsed();
                stats.sends.record(late);
                stats.late += u64::from(late > Duration::from_millis(1));
                seat.observe(&self.map, dt, &mut stats)?;
            }
        }
        for seat in &mut seats {
            let info = seat.client.stats();
            stats.sent += info.inputs;
            stats.received += info.received;
            stats.snapshots += info.snapshots;
            stats.invalid += info.invalid;
            stats.blocked += info.blocked;
            stats.finished += usize::from(seat.finished);
            stats.resumes += usize::from(seat.resumed);
            seat.client.disconnect();
        }
        Ok(stats)
    }
}

fn wait_until(when: Instant) {
    let remaining = when.saturating_duration_since(Instant::now());
    if remaining > Duration::from_micros(300) {
        thread::sleep(remaining - Duration::from_micros(200));
    }
    while Instant::now() < when {
        std::hint::spin_loop();
    }
}

#[derive(Default)]
struct Measures {
    sends: Histogram,
    arrivals: Histogram,
    jitter: Histogram,
    observer: Histogram,
    late: u64,
    sent: u64,
    received: u64,
    snapshots: u64,
    invalid: u64,
    blocked: u64,
    finished: usize,
    resumes: usize,
}
impl Measures {
    fn merge(&mut self, other: Self) {
        self.sends.merge(&other.sends);
        self.arrivals.merge(&other.arrivals);
        self.jitter.merge(&other.jitter);
        self.observer.merge(&other.observer);
        self.late += other.late;
        self.sent += other.sent;
        self.received += other.received;
        self.snapshots += other.snapshots;
        self.invalid += other.invalid;
        self.blocked += other.blocked;
        self.finished += other.finished;
        self.resumes += other.resumes;
    }
}

pub fn replay(args: impl Iterator<Item = OsString>) -> Result<()> {
    let scenario = &Scenario::parse(args)?;
    let connections = scenario.prepare()?;
    let mut m = Measures::default();
    let start = Instant::now() + Duration::from_millis(200);
    thread::scope(|s| -> Result<()> {
        let joins = connections
            .into_iter()
            .map(|clients| s.spawn(move || scenario.drive(start, clients)))
            .collect::<Vec<_>>();
        for j in joins {
            m.merge(j.join().ok().context("replay worker")??);
        }
        Ok(())
    })?;
    let goal = (scenario.players * (scenario.inputs.len() + TAIL)) as u64;
    let dist = |v: &Histogram| {
        serde_json::json!({"n":v.count,"p99_ns":v.permille(990),"max_ns":v.max,
        "bins_ns":v.occupied().collect::<Vec<_>>()})
    };
    println!(
        "{}",
        serde_json::json!({
            "scope":"client endpoint only, reconcile against server and durable row readback",
            "players":scenario.players,"workers":scenario.workers,"resumes":m.resumes,
            "tick_ns":scenario.physics.rate.interval().as_nanos(),"applied":scenario.inputs.len(),
            "elapsed_ns":start.elapsed().as_nanos(),"scheduled":goal,"sent":m.sent,"received":m.received,
            "finished":m.finished,"snapshots":m.snapshots,"blocked":m.blocked,"invalid":m.invalid,"late":m.late,
            "lag":dist(&m.sends),"poll_spacing":dist(&m.observer),"interarrival":dist(&m.arrivals),"jitter":dist(&m.jitter)
        })
    );
    ensure!(
        m.sends.count == goal && m.sent == goal && m.blocked == 0 && m.invalid == 0,
        "INVALID incomplete workload"
    );
    ensure!(
        m.late * 100 <= goal,
        "INVALID generator send lag p99 over 1 ms"
    );
    ensure!(
        m.finished == scenario.players && m.snapshots > 0,
        "INVALID missing finish"
    );
    Ok(())
}
