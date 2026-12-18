//! Private single-host loopback fixture. Drive with carve-lab replay-load.
//! This wraps the production Hub. It does not advance a synthetic clock.
use anyhow::{Context, Result, ensure};
use carve_db::FileBlobStore;
use carve_net::auth::{self, Issuer, Policy};
use carve_server::{ServerConfig, ServerRuntime, runtime};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};
#[path = "../tests/common/mod.rs"]
#[allow(dead_code)]
mod common;

fn main() -> Result<()> {
    carve_sim::check_environment()?;
    let players = std::env::args()
        .nth(1)
        .context("players")?
        .parse::<usize>()?;
    ensure!((1..=carve_net::MAX_RUNNERS).contains(&players), "roster");
    let cluster = PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    ensure!(
        cluster.parent() == Some(Path::new("scratch").canonicalize()?.as_path())
            && cluster
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|s| s.starts_with("pg-test-"))
            && cluster.join("data/postmaster.pid").is_file()
            && dsn
                == format!(
                    "host={} dbname=postgres user={}",
                    cluster.display(),
                    std::env::var("PGUSER")?
                ),
        "requires a disposable cluster"
    );
    let dir = cluster.join(format!("replay-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let arena = common::arena()?;
    let blob_dir = cluster.join("replay-blobs");
    let source = arena.map.revision(42, 0).encode()?;
    fs::write(dir.join("test.cvmap-sim"), source)?;
    let raw = include_str!("../tests/golden/css_bhop_v2.cin.hex").trim();
    let cin = (0..raw.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&raw[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()?;
    fs::write(dir.join("golden.cin"), &cin)?;
    let mut db = carve_db::serve_postgres(&dsn, FileBlobStore::new(&blob_dir)?, "test", 42, &[])?;
    let id = db.map("test", 42)?;
    if db.zones(id)?.is_empty() {
        common::add_course(&mut *db)?;
    }
    drop(db);
    let issuer = Issuer::generate()?;
    for id in 0..players {
        let name = format!("Runner{id:03}");
        issuer
            .mint(
                1001 + id as i64,
                "test",
                &name,
                "dev",
                "carve",
                auth::now() + 240,
            )?
            .save(&dir.join(format!("{name}.ticket")))?;
    }
    let cfg = ServerConfig {
        bind: "127.0.0.1:0".parse()?,
        database: dir.join("unused.sqlite"),
        postgres_env: Some("CARVE_TEST_POSTGRES".into()),
        blob_dir: Some(blob_dir),
        maps_dir: dir.clone(),
        cache_enabled: false,
        mode: "bhop".into(),
        mapcycle: vec!["test".to_owned()],
        auth: carve_server::ServerAuth {
            policy: Policy {
                allow_guest: false,
                issuer: issuer.public_key(),
                ..Default::default()
            },
            ..Default::default()
        },
        hub: runtime::Config {
            enabled: true,
            capacity: players.max(32),
            key_file: dir.join("test.seed"),
            rotation_seconds: 3600,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut hub = ServerRuntime::bind(cfg.prepare(None, None)?)?;
    let buf = hub.buffers();
    println!(
        "SOCKET requested={} rcvbuf={} sndbuf={} valid={}",
        buf.requested,
        buf.receive,
        buf.send,
        usize::from(buf.qualified())
    );
    anyhow::ensure!(buf.qualified(), "INVALID effective UDP queue");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
        let _ = tx.send("quit".into());
    });
    println!("READY {} {}", hub.local_addr()?, dir.display());
    io::stdout().flush()?;
    hub.serve(Some(Duration::from_secs(180)), Some(rx))?;
    let t = hub.traffic();
    println!("{}", hub.metrics());
    for (generation, h) in hub.timings() {
        println!("HDR {generation} {:?}", h.occupied().collect::<Vec<_>>());
    }
    println!(
        "END inputs={} eligible={} admissions={} ticks={} gaps={} invalid={} io={} errors={} send_errors={} bytes={} late_resets={} over_budget={} streak={} drain_yields={} deadline_yields={} event_packets={} event_overflow={}",
        t.input_packets,
        t.eligible_finishes,
        t.admissions,
        t.ticks,
        t.gaps,
        t.invalid,
        t.io_overflows,
        t.plugin_errors,
        t.send_errors,
        t.bytes_sent,
        t.late_resets,
        t.over_budget,
        t.max_streak,
        t.drain_yields,
        t.deadline_yields,
        t.event_packets,
        t.event_overflow
    );
    Ok(())
}
