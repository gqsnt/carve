//! Release benchmark for one map per process. See tools/bench/server.py.
use anyhow::{Context, Result, ensure};
use carve_db::Sqlite;
use carve_net::{
    Inbox, Input, Inputs, Line, PLAYERS, Packet, Sender, Text, TickInput, decode, encode,
};
use carve_server::{Arena, Dedicated, Server, TickBatch, catalog};
use carve_sim::{Physics, UserCmd, buttons};
use std::{hint::black_box, path::Path, time::Instant};

#[cfg(target_os = "linux")]
fn memory() -> Result<(u64, u64)> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let kib = |key: &str| -> Result<u64> {
        Ok(status
            .lines()
            .find_map(|s| s.strip_prefix(key))
            .and_then(|s| s.split_ascii_whitespace().next())
            .context("missing /proc RSS field")?
            .parse()?)
    };
    Ok((kib("VmRSS:")?, kib("VmHWM:")?))
}

#[cfg(not(target_os = "linux"))]
fn memory() -> Result<(u64, u64)> {
    Ok((0, 0))
}

struct Pilot {
    id: usize,
    yaw: f32,
    age: u32,
    slow: u32,
    line: u32,
}

impl Pilot {
    fn new(server: &mut Server, id: usize) -> Result<Self> {
        let slot = server.join(&format!("bench-{id:02}"), false)?;
        ensure!(slot == id);
        let yaw = server
            .session(id)
            .context("missing benchmark session")?
            .runner
            .player
            .yaw;
        Ok(Self {
            id,
            yaw,
            age: 0,
            slow: 0,
            line: 0,
        })
    }
    fn generate(&mut self, server: &Server, tick: u32) -> Result<TickInput> {
        let r = &server
            .session(self.id)
            .context("missing benchmark session")?
            .runner;
        let p = r.player;
        if p.velocity.length() < 32. {
            self.slow += 1;
        } else {
            self.slow = 0;
        }
        let seed = self.id as u32 * 37;
        let reset = self.age > 560 + seed % 180 || self.slow > 24 || p.position.z < -20000.;
        let line = if reset {
            self.age = 0;
            self.slow = 0;
            self.line += 1;
            Some(Line {
                id: self.line,
                text: Text::from("!r").ok().context("missing reset")?,
            })
        } else {
            None
        };
        let heading = self.yaw + ((seed + 11) % 23) as f32 - 11.;
        let mut cmd = UserCmd {
            yaw: heading,
            // KSF requires a new jump edge. Hold space only on servers
            // that provide auto-bhop, otherwise press again on contact.
            buttons: if server.host.physics().autobhop || p.grounded() {
                buttons::JUMP
            } else {
                0
            },
            ..UserCmd::default()
        };
        if self.age < 2 || p.speed() < 20. {
            cmd.forward = 400.;
            cmd.buttons |= buttons::FORWARD;
        } else {
            // Alternate side input, steering back toward the initial heading
            // when the velocity vector leaves a runner-specific corridor.
            let aim = p.velocity.y.atan2(p.velocity.x).to_degrees();
            let error = (heading - aim + 180.).rem_euclid(360.) - 180.;
            let width = 10. + (seed % 25) as f32;
            let turn = if error.abs() > width {
                error.signum()
            } else if ((self.age + seed) / (21 + seed % 23)).is_multiple_of(2) {
                1.
            } else {
                -1.
            };
            cmd.yaw = aim + (1.2 + (seed % 17) as f32 * 0.08) * turn;
            cmd.side = -400. * turn;
            cmd.buttons |= if turn > 0. {
                buttons::LEFT
            } else {
                buttons::RIGHT
            };
        }
        if (self.age + seed) % 143 < 17 {
            cmd.buttons |= buttons::DUCK;
        }
        self.age += 1;
        Ok(TickInput {
            tick,
            input: Input {
                view_epoch: r.view_epoch,
                cmd,
            },
            line,
            missing: false,
        })
    }
}

#[derive(Default)]
struct Wire {
    backlog: Inputs,
    inbound: Packet,
    inbox: Inbox,
    sender: Sender,
}
impl Wire {
    fn prepare(&mut self, v: TickInput) -> Result<()> {
        self.backlog.acknowledged = v.tick.checked_sub(7);
        if self.backlog.commands.is_full() {
            self.backlog.commands.remove(0);
        }
        self.backlog.commands.push(v.input);
        self.backlog.first = v.tick + 1 - self.backlog.commands.len() as u32;
        self.backlog.line = v.line;
        self.inbound = encode::inputs(1, &self.backlog).context("input encode")?;
        Ok(())
    }
    fn read(&mut self) -> Result<Option<TickInput>> {
        let batch = decode(black_box(&self.inbound))
            .and_then(|p| p.inputs())
            .context("input decode")?;
        self.inbox.push(&batch);
        Ok(self.inbox.advance())
    }
    fn send(&mut self, s: &Server, i: usize) -> Result<usize> {
        let view = s.view(i, self.inbox.queued()).context("missing view")?;
        let io = &s.session(i).context("missing session")?.runner.io;
        let t = self
            .sender
            .send(1, &view, io, self.inbox.acknowledged(), |p| {
                black_box(p);
            })
            .context("snapshot")?;
        Ok(t.bytes)
    }
}

#[derive(Default)]
struct Counters {
    moving: u64,
    airborne: u64,
    timed: u64,
    jumps: u64,
    restarts: u64,
    teleports: u64,
    bytes: u64,
    gaps: u64,
    errors: u64,
    overflows: u64,
    rss: (u64, u64),
}

fn exercise(s: &mut Server, n: usize, ticks: u32, wire: bool) -> Result<(Vec<u64>, Counters)> {
    const WARM: u32 = 1000;
    let mut pilots = (0..n)
        .map(|id| Pilot::new(s, id))
        .collect::<Result<Vec<_>>>()?;
    let mut connections = if wire {
        (0..n).map(|_| Wire::default()).collect()
    } else {
        Vec::new()
    };
    let mut samples = Vec::with_capacity(ticks as usize);
    let mut c = Counters::default();
    let mut batch: TickBatch = [None; PLAYERS];
    for tick in 1..=WARM + ticks {
        if tick == WARM + 1 {
            c = Counters::default();
        }
        for (i, pilot) in pilots.iter_mut().enumerate() {
            let v = pilot.generate(s, tick)?;
            c.restarts += u64::from(v.line.is_some());
            if wire {
                connections[i].prepare(v)?;
            } else {
                batch[i] = Some(v);
            }
        }
        let start = Instant::now();
        for (i, link) in connections.iter_mut().enumerate() {
            batch[i] = link.read()?;
        }
        let t = s.tick(black_box(&batch));
        for (i, link) in connections.iter_mut().enumerate() {
            if batch[i].is_some() {
                c.bytes += link.send(s, i)? as u64;
            }
        }
        if wire && n > 1 && tick.is_multiple_of(s.host.physics().rate.ticks(0.05)) {
            let mut list = s.peers();
            for i in 0..n {
                let me = list.poses[i].take();
                c.bytes += black_box(encode::peers(i as u64 + 1, &list))
                    .context("roster")?
                    .len() as u64;
                list.poses[i] = me;
            }
        }
        let ns = start.elapsed().as_nanos() as u64;
        if tick > WARM {
            ensure!(t.players as usize == n, "inactive benchmark session");
            samples.push(ns);
        }
        c.teleports += u64::from(t.teleports);
        c.gaps += u64::from(t.gaps);
        c.errors += u64::from(t.errors);
        c.overflows += u64::from(t.overflows);
        for id in 0..n {
            let session = s.session(id).context("lost bot")?;
            let p = session.runner.player;
            c.moving += u64::from(p.speed() > 32.);
            c.airborne += u64::from(!p.grounded());
            c.timed += u64::from(session.runner.readout().phase == carve_sim::game::Phase::Running);
            c.jumps += u64::from(session.last.movement.jumped);
        }
    }
    // Account for inboxes, snapshot history and the sample buffer while
    // all connections are still live, before returning to the caller.
    c.rss = memory()?;
    black_box((&connections, &pilots));
    Ok((samples, c))
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(
        args.len() == 6,
        "measure MAP DB PLAYERS TICKS raw|cache-dir sim|wire"
    );
    let path = Path::new(&args[0]);
    let db = Path::new(&args[1]);
    let n: usize = args[2].parse()?;
    let ticks: u32 = args[3].parse()?;
    let cache = (args[4] != "raw").then(|| Path::new(&args[4]));
    let wire = args[5] == "wire";
    ensure!(
        n <= PLAYERS
            && ticks <= 1_000_000
            && ((n == 0) == (ticks == 0))
            && (wire || args[5] == "sim")
    );
    let start = Instant::now();
    let arena = Arena::load(path, None, cache)?;
    let load_us = start.elapsed().as_micros();
    let cfg = Physics::for_map(&arena.name);
    let mut store = Sqlite::open(db)?;
    let library = catalog(path.parent().context("missing map directory")?)?;
    carve_db::Storage::catalog(&mut store, &library)?;
    let mut server = Server::new(arena.clone(), cfg, Box::new(store))?;
    let ready_us = start.elapsed().as_micros();
    let (mut samples, c) = if n > 0 {
        exercise(&mut server, n, ticks, wire)?
    } else {
        (vec![], Counters::default())
    };
    let (rss, peak) = if n == 0 {
        let service = Dedicated::bind(server, "127.0.0.1:0".parse()?)?;
        let pair = memory()?;
        black_box(service);
        pair
    } else {
        c.rss
    };
    samples.sort_unstable();
    let nobs = samples.len();
    let mean = samples.iter().sum::<u64>() as f64 / nobs.max(1) as f64 / 1000.;
    let pct = |p: usize| {
        let i = (p * nobs).div_ceil(100).saturating_sub(1);
        samples.get(i).copied().unwrap_or_default() as f64 / 1000.
    };
    let percent = |v: u64| 100. * v as f64 / (n * u32::max(ticks, 1) as usize).max(1) as f64;
    let stats = arena.reads;
    ensure!(!stats.read_assets() && stats.cache_errors == 0);
    println!(
        "map,dt_us,players,ticks,mode,cache,map_us,ready_us,rss_kib,hwm_kib,bsp_bytes,cache_bytes,hits,writes,p50_us,p95_us,p99_us,max_us,mean_us,moving_pct,air_pct,timed_pct,jumps,restarts,teleports,wire_bytes,gaps,errors,overflows"
    );
    println!(
        "{},{},{n},{ticks},{},{},{load_us},{ready_us},{rss},{peak},{},{},{},{},{:.3},{:.3},{:.3},{:.3},{mean:.3},{:.2},{:.2},{:.2},{},{},{},{},{},{},{}",
        arena.name,
        cfg.rate.interval().as_micros(),
        args[5],
        if cache.is_some() { "cached" } else { "raw" },
        stats.bytes,
        stats.cache_bytes,
        stats.cache_hits,
        stats.cache_writes,
        pct(50),
        pct(95),
        pct(99),
        pct(100),
        percent(c.moving),
        percent(c.airborne),
        percent(c.timed),
        c.jumps,
        c.restarts,
        c.teleports,
        c.bytes,
        c.gaps,
        c.errors,
        c.overflows
    );
    ensure!(
        n == 0 || percent(c.moving) > 80.,
        "workload failed to keep runners active ({}% moving)",
        percent(c.moving)
    );
    ensure!(
        n == 0 || (c.jumps >= n as u64 && c.timed > 0),
        "workload missed jumps or the timer ({} jumps, {} timed)",
        c.jumps,
        c.timed
    );
    ensure!(
        c.gaps + c.errors + c.overflows == 0,
        "benchmark simulation diagnostics"
    );
    Ok(())
}
