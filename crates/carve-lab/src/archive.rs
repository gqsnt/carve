//! Offline operator actions. Verification takes no database handle.
use anyhow::{Context, Result, bail, ensure};
use carve_db::{
    RecordId,
    archive::{Archive, IncidentId},
    blob::{hex, parse_hash},
};
use carve_net::auth::ServerKey;
use carve_plugins::cin;
use carve_sim::game::Map;
use std::{
    ffi::OsString,
    fs::File,
    io::{Read, Write},
    path::Path,
};

fn text(arg: Option<OsString>) -> Result<String> {
    arg.and_then(|s| s.into_string().ok())
        .context("missing or non-UTF8 argument")
}
fn store(args: &mut impl Iterator<Item = OsString>) -> Result<Archive> {
    let source = args
        .next()
        .context("expected DATABASE.sqlite or --postgres-env VAR BLOBS")?;
    if source == "--postgres-env" {
        #[cfg(not(feature = "postgres"))]
        bail!("requires the postgres feature");
        #[cfg(feature = "postgres")]
        {
            let dsn = std::env::var(text(args.next())?)?;
            let blobs = args.next().context("missing blob directory")?;
            return Archive::postgres(&dsn, Path::new(&blobs));
        }
    }
    Archive::sqlite(Path::new(&source))
}
pub fn run(action: &str, mut args: impl Iterator<Item = OsString>) -> Result<()> {
    match action {
        "inspect-incident" => {
            let mut store = store(&mut args)?;
            let kind = text(args.next())?;
            let n = text(args.next())?.parse()?;
            ensure!(args.next().is_none(), "unexpected incident argument");
            let incident = store.incident(match kind.as_str() {
                "report" => IncidentId::Report(n),
                "flag" => IncidentId::Flag(n),
                _ => bail!("expected report|flag ID"),
            })?;
            let map = Map::compile(carve_bsp::collision::cooked::decode(&incident.revision)?.0)?;
            let clip = cin::inspect_incident(&map, &incident.data, incident.pin)?;
            println!(
                "EVD1 incident (unranked) profile={} prefix={} visible={} checkpoints={} resets={} state={}",
                clip.pin.version.name(),
                clip.prefix,
                clip.visible,
                clip.checkpoints,
                clip.resets,
                hex(clip.last_state)
            );
        }
        "export-proof" => {
            let mut store = store(&mut args)?;
            let id = RecordId(text(args.next())?.parse()?);
            let seed = args.next().context("expected existing Hub key path")?;
            let path = args.next().context("expected output.cin")?;
            ensure!(args.next().is_none(), "unexpected export argument");
            let key = ServerKey::load(Path::new(&seed))?;
            let record = store.ranked(id)?;
            let bytes = cin::export_proof(&record, &key)?;
            let mut out = File::create_new(path)?;
            out.write_all(&bytes)?;
            out.sync_all()?;
            println!(
                "VFY3 public_key={} bytes={} ns={}",
                hex(key.public()),
                bytes.len(),
                record.run.elapsed_ns
            );
        }
        "verify-proof" => {
            let path = args.next().context("expected MAP.cvmap-sim")?;
            let file = args.next().context("expected PROOF.cin")?;
            let trusted = parse_hash(&text(args.next())?)?;
            ensure!(args.next().is_none(), "unexpected proof argument");
            let mut bytes = Vec::new();
            File::open(file)?
                .take(carve_db::MAX_REPLAY as u64 + 1)
                .read_to_end(&mut bytes)?;
            let map = Map::compile(carve_bsp::collision::cooked::open(Path::new(&path))?.0)?;
            let proof = cin::verify_proof(&map, &bytes, trusted)?;
            let v = proof.verification;
            println!(
                "VFY3 verified profile={} signer={} course={} rules={} commands={} checkpoints={} ns={}",
                v.manifest.sim_version.name(),
                hex(proof.signer),
                hex(v.manifest.course_sha256),
                hex(v.run.board.rules),
                v.applied,
                v.checkpoints,
                v.run.elapsed_ns
            );
        }
        "gc-blobs" => {
            let mut store = store(&mut args)?;
            let flag = args.next();
            ensure!(
                flag.as_ref().is_none_or(|v| v == "--delete") && args.next().is_none(),
                "unexpected option"
            );
            let delete = flag.is_some();
            let (count, bytes) = store.gc(delete)?;
            println!("orphans={count} bytes={bytes} deleted={delete}");
        }
        _ => bail!("unknown archive action"),
    }
    Ok(())
}
