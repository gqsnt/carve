//! Offline operator actions. Verification takes no database handle.
use anyhow::{Context, Result, bail, ensure};
use carve_db::{
    archive::{Archive, IncidentId},
    blob::hex,
};
use carve_plugins::cin;
use carve_sim::game::Map;
use std::{ffi::OsString, path::Path};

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
