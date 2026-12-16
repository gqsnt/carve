//! Offline cook only. The output path is always supplied by the operator.
use anyhow::{Context, Result, bail, ensure};
use carve_bsp::{
    Bsp,
    collision::{
        Level,
        cooked::{self, Provenance, Source},
        read_hulls,
    },
};
use carve_sim::game::Map;
use std::{
    ffi::OsString,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

fn prepare(path: &Path, props: Option<&Path>) -> Result<(Level, Source)> {
    let mut file = Bsp::open(path)?;
    let hulls = if let Some(source) = props {
        let hull_file = if source.is_dir() {
            source
                .join(path.file_stem().context("missing map name")?)
                .with_extension("cvp")
        } else {
            source.to_path_buf()
        };
        if source.is_dir() && !hull_file.try_exists()? {
            vec![]
        } else {
            read_hulls(file.header(), File::open(hull_file)?)?
        }
    } else {
        vec![]
    };
    let supplement = cooked::fingerprint(&hulls);
    let level = file.level_with_props(hulls)?;
    ensure!(
        !file.stats().read_assets(),
        "visual data requested while cooking"
    );
    let source = Source {
        directory: file.header().directory_id(),
        gameplay: file.stats().gameplay_crc,
        supplement,
    };
    Ok((level, source))
}

fn one(
    path: &Path,
    out: &Path,
    props: Option<&Path>,
    scope: &Provenance,
    repeat: bool,
) -> Result<()> {
    ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("bsp"))
            && out.extension().is_some_and(|s| s == "cvmap-sim"),
        "expected .bsp input and .cvmap-sim output"
    );
    let (level, source) = prepare(path, props)?;
    let bytes = cooked::cook(&level, source, scope.clone())?;
    if repeat {
        let (second, id) = prepare(path, props)?;
        ensure!(
            bytes == cooked::cook(&second, id, scope.clone())?,
            "non-reproducible cook"
        );
    }
    let (decoded, meta) = cooked::decode(&bytes)?;
    let raw = Map::compile(level)?;
    let compiled = Map::compile(decoded)?;
    ensure!(
        raw.collision.content == compiled.collision.content
            && raw.stats == compiled.stats
            && raw.spawns == compiled.spawns,
        "compiled content differs"
    );
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = File::create_new(out).with_context(|| format!("create new {}", out.display()))?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    println!(
        "{} {:?} packed={} decoded={} sha256={} repeated={repeat} props={}",
        out.display(),
        scope,
        meta.stored,
        meta.decoded,
        carve_db::blob::hex(meta.sha256),
        raw.collision.stats.prop_hulls
    );
    Ok(())
}

pub fn cook(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let path=PathBuf::from(args.next().context("cook-sim <map.bsp|dir> <new.cvmap-sim|outdir> [--props file.cvp|dir] [--check-repeat] [--distributable RIGHTS]")?);
    let out = PathBuf::from(args.next().context("supply output path")?);
    let mut props = None;
    let mut scope = Provenance::LocalCache;
    let mut repeat = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--props") => {
                props = Some(PathBuf::from(args.next().context("expected prop source")?))
            }
            Some("--check-repeat") => repeat = true,
            Some("--distributable") => {
                scope = Provenance::Distributable(
                    args.next()
                        .and_then(|v| v.into_string().ok())
                        .context("missing rights statement")?,
                )
            }
            _ => bail!("unknown cook option"),
        }
    }
    if path.is_file() {
        return one(&path, &out, props.as_deref(), &scope, repeat);
    }
    let mut files = Vec::new();
    for e in fs::read_dir(&path)? {
        let e = e?;
        if e.file_type()?.is_file()
            && e.path()
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("bsp"))
        {
            files.push(e.path());
        }
    }
    files.sort();
    ensure!(!files.is_empty(), "no BSP maps found");
    for path in files {
        let dest = out
            .join(path.file_name().context("map name")?)
            .with_extension("cvmap-sim");
        one(&path, &dest, props.as_deref(), &scope, repeat)
            .with_context(|| path.display().to_string())?;
    }
    Ok(())
}
