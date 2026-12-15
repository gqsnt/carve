use anyhow::{Context, Result, bail, ensure};
use carve_server::{Arena, Dedicated, Rules, Server};
use std::{
    net::SocketAddr,
    path::PathBuf,
    time::{Duration, Instant},
};

const USAGE: &str = "carve-server <map.bsp> [options]
  --bind IP:PORT       listen address, default 127.0.0.1:27025
  --db FILE            SQLite WAL database, default carve-server.sqlite
  --cache DIR          decoded gameplay cache, default carve-cache
  --no-cache           decompress every requested lump
  --props FILE         optional collision-only .cvp supplement
  --preset NAME        auto, surf, bhop, ksf, sj or sdk (SDK reference body)
  --tick RATE          66.666, 100 or 128
  --auto on|off        automatic jump on landing
  --ramp-fix on|off    surface recovery
  --speed NUMBER       ground run speed
  --air-accel NUMBER   air acceleration
  --max-velocity NUM   per-axis velocity cap
  --seconds NUMBER     exit after a fixed duration and print traffic counts";

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let Some(map) = args.next() else {
        bail!("{USAGE}");
    };
    if map == "--help" || map == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    let path = PathBuf::from(map);
    let mut db = PathBuf::from("carve-server.sqlite");
    let mut bind: SocketAddr = "127.0.0.1:27025".parse()?;
    let mut props = None;
    let mut cache = Some(PathBuf::from("carve-cache"));
    let mut rules = Rules::default();
    let mut limit = None;
    while let Some(flag) = args.next() {
        let flag = flag.to_str().context("invalid option")?;
        if flag == "--help" {
            println!("{USAGE}");
            return Ok(());
        }
        if flag == "--no-cache" {
            cache = None;
            continue;
        }
        let value = args
            .next()
            .with_context(|| format!("missing value for {flag}"))?;
        let text = || value.to_str().context("expected text");
        match flag {
            "--db" => db = PathBuf::from(value),
            "--cache" => cache = Some(PathBuf::from(value)),
            "--props" => props = Some(PathBuf::from(value)),
            "--bind" => bind = text()?.parse()?,
            "--seconds" => {
                let d = Duration::try_from_secs_f64(text()?.parse()?)?;
                ensure!(d <= Duration::from_secs(31_536_000), "invalid duration");
                limit = Some(d);
            }
            _ => rules.set(flag, text()?)?,
        }
    }

    let start = Instant::now();
    let arena = Arena::load(&path, props.as_deref(), cache.as_deref())?;
    let elapsed = start.elapsed();
    let physics = rules.resolve(&arena.name)?;
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let server = Server::open(arena.clone(), physics, &db, Some(dir))?;
    let main = server
        .host
        .courses()
        .track(0)
        .context("missing main track")?;
    println!(
        "Carve  {}  {:?} {:?}  dt {:?}  air {}  auto {}  ramp {}",
        arena.name,
        arena.identity,
        physics.body,
        physics.rate.interval(),
        physics.air_accel,
        physics.autobhop,
        physics.ramp_fix
    );
    println!(
        "gameplay {:.3} ms  BSP reads {} B  extra hulls {}  courses {}  main timed {}  zones {:?}",
        elapsed.as_secs_f64() * 1000.,
        arena.reads.bytes,
        arena.extra_hulls,
        server.host.courses().tracks.len(),
        main.complete,
        server.host.courses().source
    );
    println!("reads {:?}", arena.reads);
    println!(
        "collision {:?}\nentities {:?}",
        arena.map.collision.stats, arena.map.stats
    );
    let mut service = Dedicated::bind(server, bind)?;
    println!(
        "UDP {} ready in {:.3} ms  SQLite WAL {}",
        service.local_addr()?,
        start.elapsed().as_secs_f64() * 1000.,
        db.display()
    );
    service.run(limit)?;
    println!("{:?}", service.traffic());
    Ok(())
}
