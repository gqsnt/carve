//! Release benchmark for one map per process. See tools/bench/server.py.
use anyhow::{Context, Result, ensure};
use carve_db::{FileBlobStore, Sqlite, Store};
use carve_net::{Input, Line, Text, TickInput, VISIBLE_PEERS, encode};
use carve_server::{
    Arena, Dedicated, Server, catalog,
    interest::{Budget, Interest, Slots},
};
use carve_sim::{Mode, Physics, UserCmd, buttons};
use std::{hint::black_box, path::Path, time::Instant};

mod bench_support;
use bench_support::{Wire, memory};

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
            // Surf requires a new jump edge. Hold space only on servers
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

// One extra line per player per two seconds, staggered. A pilot's
// original restart always wins a collision. Keep the movement in generate()
// unchanged for the v0.1 comparison and both expanded storage backends.
const MIX: [&str; 10] = [
    "!wr",
    "!top",
    "!pr",
    "!mapsleft",
    "!style",
    "!strafetrainer on",
    "!rank",
    "!mapinfo",
    "!save",
    "!ssj all",
];
impl Pilot {
    fn mixed(&mut self, s: &Server, v: &mut TickInput) -> Result<bool> {
        let span = s.host.physics().rate.ticks(2.);
        let at = v.tick + self.id as u32 * span / s.capacity() as u32;
        if v.line.is_some() || !at.is_multiple_of(span) {
            return Ok(false);
        }
        let count = MIX.len() - usize::from(s.host.setup().mode == Mode::Surf);
        self.line += 1;
        v.line = Some(Line {
            id: self.line,
            text: MIX[(self.id + (at / span) as usize) % count].try_into()?,
        });
        Ok(true)
    }
}

#[derive(Default)]
struct Counters {
    commands: u64,
    capture: usize,
    warm_bytes: usize,
    wall_ms: u128,
    warm_rss: u64,
    vm_kib: u64,
    pg_peak: u64,
    signals: u64,
    dropped: u64,
    moving: u64,
    airborne: u64,
    timed: u64,
    jumps: u64,
    restarts: u64,
    teleports: u64,
    bytes: u64,
    shed: u64,
    held: u64,
    max_probes: usize,
    gaps: u64,
    errors: u64,
    overflows: u64,
    rss: (u64, u64),
}

fn exercise(s: &mut Server, n: usize, ticks: u32, mode: &str) -> Result<(Vec<u64>, Counters)> {
    const WARM: u32 = 1000;
    let wire = mode != "sim";
    let paced = mode == "capture";
    let hub = mode == "hub";
    let expanded = mode == "secure" || paced || hub;
    let pg = s.host.backend().durability() == carve_db::Durability::Postgres;
    let dt = s.host.physics().rate.interval();
    let mut pilots = (0..n)
        .map(|id| Pilot::new(s, id))
        .collect::<Result<Vec<_>>>()?;
    if expanded {
        for i in 0..n {
            s.command(i, "!strafetrainer on")?;
            if s.host.setup().mode == Mode::Bhop {
                s.command(i, "!ssj all")?;
            }
        }
    }
    let mut connections = if wire {
        (0..n)
            .map(|i| Wire::new(s, i, expanded))
            .collect::<Result<Vec<_>>>()?
    } else {
        Vec::new()
    };
    let mut samples = Vec::with_capacity(ticks as usize);
    let mut c = Counters::default();
    let mut skipped = vec![0u32; n];
    let mut batch = vec![None; s.capacity()];
    let mut grid = Interest::new(if hub && n > VISIBLE_PEERS { n } else { 0 });
    let mut recipients = (0..if hub { n } else { 0 })
        .map(|_| (Slots::default(), Budget::default()))
        .collect::<Vec<_>>();
    let mut frame = 0u32;
    let mut measured = Instant::now();
    let mut next = measured;
    for tick in 1..=WARM + ticks {
        if tick == WARM + 1 {
            c = Counters::default();
            if paced {
                for i in 0..n {
                    c.warm_bytes += s.session(i).context("runner")?.runner.capture_bytes();
                }
                c.warm_rss = memory()?.0;
                measured = Instant::now();
                next = measured;
            }
        }
        for (i, pilot) in pilots.iter_mut().enumerate() {
            let mut v = pilot.generate(s, tick)?;
            c.restarts += u64::from(v.line.is_some());
            if expanded && pilot.mixed(s, &mut v)? {
                c.commands += 1;
            }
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
                let size = link.send(s, i)? as u64;
                c.bytes += size;
                if hub {
                    let budget = &mut recipients[i].1;
                    budget.refill(65_536, dt.as_secs_f32());
                    budget.debit(size);
                }
            }
        }
        if wire && n > 1 && tick.is_multiple_of(s.host.physics().rate.ticks(0.05)) {
            // The same shared 32-slot path and per-recipient overflow
            // selection as Dedicated::tick, at the same roster period.
            frame += 1;
            let common = if n <= VISIBLE_PEERS {
                Some(encode::Roster::new(&s.peers()).context("pose list")?)
            } else {
                grid.rebuild(s);
                None
            };
            for (i, link) in connections.iter_mut().enumerate() {
                let sent = if let Some(roster) = &common {
                    link.roster(roster, i)?
                } else {
                    let (slots, budget) = &mut recipients[i];
                    let shed = if budget.admits(800) { 0 } else { 2 };
                    let list = grid.select(s, i, slots, shed, frame);
                    c.held += u64::from(list.held.count_ones());
                    link.peers(&list)?
                };
                if hub {
                    let budget = &mut recipients[i].1;
                    if !budget.admits(sent) {
                        c.shed += 1;
                        continue;
                    }
                    budget.debit(sent as u64);
                }
                c.bytes += sent as u64;
            }
            c.max_probes = c.max_probes.max(grid.probes);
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
        for (id, skip) in skipped[..n].iter_mut().enumerate() {
            let session = s.session(id).context("lost bot")?;
            *skip += u32::from(batch[id].is_none() || session.last.died);
            let p = session.runner.player;
            c.moving += u64::from(p.speed() > 32.);
            c.airborne += u64::from(!p.grounded());
            c.timed +=
                u64::from(session.runner.hud_facts().phase == carve_sim::game::Phase::Running);
            c.jumps += u64::from(session.last.movement.jumped);
        }
        if paced {
            if pg && tick.is_multiple_of(s.host.physics().rate.ticks(1.)) {
                c.pg_peak = c.pg_peak.max(bench_support::daemon()?[0]);
            }
            next += dt;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    }
    c.wall_ms = measured.elapsed().as_millis();
    // Account for inboxes, snapshot history and the sample buffer while
    // all connections are still live, before returning to the caller.
    for (id, skip) in skipped[..n].iter().enumerate() {
        let r = &s.session(id).context("session")?.runner;
        c.capture += r.capture_bytes();
        let stats = r.signals().context("missing telemetry")?;
        c.signals += u64::from(stats.flags.into_iter().sum::<u32>());
        c.dropped += u64::from(stats.dropped);
        ensure!(
            stats.samples + u64::from(*skip) == u64::from(ticks + WARM),
            "runner {id} got {stats} and {skip} skipped hooks in {ticks}+{WARM} ticks"
        );
    }
    c.rss = memory()?;
    c.vm_kib = bench_support::virtual_size()?;
    black_box((&connections, &pilots, &grid, &recipients));
    Ok((samples, c))
}

fn main() -> Result<()> {
    eprintln!("Row 9 diagnostic only. Runner cost excludes the Hub schedule and the network.");
    let args: Vec<_> = std::env::args().skip(1).collect();
    ensure!(
        matches!(args.len(), 6 | 7),
        "measure MAP DB PLAYERS TICKS raw|cache-dir sim|wire|secure|capture|hub [sqlite|postgres]"
    );
    let path = Path::new(&args[0]);
    let db = Path::new(&args[1]);
    let n: usize = args[2].parse()?;
    let ticks: u32 = args[3].parse()?;
    let cache = (args[4] != "raw").then(|| Path::new(&args[4]));
    let mode = args[5].as_str();
    let pg = match args.get(6).map(String::as_str) {
        Some("postgres") => true,
        Some("sqlite") | None => false,
        _ => anyhow::bail!("unknown storage"),
    };
    ensure!(
        (n <= VISIBLE_PEERS || mode == "hub" && n <= carve_net::MAX_RUNNERS)
            && (mode != "hub" || n >= 2)
            && ticks <= 1_000_000
            && ((n == 0) == (ticks == 0))
            && matches!(mode, "sim" | "wire" | "secure" | "capture" | "hub")
    );
    let start = Instant::now();
    let arena = Arena::load(path, None, cache)?;
    let load_us = start.elapsed().as_micros();
    let cfg = Physics::for_map(&arena.name);
    let library = catalog(path.parent().context("missing map directory")?)?;
    let store: Box<dyn Store> = if pg {
        carve_db::serve_postgres(
            &std::env::var("CARVE_TEST_POSTGRES")?,
            FileBlobStore::for_db(db),
            &arena.name,
            arena.identity.directory,
            &library,
        )?
    } else {
        let mut store = Sqlite::open(db)?;
        store.install_catalog(&library)?;
        Box::new(store)
    };
    let mut server = Server::new(arena.clone(), cfg, store)?;
    if mode == "hub" {
        server.set_capacity(n)?;
        for name in ["race", "knockout", "wrpace"] {
            server.enable_event(name)?;
        }
    }
    let backend = server.host.backend().durability();
    let surf = server.host.setup().mode == Mode::Surf;
    let mode_modules = if surf { "surf" } else { "bhop+ssj" };
    let mut modules =
        format!("{mode_modules}+practice+zones+replays+mapvote+admin+anticheat+strafetrainer");
    for plugin in server.event_names() {
        modules.push('+');
        modules.push_str(plugin);
    }
    let mix = if matches!(mode, "secure" | "capture" | "hub") {
        format!("!r+{}", MIX[..MIX.len() - usize::from(surf)].join("+"))
    } else if n > 0 {
        "!r".into()
    } else {
        "idle".into()
    };
    let ready_us = start.elapsed().as_micros();
    let (mut samples, c) = if n > 0 {
        exercise(&mut server, n, ticks, mode)?
    } else {
        (vec![], Counters::default())
    };
    let [pg_rss, pg_hwm, pg_pss] = if pg { bench_support::daemon()? } else { [0; 3] };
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
        "map,dt_us,players,ticks,mode,cache,map_us,ready_us,rss_kib,hwm_kib,bsp_bytes,cache_bytes,hits,writes,p50_us,p95_us,p99_us,max_us,mean_us,moving_pct,air_pct,timed_pct,jumps,restarts,teleports,wire_bytes,gaps,errors,overflows,backend,modules,command_mix,extra_commands,cin_bytes,flags,dropped_flags,pg_rss_kib,pg_sum_hwm_kib,pg_pss_kib,warm_cin_bytes,warm_rss_kib,wall_ms,vm_kib,pg_sample_peak_kib,udp_payload_mbps,avatar_shed,held_poses,max_probes"
    );
    println!(
        "{},{},{n},{ticks},{},{},{load_us},{ready_us},{rss},{peak},{},{},{},{},{:.3},{:.3},{:.3},{:.3},{mean:.3},{:.2},{:.2},{:.2},{},{},{},{},{},{},{},{backend},{modules},{mix},{},{},{},{},{pg_rss},{pg_hwm},{pg_pss},{},{},{},{},{},{:.5},{},{},{}",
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
        c.overflows,
        c.commands,
        c.capture,
        c.signals,
        c.dropped,
        c.warm_bytes,
        c.warm_rss,
        c.wall_ms,
        c.vm_kib,
        c.pg_peak,
        c.bytes as f64 * 8. / (cfg.rate.interval().as_micros() as f64 * ticks.max(1) as f64),
        c.shed,
        c.held,
        c.max_probes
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
