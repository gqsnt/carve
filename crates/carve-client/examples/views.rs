//! Render a list of world-only cameras on the same GPU device.
use anyhow::{Context, Result, ensure};
use carve_assets::Assets;
use carve_bsp::{Bsp, Vec3};
use carve_client::{
    render::{Gpu, Target, World, begin},
    scene::{Camera, Scene},
};
use std::{env, path::Path, time::Instant};

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let path = args.next().context(
        "views <map.bsp> <install|-> <output-dir> <width> <x y z pitch yaw [exposure [fov]]> ...",
    )?;
    let path = Path::new(&path);
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let game = args.next().context("game")?;
    let output = args.next().context("output")?;
    let width = args
        .next()
        .context("width")?
        .to_string_lossy()
        .parse::<u32>()?;
    ensure!((32..=8192).contains(&width));
    let height = (width * 9) / 16;
    std::fs::create_dir_all(&output)?;
    let gpu = Gpu::new(
        &wgpu::Instance::default(),
        None,
        env::var_os("CARVE_RGBA").is_none(),
    )?;
    let target = Target::new(&gpu, width, height)?;
    eprintln!("{}  BC {}", gpu.adapter.get_info().name, gpu.bc());
    let start = Instant::now();
    let mut a = Assets::default();
    let (assets, mode) = if game == "-" {
        (None, "shaded")
    } else {
        a.mount_bsp(path)?;
        a.mount_game(Path::new(&game))?;
        (Some(&mut a), "textured")
    };
    let mut bsp = Bsp::open(path)?;
    let scene = Scene::load(&mut bsp, assets, 1024)?;
    eprintln!(
        "{name}  {mode}  {} faces  {} sky  {} vertices  {} tris  {} groups  {}x{} atlas  {:.2?}",
        scene.counts.faces,
        scene.counts.sky_faces,
        scene.vertices.len(),
        scene.plan.capacity() / 3,
        scene.library.groups.len(),
        scene.atlas.width,
        scene.atlas.height,
        start.elapsed()
    );
    eprintln!(
        "{} prop instances {} missing {} invalid, {} unique / {} expanded vertices",
        scene.counts.props,
        scene.counts.missing_props,
        scene.counts.invalid_props,
        scene.counts.model_vertices,
        scene.counts.expanded_vertices
    );
    let mut world = World::new(&gpu, scene, Target::FORMAT)?;
    world.plan.cull = env::var_os("CARVE_NO_PVS").is_none();
    world.plan.full = env::var_os("CARVE_FULL").is_some();
    gpu.drain()?;
    eprintln!(
        "{} bytes images {} geometry  {:?}  {:.2?}",
        world.image_bytes,
        world.geometry_bytes,
        world.assets,
        start.elapsed()
    );
    let exposure = world.exposure;
    for (index, arg) in args.enumerate() {
        let s = arg.to_string_lossy();
        let data = s
            .split_ascii_whitespace()
            .map(str::parse::<f32>)
            .collect::<Result<Vec<_>, _>>()?;
        ensure!((5..=7).contains(&data.len()) && data.iter().all(|v| v.is_finite()));
        world.exposure = data.get(5).copied().unwrap_or(exposure);
        let camera = Camera {
            eye: Vec3::from_slice(&data),
            pitch: data[3],
            yaw: data[4],
            fov: data.get(6).copied().unwrap_or(90.),
            aspect: width as f32 / height as f32,
        };
        world.prepare(&gpu, camera);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = begin(&mut encoder, &target.color, &target.depth);
            world.draw(&mut pass);
        }
        gpu.submit(encoder)?;
        let file = Path::new(&output).join(format!("{name}-{mode}-{index}.png"));
        target.save(&gpu, &file)?;
        println!(
            "{}  view {s}  cluster {}  draws {}  tris {}  errors {}",
            file.display(),
            world.plan.cluster(),
            world.plan.draws.len(),
            world.plan.indices.len() / 3,
            gpu.errors()
        );
    }
    Ok(())
}
