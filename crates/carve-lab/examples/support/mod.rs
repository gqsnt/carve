use anyhow::{Result, ensure};
use carve_bsp::Bsp;
use carve_sim::game::Map;

/// Load the observed collision world for the start and gate checks.
/// By default this deliberately uses only the BSP gameplay lumps.
pub fn level(path: &std::path::Path, name: &str) -> Result<(Map, u32)> {
    let game = std::env::var_os("CARVE_GAME").map(std::path::PathBuf::from);
    let cvps = std::env::var_os("CARVE_PROPS").map(std::path::PathBuf::from);
    ensure!(
        game.is_none() || cvps.is_none(),
        "choose either CARVE_GAME for import or CARVE_PROPS for saved hulls"
    );
    let mut file = Bsp::open(path)?;
    let hulls = if let Some(dir) = &cvps {
        let path = dir.join(format!("{name}.cvp"));
        if path.try_exists()? {
            carve_bsp::collision::read_hulls(file.header(), std::fs::File::open(path)?)?
        } else {
            vec![]
        }
    } else if let Some(dir) = &game {
        let props = file.static_props()?;
        if props.props.iter().any(|p| p.solid != 0) {
            let mut assets = carve_assets::Assets::default();
            if let Err(e) = assets.mount_bsp(path) {
                eprintln!("{name} pakfile unavailable: {e:#}");
            }
            assets.mount_game(dir)?;
            let (hulls, stats) = carve_assets::import_props(&mut assets, &props)?;
            eprintln!("{name} {stats:?}");
            hulls
        } else {
            vec![]
        }
    } else {
        vec![]
    };
    let map = Map::compile(file.level_with_props(hulls)?)?;
    Ok((map, file.header().directory_id()))
}
