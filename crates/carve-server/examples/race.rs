//! Synchronized course completion. Use a fresh DB and the inputs emitted
//! by the course_run integration example. Includes codec and persistence.
mod bench_support;
use anyhow::{Context, Result, ensure};
use bench_support::{Wire, memory};
use carve_db::{Sqlite, Storage};
use carve_net::{Input, PLAYERS, TickInput, encode};
use carve_plugins::{Phase, ghost::Ghost};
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
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    ensure!(
        (4..=5).contains(&args.len()),
        "race MAP INPUTS NEW.sqlite PLAYERS [PROPS.cvp]"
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
    ensure!((1..=PLAYERS).contains(&n) && (1..=1_000_000).contains(&ticks));
    let path = Path::new(&args[2]);
    File::create_new(path)?;
    let mut server = Server::open(arena, physics, path, None)?;
    let mut wire = Vec::new();
    for i in 0..n {
        ensure!(server.join(&format!("racer-{i}"), false)? == i);
        wire.push(Wire::default());
    }
    let board = server.session(0).context("runner")?.runner.board();
    let mut batch = [None; PLAYERS];
    let mut samples = Vec::with_capacity(ticks as usize);
    let mut finish = 0;
    let mut bytes = 0;
    let mut peak = 0;
    let mut pre_finish = 0;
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
            for i in 0..n {
                bytes += black_box(peers.packet(i as u64 + 1, Some(i)))
                    .context("pose")?
                    .len();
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
        if tick.is_multiple_of(1000) || tick + 1 == ticks {
            pre_finish = memory()?.0;
            peak = peak.max(pre_finish);
        }
        if server
            .session(0)
            .is_some_and(|s| s.runner.phase() == Phase::Finished)
            && finish == 0
        {
            finish = tick;
        }
    }
    ensure!(finish > 0);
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
                && r.readout().elapsed_ns == expected
                && r.pr_ns == Some(expected)
                && r.wr_ns == Some(expected),
            "runner {i}"
        );
    }
    let (rss, hwm) = memory()?;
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
    drop(server);
    let db = Sqlite::open(path)?;
    let mut count = 0;
    for offset in (0..n).step_by(8) {
        for rec in db.top(board, offset, 8)? {
            ensure!(rec.run.elapsed_ns == expected);
            let replay = Ghost::open(db.replay(rec.id)?)?;
            ensure!(replay.frames() == rec.run.ticks + 1);
            count += 1;
        }
    }
    ensure!(count == n);
    println!("verified {count} saved records and ghosts at {expected} ns");
    Ok(())
}
