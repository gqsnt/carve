//! Row 3. Probe process only. Count live Rust allocator bytes across every
//! thread. The observer separately sees SQLite, allocator slack and stacks in PSS.
use anyhow::{Context, Result, ensure};
use carve_db::{Sqlite, Storage};
use carve_net::{Input, TickInput};
use carve_server::Server;
use carve_sim::{Physics, TickRate, UserCmd, buttons};
use stats_alloc::{INSTRUMENTED_SYSTEM, StatsAlloc};
use std::{
    alloc::System,
    io::{self, Write},
    time::Instant,
};

#[path = "../tests/common/mod.rs"]
#[allow(dead_code)]
mod common;

#[global_allocator]
static ALLOC: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

fn live() -> usize {
    let s = ALLOC.stats();
    s.bytes_allocated.saturating_sub(s.bytes_deallocated)
}

const N: usize = 32;
const HZ: u32 = 128;

#[cfg(feature = "postgres")]
fn churn_service() -> Result<carve_db::StorageService> {
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    let root = std::env::var_os("PGHOST").context("private socket")?;
    carve_db::StorageService::postgres(
        &dsn,
        carve_db::FileBlobStore::new(std::path::Path::new(&root).join("plateau-blobs")),
        &[],
    )
}

#[cfg(not(feature = "postgres"))]
fn churn_service() -> Result<carve_db::StorageService> {
    anyhow::bail!("enable carve-server/postgres for churn")
}

fn sample(s: &Server, cycle: u32, restarts: u64, churn: u64, active: usize) -> Result<()> {
    let owned = live();
    let mut capture = 0;
    for i in 0..N {
        capture += s.session(i).context("missing seat")?.runner.capture_bytes();
    }
    println!(
        "sample {cycle} {} {restarts} {churn} {owned} {capture} {} {active}",
        s.clock(),
        s.online()
    );
    io::stdout().flush()?;
    let mut line = String::new();
    ensure!(io::stdin().read_line(&mut line)? > 0, "observer left");
    Ok(())
}

fn main() -> Result<()> {
    carve_sim::check_environment()?;
    let arg = std::env::args().nth(1).context("plateau, churn or short")?;
    let (ticks, cycles, pace) = match arg.as_str() {
        "plateau" => (1800 * HZ, 16, false),
        "churn" => (30 * HZ, 21, true),
        "short" => (12 * HZ, 4, false),
        _ => anyhow::bail!("unknown cell"),
    };
    let before = live();
    let planted = std::hint::black_box(vec![0xa5u8; 2 << 20]);
    let peak = live();
    ensure!(peak >= before + (2 << 20), "allocator sensor");
    drop(planted);
    let after = live();
    ensure!(after == before, "allocator leak control");
    println!("allocator {before} {peak} {after}");
    let cfg = Physics {
        rate: TickRate::OneTwentyEight,
        ..Physics::BHOP
    };
    let arena = common::arena()?;
    let service = pace.then(churn_service).transpose()?;
    let db: Box<dyn Storage> = if let Some(service) = &service {
        service.world(&arena.name, arena.identity.directory)?
    } else {
        let mut db = Sqlite::memory()?;
        common::add_course(&mut db)?;
        Box::new(db)
    };
    let mut s = Server::new(arena, cfg, db)?;
    let names: [_; N] = std::array::from_fn(|i| format!("Runner{i:03}"));
    for (i, name) in names.iter().enumerate() {
        ensure!(s.join(name, false)? == i, "seat");
    }
    let mut restarts = 0;
    let mut churn = 0;
    let mut batch = [None; N];
    for cycle in 0..=cycles {
        let start = Instant::now();
        // Keep full counters through warmup. At 8 joins/s the 1024-slot
        // queue and leased flag buffers take longer to cycle than CIN.
        for t in 0..ticks {
            if pace {
                std::thread::sleep(
                    (start + cfg.rate.interval() * t).saturating_duration_since(Instant::now()),
                );
                if t % HZ == 0 {
                    for (i, name) in names.iter().enumerate().take(8) {
                        s.leave(i);
                        ensure!(s.join(name, false)? == i, "rejoin");
                        churn += 1;
                    }
                }
            }
            let seq = s.clock() + 1;
            for (i, dst) in batch.iter_mut().enumerate() {
                // Includes a permanent every-command restarter. The rest
                // alternate short active runs with offset landing/jump resets.
                if (seq + i as u32).is_multiple_of(1 << (i % 7)) {
                    s.command(i, "!r")?;
                    restarts += 1;
                }
                let epoch = s.session(i).context("seat")?.runner.view_epoch;
                let cmd = UserCmd {
                    forward: 250.,
                    side: if seq % 24 < 12 { 180. } else { -180. },
                    yaw: (seq % 180) as f32,
                    buttons: buttons::JUMP,
                    ..Default::default()
                };
                *dst = Some(TickInput {
                    tick: seq,
                    input: Input {
                        view_epoch: epoch,
                        cmd,
                    },
                    missing: false,
                    line: None,
                });
            }
            let tick = s.tick(&batch);
            ensure!(
                tick.players == N as u32 && tick.gaps + tick.errors + tick.overflows == 0,
                "incomplete tick {tick:?}"
            );
        }
        s.flush_records()?;
        let active = live();
        let observe = || sample(&s, cycle, restarts, churn, active);
        if let Some(service) = &service {
            service.observe_drained(observe)?;
        } else {
            observe()?;
        }
    }
    Ok(())
}
