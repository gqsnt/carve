use anyhow::{Context, Result};
use carve_assets::Assets;
use std::{collections::BTreeSet, path::Path};
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let game = args.next().context("materials <install> [map.bsp ...]")?;
    let mut all = Assets::default();
    for path in args {
        all.mount_bsp(Path::new(&path))?;
    }
    all.mount_game(Path::new(&game))?;
    let names = all
        .paths()
        .filter(|n| n.ends_with(".vmt"))
        .map(String::from)
        .collect::<BTreeSet<_>>();
    let (mut failed, mut resolved, mut missing, mut no_base) = (0, 0, 0, 0);
    let mut implicit = 0;
    let mut repaired = 0;
    for name in &names {
        match all.material(name) {
            Ok(Some(m)) => {
                implicit += usize::from(m.implicit_close);
                repaired += usize::from(m.repaired);
                if let Some(texture) = m.base {
                    if all.contains(&texture) {
                        resolved += 1;
                    } else {
                        missing += 1;
                    }
                } else {
                    no_base += 1;
                }
            }
            Ok(None) => {
                eprintln!("{name}  not found");
                failed += 1;
            }
            Err(e) => {
                eprintln!("{name}  {e:#}");
                failed += 1;
            }
        }
    }
    println!(
        "VMT {} / {} parsed  {resolved} base textures  {missing} missing  {no_base} without base  {implicit} implicit close  {repaired} repaired  {failed} errors",
        names.len() - failed,
        names.len()
    );
    println!("{:?}", all.stats);
    anyhow::ensure!(failed == 0, "material failures");
    Ok(())
}
