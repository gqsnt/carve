use anyhow::{Context, Result, ensure};
use carve_bsp::Bsp;
use std::path::Path;

fn inspect(path: &Path) -> Result<()> {
    let mut bsp = Bsp::open(path)?;
    let entities = bsp.entities()?;
    let models = bsp.models(&entities)?;
    let geom = bsp.geometry(false)?;
    let count: usize = geom
        .displacements
        .iter()
        .map(|d| d.triangles().count())
        .sum();
    ensure!(!bsp.stats().read_assets());
    println!(
        "{} v{} models={} faces={} triangles={} entities={} bytes={}",
        path.display(),
        bsp.header().version,
        models.len(),
        geom.faces.len(),
        count,
        entities.len(),
        bsp.stats().bytes
    );
    Ok(())
}

fn main() -> Result<()> {
    let dir = std::env::args_os().nth(1).context("geometry <maps>")?;
    let mut failed = 0;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("bsp"))
            && let Err(e) = inspect(&path)
        {
            failed += 1;
            eprintln!("{}: {e:#}", path.display());
        }
    }
    ensure!(failed == 0, "{failed} maps failed");
    Ok(())
}
