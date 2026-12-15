use anyhow::{Context, Result, ensure};
use carve_assets::Assets;
use carve_bsp::{Bsp, Vec3};
use carve_client::scene::{Camera, Scene};
use std::path::Path;

fn inspect(path: &Path, game: Option<&Path>) -> Result<()> {
    let start = std::time::Instant::now();
    let mut b = Bsp::open(path)?;
    let mut owner = Assets::default();
    let assets = if let Some(game) = game {
        if let Err(e) = owner.mount_bsp(path) {
            eprintln!("pak {}  {e:#}", path.display());
        }
        owner.mount_game(game)?;
        Some(&mut owner)
    } else {
        None
    };
    let mut s = Scene::load(&mut b, assets, 1024)?;
    let duration = start.elapsed();
    let c = &s.counts;
    let a = &s.library.stats;
    ensure!(s.vertices.iter().all(|v| {
        v.position
            .into_iter()
            .chain(v.uv)
            .chain(v.light)
            .all(f32::is_finite)
    }));
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    for note in &a.notes {
        eprintln!("{name}  {note}");
    }
    let pos = b
        .entities()?
        .iter()
        .find(|e| e.class().starts_with("info_player_"))
        .map_or(Vec3::ZERO, |e| e.origin() + 64. * Vec3::Z);
    let mut draws = 0;
    for yaw in [0., 90., 180., 270.] {
        let cam = Camera {
            eye: pos,
            pitch: 10.,
            yaw,
            fov: 90.,
            aspect: 16. / 9.,
        };
        ensure!(s.plan.update(cam));
        ensure!(!s.plan.update(cam));
        draws = draws.max(s.plan.draws.len());
        ensure!(
            s.plan
                .indices
                .iter()
                .all(|&i| (i as usize) < s.vertices.len())
        );
    }
    println!(
        "{name},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{draws},{:.2}",
        c.faces,
        c.displacements,
        c.sky_faces,
        c.hidden,
        s.vertices.len(),
        s.plan.capacity() / 3,
        s.atlas.charts,
        s.atlas.width,
        s.atlas.height,
        a.materials,
        a.vmt,
        a.textures,
        a.bytes,
        a.missing,
        a.errors,
        a.fallbacks,
        s.library.groups.len(),
        duration.as_secs_f64() * 1000.
    );
    Ok(())
}
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let dir = args
        .next()
        .context("scenes <maps|file.bsp> [install] [map ...]")?;
    let dir = Path::new(&dir);
    let game = args.next();
    let game = game.as_deref().map(Path::new);
    let names = args.collect::<Vec<_>>();
    println!(
        "map,faces,disp,sky,hidden,vertices,triangles,charts,width,height,materials,vmt,textures,bytes,missing,errors,fallbacks,groups,spawn_draws,ms"
    );
    if dir.is_file() {
        return inspect(dir, game);
    }
    let mut list = dir
        .read_dir()?
        .map(|d| d.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    list.sort();
    let (mut failed, mut count) = (0, 0);
    for p in list {
        if p.extension().is_none_or(|s| !s.eq_ignore_ascii_case("bsp"))
            || !names.is_empty() && !names.iter().any(|n| Some(n.as_os_str()) == p.file_stem())
        {
            continue;
        }
        count += 1;
        if let Err(e) = inspect(&p, game) {
            failed += 1;
            eprintln!("{}  {e:#}", p.display());
        }
    }
    eprintln!("{} / {count} scenes", count - failed);
    ensure!(count > 0 && failed == 0);
    Ok(())
}
