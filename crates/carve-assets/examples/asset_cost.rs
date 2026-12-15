//! Time the embedded archive separately from mesh assembly or GPU work.
use anyhow::{Context, Result};
use carve_assets::{Assets, import_props};
use carve_bsp::Bsp;
use std::{collections::BTreeMap, path::Path, time::Instant};
fn main() -> Result<()> {
    for map in std::env::args_os().skip(1) {
        let map = Path::new(&map);
        let mut a = Assets::default();
        let mut file = Bsp::open(map)?;
        let props = file.static_props()?;
        a.mount_bsp(map)?;
        let t = Instant::now();
        let (hulls, stats) = import_props(&mut a, &props)?;
        println!(
            "{}  {} hulls  {} missing  {:.2} ms",
            map.display(),
            hulls.len(),
            stats.missing,
            t.elapsed().as_secs_f64() * 1000.
        );
        let t = Instant::now();
        let initial = a.stats.decoded_bytes;
        for name in &props.names {
            a.studio(name)?;
        }
        println!(
            "{} models  {} B  {:.2} ms",
            props.names.len(),
            a.stats.decoded_bytes - initial,
            t.elapsed().as_secs_f64() * 1000.
        );
        let mut totals = BTreeMap::new();
        let mut keys: Vec<_> = a.paths().map(String::from).collect();
        keys.sort();
        for path in &keys {
            let ext = path.rsplit('.').next().unwrap_or_default();
            if path.ends_with(".sw.vtx")
                || path.ends_with(".dx80.vtx")
                || !matches!(ext, "vvd" | "vmt" | "vtx" | "mdl" | "phy" | "vtf")
            {
                continue;
            }
            let t = Instant::now();
            let len = a.get(path)?.context("missing indexed entry")?.len();
            let ms = t.elapsed().as_secs_f64() * 1000.;
            let entry = totals.entry(ext).or_insert((0usize, 0usize, 0f64, 0f64));
            entry.0 += 1;
            entry.1 += len;
            entry.2 += ms;
            entry.3 = entry.3.max(ms);
        }
        for (ext, (n, size, ms, max)) in totals {
            println!("{n:5} {ext}  {size:9} B  {ms:7.2} ms  max {max:6.2} ms");
        }
    }
    Ok(())
}
