use anyhow::{Context, Result};
use carve_assets::Assets;
use std::path::Path;
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut assets = Assets::default();
    assets.mount_bsp(Path::new(&args.next().context("<map> <CSS>")?))?;
    assets.mount_game(Path::new(&args.next().context("<CSS>")?))?;
    let paths = assets
        .paths()
        .filter(|s| s.ends_with(".phy") || s.ends_with(".vmt"))
        .map(String::from)
        .collect::<Vec<_>>();
    let mut failures = 0;
    for name in &paths {
        if let Err(e) = assets.get(name) {
            if failures < 5 {
                eprintln!("{e:#}");
            }
            failures += 1;
        }
    }
    println!("{:?} failures={failures}", assets.stats);
    anyhow::ensure!(failures == 0);
    Ok(())
}
