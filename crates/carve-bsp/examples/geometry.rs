use anyhow::{Context, Result, ensure};
use carve_bsp::{Bounds, Bsp, Vec3, collision::PLAYER_SOLID};
use std::path::Path;

fn inspect(path: &Path) -> Result<()> {
    let mut bsp = Bsp::open(path)?;
    let level = bsp.level()?;
    let stats = level.collision.stats;
    let hull = Bounds::new(Vec3::new(-16., -16., 0.), Vec3::new(16., 16., 72.));
    let mut spawns = 0;
    let mut clear = 0;
    for spawn in level
        .entities
        .iter()
        .filter(|e| e.class().starts_with("info_player_"))
    {
        let p = spawn.origin();
        spawns += 1;
        let ground = level
            .collision
            .trace(p, p - Vec3::Z * 256.0, hull, PLAYER_SOLID);
        ensure!(ground.end.is_finite() && ground.normal.is_finite());
        clear += usize::from(!ground.start_solid);
    }
    ensure!(!bsp.stats().read_assets());
    println!(
        "{} v{} models={} brushes={} solid={} trigger={} disp={} tris={} excluded={} spawn={clear}/{spawns} bytes={}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        bsp.header().version,
        level.models.len(),
        stats.disk_brushes,
        stats.solid_brushes,
        stats.trigger_brushes,
        stats.grids,
        stats.hull_triangles,
        stats.excluded_triangles,
        bsp.stats().bytes
    );
    Ok(())
}

fn main() -> Result<()> {
    let dir = std::env::args_os().nth(1).context("geometry <maps>")?;
    if Path::new(&dir).is_file() {
        return inspect(Path::new(&dir));
    }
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
