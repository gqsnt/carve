use anyhow::{Context, Result, bail, ensure};
use carve_server::{ServerConfig, ServerRuntime, map_name};
use std::{
    io::{self, BufRead, IsTerminal, Read},
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, sync_channel},
    time::{Duration, Instant},
};

const USAGE: &str = "carve-server [map.bsp|map.cvmap-sim] [options]
  --config FILE        read server.toml (default in working directory if present)
  --no-config          ignore server.toml
  --name NAME          server browser name
  --bind IP:PORT       listen address, default 127.0.0.1:27025
  --hub                multi-world Hub, configured by [hub]
  --max-players N      single-map slots, 1..512 (Hub uses [hub].capacity)
  --maps-dir DIR       directory containing BSP or cooked simulation files
  --map NAME           start here instead of the first mapcycle entry
  --mapcycle A,B,C     ordered vote rotation, defaults to matching maps
  --mode NAME          auto, surf, surf_66, bhop, bhop_100 or sdk (SDK reference body)
  --plugins LIST       comma-separated practice,zones,replays,mapvote,admin
  --db FILE            SQLite WAL database, default carve-server.sqlite
  --cache DIR          decoded gameplay cache, default carve-cache
  --no-cache           decompress every requested lump
  --props FILE         collision-only .cvp supplement for starting map
  --props-dir DIR      optional <map>.cvp supplements
  --tick RATE          66.666, 100 or 128
  --auto on|off        automatic jump on landing
  --ramp-fix on|off    surface recovery
  --jump-align on|off  align takeoff to the ground probe
  --contact-offset on|off  extra CS:S airborne world clearance
  --equalize-weapon-speed on|off  use the full run speed with every weapon
  --speed NUMBER       ground run speed
  --air-accel NUMBER   air acceleration
  --max-velocity NUM   per-axis velocity cap
  --manage ACTION ISSUER PROVIDER SUBJECT [ROLE]
                       offline reserve, ban, unban, mute, role, erase
  --manage revoke-key ISSUER KID [REASON]
  --manage unrevoke-key ISSUER KID
  --manage erase-local ID     erase an archived or local profile by database ID
  --manage backup DIR         save a database and blob snapshot with SHA-256 manifest
  --manage check [--repair-from BLOBS]
                              verify all retained files and optionally repair from a donor
  --manage review RUN STATUS
                       pending_review, active, invalidated, restored
  --console            read admin commands from stdin (automatic on a terminal)
  --no-console         ignore stdin
  --seconds NUMBER     exit after a fixed duration and print traffic counts";

fn console() -> Result<Receiver<String>> {
    let (tx, rx) = sync_channel(16);
    std::thread::Builder::new()
        .name("carve-console".into())
        .spawn(move || {
            let mut stdin = io::stdin().lock();
            loop {
                let mut line = String::new();
                match stdin.by_ref().take(1025).read_line(&mut line) {
                    Ok(1..=1024) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Ok(0) => break,
                    _ => {
                        eprintln!(
                            "Admin input exceeded 1024 bytes or was unreadable. Console closed."
                        );
                        break;
                    }
                }
            }
        })?;
    Ok(rx)
}

fn manage(config: &ServerConfig, args: impl Iterator<Item = std::ffi::OsString>) -> Result<()> {
    use carve_db::{
        Principal, RecordId,
        authority::{Eligibility, Operation, Provision},
        hub::Source,
    };
    let fields = args
        .map(|arg| arg.into_string().ok().context("invalid operator argument"))
        .collect::<Result<Vec<_>>>()?;
    let fields: Vec<_> = fields.iter().map(String::as_str).collect();
    if matches!(fields.first(), Some(&"backup" | &"check")) {
        use carve_db::archive::Archive;
        let archive = || match (&config.postgres_env, &config.blob_dir) {
            (None, None) => Archive::sqlite(&config.database),
            #[cfg(feature = "postgres")]
            (Some(k), Some(root)) => Archive::postgres(&std::env::var(k)?, root),
            _ => bail!("requires postgres feature, postgres_env and blob_dir"),
        };
        let report = match fields.as_slice() {
            ["backup", dest] => archive()?.backup(Path::new(dest))?,
            ["check"] => archive()?.check(None)?,
            ["check", "--repair-from", donor] => archive()?.check(Some(Path::new(donor)))?,
            _ => bail!("expected backup DIR or check [--repair-from BLOBS]"),
        };
        println!(
            "{} ok, {} blobs, {} inline proofs, {} repaired",
            fields[0], report.files, report.inline, report.repaired
        );
        return Ok(());
    }
    let op = match fields.as_slice() {
        ["revoke-key", issuer, kid, reason @ ..] if reason.len() <= 1 => Operation::RevokeKey {
            issuer: issuer.to_string(),
            kid: kid.to_string(),
            reason: reason.first().copied().unwrap_or("operator").to_string(),
        },
        ["unrevoke-key", issuer, kid] => Operation::UnrevokeKey {
            issuer: issuer.to_string(),
            kid: kid.to_string(),
        },
        ["erase-local", id] => Operation::EraseLocal(carve_db::AccountId(id.parse()?)),
        ["review", id, state] => Operation::Review(
            RecordId(id.parse()?),
            match *state {
                "pending_review" => Eligibility::PendingReview,
                "active" => Eligibility::Active,
                "invalidated" => Eligibility::Invalidated,
                "restored" => Eligibility::Restored,
                _ => bail!("unknown review state"),
            },
        ),
        [action, iss, provider, subject, extra @ ..] => Operation::Account(
            Principal::new(iss, provider, subject)?,
            match (*action, extra) {
                ("reserve", []) => Provision::Reserve,
                ("ban", []) => Provision::Ban,
                ("unban", []) => Provision::Unban,
                ("mute", []) => Provision::Mute,
                ("role", [role]) => Provision::Role(role.parse()?),
                ("erase", []) => Provision::Erase,
                _ => bail!("invalid operator action or arguments"),
            },
        ),
        _ => bail!("see --help for --manage"),
    };
    let source = match &config.postgres_env {
        None => Source::Sqlite(config.database.clone()),
        #[cfg(feature = "postgres")]
        Some(k) => Source::Postgres(std::env::var(k)?),
        #[cfg(not(feature = "postgres"))]
        Some(_) => bail!("requires the postgres feature"),
    };
    if let Some(id) = carve_db::authority::manage_scoped(
        source,
        op,
        config.sanction_key()?.as_ref(),
        config.blob_dir.as_deref(),
        config.verifier.scope,
    )? {
        println!("Local account #{}", id.0);
    } else {
        println!("Operation committed");
    }
    Ok(())
}

fn main() -> Result<()> {
    carve_sim::check_environment()?;
    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return Ok(());
    }

    let default = Path::new("server.toml");
    let path = if let Some(i) = args
        .iter()
        .position(|a| a == "--config" || a == "--no-config")
    {
        if args.remove(i) == "--no-config" {
            None
        } else {
            ensure!(i < args.len(), "missing --config file");
            Some(PathBuf::from(args.remove(i)))
        }
    } else {
        default.try_exists()?.then(|| default.to_owned())
    };
    let mut config = match path {
        Some(file) => ServerConfig::read(&file).with_context(|| file.display().to_string())?,
        None => ServerConfig::default(),
    };

    let mut args = args.into_iter();
    let mut map = None;
    let mut props = None;
    let mut limit = None;
    let mut interactive = io::stdin().is_terminal();
    while let Some(flag) = args.next() {
        let flag = flag.to_str().context("invalid option")?;
        match flag {
            "--manage" => return manage(&config, args),
            "--hub" => {
                config.hub.enabled = true;
                continue;
            }
            "--console" => {
                interactive = true;
                continue;
            }
            "--no-console" => {
                interactive = false;
                continue;
            }
            "--no-cache" => {
                config.cache_enabled = false;
                continue;
            }
            arg if !arg.starts_with('-') => {
                ensure!(map.is_none(), "specify one starting map");
                let path = Path::new(arg);
                if path.extension().is_some_and(|s| {
                    s.eq_ignore_ascii_case("bsp") || s.eq_ignore_ascii_case("cvmap-sim")
                }) {
                    config.maps_dir = path
                        .parent()
                        .filter(|d| !d.as_os_str().is_empty())
                        .unwrap_or(Path::new("."))
                        .to_owned();
                    map = Some(map_name(path)?);
                } else {
                    map = Some(arg.to_owned());
                }
                continue;
            }
            _ => (),
        }
        let value = args
            .next()
            .with_context(|| format!("missing value for {flag}"))?;
        let text = || value.to_str().context("expected text");
        let list = || -> Result<Vec<String>> {
            Ok(text()?
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .collect())
        };
        match flag {
            "--name" => config.name = text()?.into(),
            "--db" => config.database = value.into(),
            "--cache" => {
                config.cache = value.into();
                config.cache_enabled = true;
            }
            "--props" => props = Some(value.into()),
            "--props-dir" => config.props_dir = Some(value.into()),
            "--bind" => config.bind = text()?.parse()?,
            "--max-players" => config.max_players = text()?.parse()?,
            "--maps" | "--maps-dir" => config.maps_dir = value.into(),
            "--map" => {
                ensure!(map.is_none(), "specify one starting map");
                map = Some(text()?.to_owned());
            }
            "--mapcycle" => config.mapcycle = list()?,
            "--mode" | "--preset" => config.mode = text()?.to_owned(),
            "--plugins" => config.plugins = list()?,
            "--seconds" => {
                let d = Duration::try_from_secs_f64(text()?.parse()?)?;
                ensure!(d <= Duration::from_secs(31_536_000), "invalid duration");
                limit = Some(d);
            }
            "--config" | "--no-config" => bail!("specify --config or --no-config once"),
            _ => config.physics.set(flag, text()?)?,
        }
    }
    let start = Instant::now();
    config.require_ranked_authority()?;
    let rotation = config
        .prepare(map.as_deref(), props)
        .context("preparing server, see --help")?;
    let mut service = ServerRuntime::bind(rotation)?;
    let shutdown = service.shutdown_flag();
    signal_hook::flag::register(signal_hook::consts::SIGINT, shutdown.clone())?;
    #[cfg(unix)]
    signal_hook::flag::register(signal_hook::consts::SIGTERM, shutdown.clone())?;
    // Last line of defense for a wedged OS or backend destructor. Normal
    // shutdown finishes the in-process drain and joins its workers first.
    let (done, wait) = std::sync::mpsc::channel::<()>();
    std::thread::Builder::new()
        .name("carve-stop".into())
        .spawn(move || {
            while !shutdown.load(std::sync::atomic::Ordering::Acquire) {
                if !matches!(
                    wait.recv_timeout(Duration::from_millis(100)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ) {
                    return;
                }
            }
            if matches!(
                wait.recv_timeout(Duration::from_secs(30)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                eprintln!("Hub shutdown timed out");
                std::process::exit(1);
            }
        })?;
    println!(
        "carve-hub UDP {} ready in {:.3} ms  {}",
        service.local_addr()?,
        start.elapsed().as_secs_f64() * 1000.,
        carve_db::blob::hex(service.public_key())
    );
    let rx = if interactive { Some(console()?) } else { None };
    let result = service.serve(limit, rx);
    service
        .shutdown_flag()
        .store(true, std::sync::atomic::Ordering::Release);
    println!("{:?}", service.traffic());
    drop(service);
    drop(done);
    result
}
