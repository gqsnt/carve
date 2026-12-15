use anyhow::{Context, Result};
use carve_assets::{Assets, import_props};
use carve_bsp::{Bsp, collision::Hull};
use std::{fs::File, path::Path};

pub fn read(bsp: &mut Bsp, path: &Path, game: Option<&Path>) -> Result<Vec<Hull>> {
    let props = bsp.static_props()?;
    if props.props.iter().all(|p| p.solid == 0) {
        return Ok(vec![]);
    }
    let mut assets = Assets::default();
    if let Err(e) = assets.mount_bsp(path) {
        eprintln!("pakfile unavailable {e:#}");
    }
    if let Some(game) = game {
        assets.mount_game(game)?;
    }
    let (hulls, stats) = import_props(&mut assets, &props)?;
    println!("prop import {stats:?}");
    Ok(hulls)
}

pub fn import(path: &Path, out: &Path, game: Option<&Path>) -> Result<()> {
    let mut bsp = Bsp::open(path)?;
    let hulls = read(&mut bsp, path, game)?;
    let mut data = Vec::new();
    carve_bsp::collision::write_hulls(bsp.header(), &hulls, &mut data)?;
    let check = carve_bsp::collision::read_hulls(bsp.header(), &data[..])?;
    anyhow::ensure!(check.len() == hulls.len());
    let mut f = File::create_new(out).with_context(|| out.display().to_string())?;
    std::io::Write::write_all(&mut f, &data)?;
    println!(
        "{} hulls {} bytes {}",
        hulls.len(),
        data.len(),
        out.display()
    );
    Ok(())
}
