//! Synchronized course completion. Use a fresh DB and the inputs emitted
//! by the course_run integration example. Includes codec and persistence.
pub mod bench_support;
use anyhow::{Context, Result, ensure};
use bench_support::{Wire, memory};
use carve_db::{Sqlite, Storage};
use carve_net::{Input, TickInput, encode};
use carve_plugins::{Phase, ghost::Ghost};
use carve_server::DEFAULT_CAPACITY;
use carve_server::{Arena, Server};
use carve_sim::{Physics, UserCmd};
use std::{
    fs::File,
    hint::black_box,
    io::{BufRead, BufReader},
    path::Path,
    time::Instant,
};

fn main() -> Result<()> {
    let mut pg = false;
    let mut secure = false;
    let args: Vec<_> = std::env::args_os()
        .skip(1)
        .filter(|v| {
            if v == "--postgres" {
                pg = true;
                false
            } else if v == "--secure" {
                secure = true;
                false
            } else {
                true
            }
        })
        .collect();
    ensure!(
        (4..=5).contains(&args.len()),
        "race MAP INPUTS NEW.sqlite PLAYERS [PROPS.cvp] [--secure] [--postgres]"
    );
    let arena = Arena::open(Path::new(&args[0]), args.get(4).map(Path::new))?;
    let physics = Physics::for_map(&arena.name);
    let mut reader = BufReader::new(File::open(&args[1])?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let fields = line.split_ascii_whitespace().collect::<Vec<_>>();
    ensure!(
        fields.len() == 5
            && fields[0] == arena.name
            && fields[1].parse::<u32>()? == arena.identity.directory
            && fields[2].parse::<u32>()? == arena.identity.supplement,
        "wrong map or supplement"
    );
    let ticks = fields[3].parse::<u32>()?;
    let expected = fields[4].parse::<u64>()?;
    let n = args[3].to_str().context("players")?.parse::<usize>()?;
    ensure!((1..=DEFAULT_CAPACITY).contains(&n) && (1..=1_000_000).contains(&ticks));
    let path = Path::new(&args[2]);
    let mut server = if pg {
        std::fs::create_dir(path)?;
        let store = carve_db::serve_postgres(
            &std::env::var("CARVE_TEST_POSTGRES")?,
            carve_db::FileBlobStore::new(path),
            &arena.name,
            arena.identity.directory,
            &[],
        )?;
        Server::new(arena, physics, store)?
    } else {
        File::create_new(path)?;
        Server::open(arena, physics, path, None)?
    };
    println!(
        "backend={} secure={secure} mix=course_run",
        server.host.storage().backend()
    );
    let mut wire = Vec::new();
    for i in 0..n {
        ensure!(server.join(&format!("racer-{i}"), false)? == i);
        if secure {
            server.command(i, "!strafetrainer on")?;
            if server.host.setup().mode == carve_sim::Mode::Bhop {
                server.command(i, "!ssj all")?;
            }
        }
        wire.push(Wire::new(&server, i, secure)?);
    }
    let board = server.session(0).context("runner")?.runner.board();
    let mut batch = [None; DEFAULT_CAPACITY];
    let mut samples = Vec::with_capacity(ticks as usize);
    let mut finish = 0;
    let mut bytes = 0;
    let mut peak = 0;
    let mut pre_finish = 0;
    let mut at_finish = (0, 0);
    let mut worst = (0, 0);
    for seq in 1..=ticks + 2 {
        let input = if seq <= ticks {
            line.clear();
            reader.read_line(&mut line)?;
            let mut fields = line.split_ascii_whitespace();
            let mut take = || fields.next().context("truncated input");
            let input = Input {
                view_epoch: take()?.parse()?,
                cmd: UserCmd {
                    pitch: take()?.parse()?,
                    yaw: take()?.parse()?,
                    forward: take()?.parse()?,
                    side: take()?.parse()?,
                    up: take()?.parse()?,
                    buttons: take()?.parse()?,
                },
            };
            ensure!(input.cmd.valid() && fields.next().is_none());
            input
        } else {
            Input::default()
        };
        for link in &mut wire {
            link.prepare(TickInput {
                tick: seq,
                input,
                line: None,
                missing: false,
            })?;
        }
        let start = Instant::now();
        for (slot, link) in batch.iter_mut().zip(&mut wire) {
            *slot = link.read()?;
        }
        if seq <= 2 {
            ensure!(batch.iter().all(Option::is_none));
            continue;
        }
        let tick = seq - 2;
        let stats = server.tick(black_box(&batch));
        for (i, link) in wire.iter_mut().enumerate() {
            bytes += link.send(&server, i)?;
        }
        if n > 1 && tick.is_multiple_of(physics.rate.ticks(0.05)) {
            let peers = encode::Roster::new(&server.peers()).context("roster")?;
            for (i, link) in wire.iter_mut().enumerate() {
                bytes += link.roster(&peers, i)?;
            }
        }
        let ns = start.elapsed().as_nanos() as u64;
        samples.push(ns);
        ensure!(
            stats.players as usize == n && stats.gaps + stats.errors + stats.overflows == 0,
            "tick {tick}: {stats:?}"
        );
        if ns > worst.1 {
            worst = (tick, ns);
        }
        if ns > 1_000_000 {
            println!("tick {tick} took {:.3} us", ns as f64 / 1000.);
        }
        if server
            .session(0)
            .is_some_and(|s| s.runner.phase() == Phase::Finished)
            && finish == 0
        {
            finish = tick;
            at_finish = memory()?;
            peak = peak.max(at_finish.0);
        }
        if tick.is_multiple_of(1000) || tick + 1 == ticks {
            let current = memory()?.0;
            if finish == 0 {
                pre_finish = current;
            }
            peak = peak.max(current);
        }
    }
    ensure!(finish > 0);
    let cin_bytes = (0..n)
        .filter_map(|id| server.session(id))
        .map(|s| s.runner.capture_bytes())
        .sum::<usize>();
    let start = Instant::now();
    server.flush_records()?;
    println!(
        "pending save drain {:.3} us",
        start.elapsed().as_secs_f64() * 1e6
    );
    for i in 0..n {
        let r = &server.session(i).context("player")?.runner;
        ensure!(
            r.phase() == Phase::Finished
                && r.hud_facts().elapsed_ns == expected
                && r.pr_ns == Some(expected)
                && r.wr_ns == Some(expected),
            "runner {i}"
        );
    }
    let (rss, hwm) = memory()?;
    peak = peak.max(rss);
    let [pg_rss, pg_hwm, pg_pss] = if pg { bench_support::daemon()? } else { [0; 3] };
    println!(
        "finish_kib={} finish_hwm_kib={} cin_bytes={cin_bytes} pg_rss_kib={pg_rss} pg_sum_hwm_kib={pg_hwm} pg_pss_kib={pg_pss}",
        at_finish.0, at_finish.1
    );
    let save_us = samples[finish as usize - 1] as f64 / 1000.;
    samples.sort_unstable();
    let us = |pct: usize| samples[(samples.len() * pct).div_ceil(100) - 1] as f64 / 1000.;
    println!(
        "{} dt_us={} n={n} ticks={ticks} p50={:.3} p95={:.3} p99={:.3} finish_us={save_us:.3} max_us={:.3} at={} rss_kib={rss} before_kib={pre_finish} peak_sample_kib={peak} hwm_kib={hwm} bytes={bytes}",
        server.arena.name,
        physics.rate.interval().as_micros(),
        us(50),
        us(95),
        us(99),
        us(100),
        worst.0
    );
    black_box(&wire);
    let mut sqlite;
    let db: &mut dyn Storage = if pg {
        server.host.storage()
    } else {
        drop(server);
        sqlite = Sqlite::open(path)?;
        &mut sqlite
    };
    db.poll()?;
    let mut count = 0;
    for offset in (0..n).step_by(8) {
        for rec in db.top(board, offset, 8)? {
            ensure!(rec.run.elapsed_ns == expected);
            // A live projection may demand-page a cold ghost. This check is
            // outside the timing and RSS samples and includes every record.
            let start = Instant::now();
            let replay = loop {
                match db.replay(rec.id) {
                    Ok(bytes) => break Ghost::open(bytes)?,
                    Err(_) if pg && start.elapsed().as_secs() < 2 => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        db.poll()?;
                    }
                    Err(e) => return Err(e),
                }
            };
            ensure!(replay.frames() == rec.run.ticks + 1);
            count += 1;
        }
    }
    ensure!(count == n);
    println!("verified {count} saved records and ghosts at {expected} ns");
    Ok(())
}
