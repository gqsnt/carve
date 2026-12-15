use anyhow::{Context, Result, ensure};
use carve_bsp::{Bsp, surface::*};
use std::path::Path;
fn inspect(path: &Path) -> Result<()> {
    let mut b = Bsp::open(path)?;
    let e = b.entities()?;
    let models = b.models(&e)?;
    let surfaces = b.surfaces()?;
    let lighting = b.lighting(false)?;
    let geometry = b.geometry(lighting.hdr)?;
    let visibility = b.visibility(models[0].head, geometry.faces.len())?;
    let mut row = vec![];
    let mut invalid = 0;
    for cluster in 0..visibility.clusters() {
        invalid += usize::from(!visibility.pvs(cluster as i16, &mut row));
    }
    let mut skipped = 0;
    let mut missing = 0;
    let mut bad_lm = 0;
    let mut unlit = 0;
    let mut lit = 0;
    let mut unknown = 0;
    for (i, f) in geometry.faces.iter().enumerate() {
        let Some((axes, mat)) = surfaces.get(f) else {
            missing += 1;
            continue;
        };
        if axes.flags & (HIDDEN | SKY | SKY_2D) != 0 {
            skipped += 1;
            continue;
        }
        if f.light_offset < 0 || axes.flags & NO_LIGHT != 0 {
            unlit += 1;
        } else if lighting.samples(f).is_none() {
            bad_lm += 1;
        } else {
            lit += 1;
        }
        let n = surfaces.normal(f).context("bad face plane")?;
        ensure!(n.is_finite());
        for p in geometry.polygon(f) {
            ensure!(
                axes.uv(p, mat)
                    .iter()
                    .chain(axes.luxel(p, f).iter())
                    .all(|v| v.is_finite())
            );
        }
        if i < models[0].faces.end && visibility.face(i).is_empty() {
            unknown += 1;
        }
    }
    let props = b.static_props()?;
    let mark = e
        .iter()
        .find(|e| e.class() == "sky_camera")
        .and_then(|e| visibility.locate(e.origin()));
    println!(
        "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
        path.file_stem().unwrap_or_default().to_string_lossy(),
        geometry.faces.len(),
        surfaces.textures.len(),
        lighting.bytes(),
        lighting.hdr,
        skipped,
        missing,
        lit,
        unlit,
        bad_lm,
        unknown,
        visibility.clusters(),
        invalid,
        props.props.len(),
        mark.map_or(-1, |l| l.area as i32)
    );
    Ok(())
}
fn main() -> Result<()> {
    let path = std::env::args_os().nth(1).context("visual_data <maps>")?;
    let path = Path::new(&path);
    println!(
        "map,faces,materials,light_bytes,hdr,hidden,missing,lit,unlit,no_samples,no_leaf,clusters,bad_pvs,props,sky_area"
    );
    if path.is_file() {
        return inspect(path);
    }
    let mut failed = 0;
    let mut count = 0;
    for entry in path.read_dir()? {
        let p = entry?.path();
        if p.extension().is_none_or(|s| !s.eq_ignore_ascii_case("bsp")) {
            continue;
        }
        count += 1;
        if let Err(e) = inspect(&p) {
            failed += 1;
            eprintln!("{}  {e:#}", p.display());
        }
    }
    eprintln!("{} / {count} visual data loads", count - failed);
    ensure!(failed == 0);
    Ok(())
}
