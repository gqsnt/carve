use anyhow::{Context, Result};
use carve_assets::{Assets, vtf::Vtf};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let game = args.next().context("formats <install> [map.bsp ...]")?;
    let maps: Vec<_> = args.collect();
    let mut all = Assets::default();
    for path in &maps {
        all.mount_bsp(Path::new(path))?;
    }
    if maps.is_empty() {
        all.mount_game(Path::new(&game))?;
    }
    let names = all
        .paths()
        .filter(|n| n.ends_with(".vtf"))
        .map(String::from)
        .collect::<BTreeSet<_>>();
    let mut failed = 0;
    let mut formats = BTreeMap::new();
    for name in &names {
        let mut test = || -> Result<()> {
            let data = all.get(name)?.context("missing")?;
            let v = Vtf::parse(data)?;
            *formats.entry(v.format()).or_insert(0) += 1usize;
            let img = v.mip(v.at_most(64)).context("missing mip")?;
            let data = img.rgba8()?;
            anyhow::ensure!(data.len() == img.width() as usize * img.height() as usize * 4);
            Ok(())
        };
        if let Err(e) = test() {
            eprintln!("{name}  {e:#}");
            failed += 1;
        }
    }
    println!(
        "VTF {} / {} decoded {formats:?}  {failed} errors",
        names.len() - failed,
        names.len()
    );
    println!("{:?}", all.stats);
    anyhow::ensure!(failed == 0, "archive failures");
    Ok(())
}
