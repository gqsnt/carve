//! Stress one long world record with 32 independent first-person viewers.
pub mod bench_support;
use anyhow::{Context, Result, ensure};
use bench_support::{Wire, memory};
use carve_net::{Input, TickInput};
use carve_server::DEFAULT_CAPACITY;
use carve_server::{Arena, Server};
use carve_sim::{Physics, UserCmd};
use std::{hint::black_box, path::Path, time::Instant};

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    ensure!(args.len() == 2, "spectators <map.bsp> <course_run.sqlite>");
    let arena = Arena::open(Path::new(&args[0]), None)?;
    let physics = Physics::for_map(&arena.name);
    let mut server = Server::open(arena, physics, Path::new(&args[1]), None)?;
    let mut links = Vec::new();
    for i in 0..DEFAULT_CAPACITY {
        ensure!(server.join(&format!("viewer-{i}"), false)? == i);
        links.push(Wire::default());
    }
    let before = memory()?.0;
    let mut loads = [0u64; DEFAULT_CAPACITY];
    for (i, sample) in loads.iter_mut().enumerate() {
        let start = Instant::now();
        server.command(i, "!spec")?;
        *sample = start.elapsed().as_nanos() as u64;
    }
    let started = Instant::now();
    while (0..DEFAULT_CAPACITY).any(|i| !server.session(i).is_some_and(|s| s.runner.watching())) {
        ensure!(
            started.elapsed().as_secs() < 30,
            "replay preparation timeout"
        );
        let inputs: [_; DEFAULT_CAPACITY] = std::array::from_fn(|_| {
            Some(TickInput {
                tick: server.clock() + 1,
                input: Input::default(),
                line: None,
                missing: false,
            })
        });
        ensure!(server.tick(&inputs).errors == 0, "loading");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let ready = started.elapsed().as_secs_f64() * 1000.;
    for i in 0..DEFAULT_CAPACITY {
        server.command(i, &format!("!seek {i}"))?;
    }
    println!(
        "request-first-us={:.3} all-us={:.3} wait-ms={ready:.3} pre-kib={before} loaded-kib={}",
        loads[0] as f64 / 1000.,
        loads.iter().sum::<u64>() as f64 / 1000.,
        memory()?.0
    );
    // Each viewer starts exactly one second apart. No inputs or reads are
    // synchronized across viewers beyond the common server tick.
    let mut batch = [None; DEFAULT_CAPACITY];
    let mut samples = Vec::with_capacity(12000);
    let mut bytes = 0;
    let dt = physics.rate.interval().as_nanos() as u64;
    ensure!(
        dt == 10_000_000,
        "use a 100t bhop replay of at least 162 seconds"
    );
    // Prime the two commands held by the input delay before the first
    // authoritative step. All 13,000 measured and warm-up steps must run.
    for seq in 1..=13002u32 {
        for (i, link) in links.iter_mut().enumerate() {
            link.prepare(TickInput {
                tick: seq,
                input: Input {
                    view_epoch: server.session(i).context("viewer")?.runner.view_epoch,
                    cmd: UserCmd::default(),
                },
                line: None,
                missing: false,
            })?;
        }
        let start = Instant::now();
        for (slot, link) in batch.iter_mut().zip(&mut links) {
            *slot = link.read()?;
        }
        if seq <= 2 {
            ensure!(batch.iter().all(Option::is_none));
            continue;
        }
        let tick = seq - 2;
        let stats = server.tick(black_box(&batch));
        for (i, link) in links.iter_mut().enumerate() {
            bytes += link.send(&server, i)?;
        }
        let ns = start.elapsed().as_nanos() as u64;
        ensure!(
            stats.players as usize == DEFAULT_CAPACITY
                && stats.gaps + stats.errors + stats.overflows == 0
        );
        if tick > 1000 {
            samples.push(ns);
        }
        for i in 0..DEFAULT_CAPACITY {
            let r = &server.session(i).context("lost viewer")?.runner;
            let hud = r.hud_facts();
            ensure!(
                r.watching() && hud.elapsed_ns == dt * u64::from(tick) + i as u64 * 1_000_000_000,
                "viewer {i}, tick {tick}"
            );
        }
    }
    samples.sort_unstable();
    let us = |pct: usize| samples[samples.len() * pct / 100 - 1] as f64 / 1000.;
    let (rss, hwm) = memory()?;
    println!(
        "{} 100t {DEFAULT_CAPACITY} viewers wire 12000 ticks p50={:.3} p95={:.3} p99={:.3} us rss={rss} KiB hwm={hwm} KiB {bytes} B across 13000 ticks",
        server.arena.name,
        us(50),
        us(95),
        us(99)
    );
    black_box((&links, &server));
    Ok(())
}
