use anyhow::{Context, Result, ensure};
use carve_assets::{Assets, vmt::material_path};
use carve_bsp::Bsp;
use std::{collections::BTreeSet, path::Path};

fn inspect(game: &Path, map: Option<&Path>) -> Result<usize> {
    let mut assets = Assets::default();
    let mut paths = BTreeSet::new();
    if let Some(map) = map {
        if let Err(e) = assets.mount_bsp(map) {
            eprintln!("{}  pak unavailable  {e:#}", map.display());
        }
        let props = Bsp::open(map)?.static_props()?;
        for p in &props.props {
            paths.insert(props.names[usize::from(p.model)].to_string());
        }
    }
    assets.mount_game(game)?;
    if map.is_none() {
        paths.extend(
            assets
                .paths()
                .filter(|n| n.ends_with(".mdl"))
                .map(str::to_string),
        );
    }
    let (mut found, mut missing, mut errors, mut meshes, mut vertices, mut faces, mut unresolved) =
        (0, 0, 0, 0, 0, 0, 0);
    for name in &paths {
        match assets.studio(name) {
            Ok(None) => {
                missing += 1;
                if map.is_some() {
                    eprintln!("missing {name}");
                }
            }
            Err(e) => {
                eprintln!("{name}  {e:#}");
                errors += 1;
            }
            Ok(Some(m)) => {
                if m.adjusted_uv != 0 {
                    eprintln!("{name}  adjusted {} extreme UVs", m.adjusted_uv);
                }
                found += 1;
                vertices += m.vertices.len();
                meshes += m.meshes.len();
                for mesh in &m.meshes {
                    faces += mesh.indices.len() / 3;
                    let key = m
                        .material(mesh, 0)
                        .and_then(material_path)
                        .context("invalid material")?;
                    if !assets.contains(&key) {
                        unresolved += 1;
                        if map.is_some() {
                            eprintln!("unresolved {name}  {key}");
                        }
                    }
                }
            }
        }
    }
    println!(
        "{}  {found}/{}  {missing} missing  {errors} errors  {meshes} meshes  {vertices} unique vertices  {faces} tris  {unresolved} unresolved",
        map.and_then(Path::file_stem)
            .unwrap_or_default()
            .to_string_lossy(),
        paths.len()
    );
    Ok(errors)
}
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let game = args.next().context("models <install> [map ...]")?;
    let mut total = 0;
    let mut maps = 0;
    for arg in args {
        maps += 1;
        match inspect(Path::new(&game), Some(Path::new(&arg))) {
            Ok(n) => total += n,
            Err(e) => {
                eprintln!("{}  {e:#}", arg.to_string_lossy());
                total += 1;
            }
        }
    }
    if maps == 0 {
        total += inspect(Path::new(&game), None)?;
    }
    ensure!(total == 0, "{total} load errors");
    Ok(())
}
