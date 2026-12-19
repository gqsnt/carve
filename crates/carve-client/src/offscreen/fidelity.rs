//! The same one-cluster test map drives CPU-only CI and GPU captures.
mod room;
use super::*;
use anyhow::Context;
use carve_sim::Vec3;
use std::{
    fs,
    path::{Path, PathBuf},
};

struct Level {
    root: PathBuf,
    options: Options,
}
impl Drop for Level {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl Level {
    fn new() -> Result<Self> {
        let root = crate::test_level::directory()?;
        let path = root.join("bhop_fidelity.bsp");
        fs::write(&path, room::level())?;
        let options = Options::parse(vec![
            "--no-config".into(),
            "--no-cfg".into(),
            "--no-props".into(),
            "--game".into(),
            root.join("empty").into(),
            "--cache".into(),
            root.join("cache").into(),
            "--size".into(),
            "1280x720".into(),
            "--no-hud".into(),
            "--render".into(),
            root.join("unused.png").into(),
            path.into(),
        ])?
        .context("test options")?;
        Ok(Self { root, options })
    }
}

#[test]
fn raw_and_cached_fidelity_room() -> Result<()> {
    let level = Level::new()?;
    let o = &level.options;
    for cached in [false, true] {
        let mut selection = o.resolve_level(|| true)?;
        let (s, _, mut assets) = crate::play::load(o, &mut selection)?;
        assert_eq!(selection.decoded.reads.vis, u32::from(cached));
        assert_eq!(s.counts.displacements, 1);
        assert_eq!(s.counts.props, 2);
        assert_eq!(s.placements.len(), 2);
        assert!(s.counts.hdr);
        assert_eq!(s.atmosphere.exposure, 1.2);
        assert_eq!(s.atmosphere.beams.len(), 1);
        assert_eq!(
            s.atmosphere
                .correction
                .as_ref()
                .and_then(|c| c.load(&mut assets))
                .context("LUT")?
                .len(),
            131072
        );
        let id = |path| {
            s.library
                .references
                .iter()
                .position(|m| m.path == path)
                .context("material")
        };
        let glass = s.library.entries[id("window")?];
        assert_eq!(glass.batch.pass, crate::scene::Pass::Blend);
        assert_eq!(glass.batch.primary, 0);
        let terrain = id("gravel")?;
        assert_eq!(s.library.entries[terrain].paint.params[2] & 3, 3);
        let alphas: Vec<_> = s
            .vertices
            .iter()
            .filter(|v| v.id as u16 as usize == terrain)
            .map(|v| v.normal[3])
            .collect();
        assert_eq!(alphas.len(), 81);
        assert_eq!((alphas[0], alphas[4], alphas[8]), (0, 64, 127));
    }
    Ok(())
}

fn capture(
    play: &mut Play,
    gpu: &Gpu,
    target: &Target,
    output: &Path,
    name: &str,
    eye: [f32; 5],
) -> Result<Vec<u8>> {
    play.eye = Some(eye);
    gpu.wait(play.frame(gpu, &target.color, &target.depth)?)?;
    let pixels = target.pixels(gpu)?;
    target.save(gpu, &output.join(format!("{name}.png")))?;
    println!(
        "{name} eye={eye:?} cluster={} indices={} center={:?}",
        play.world.plan.cluster(),
        play.world.plan.indices.len(),
        pixel(&pixels, 640, 360)
    );
    Ok(pixels)
}
fn pixel(image: &[u8], x: usize, y: usize) -> [u8; 3] {
    let p = (1280 * y + x) * 4;
    [image[p], image[p + 1], image[p + 2]]
}
fn count(image: &[u8], f: impl Fn(u8, u8, u8) -> bool) -> usize {
    image
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|&&[r, g, b, _]| f(r, g, b))
        .count()
}

#[test]
#[ignore = "headless adapter, original embedded fixture"]
fn synthetic_visual_and_editor_views() -> Result<()> {
    let level = Level::new()?;
    let gpu = Gpu::new(&Instance::default(), None, true)?;
    let target = Target::new(&gpu, 1280, 720)?;
    let adapter = gpu.adapter.get_info();
    let out = capture_dir("wave2_5/local_fidelity");
    fs::create_dir_all(&out)?;
    let mut play = Play::new(&level.options, &gpu, Target::FORMAT, [1280, 720])?;
    println!(
        "original bhop_fidelity, {} Hz, 1280x720, {} {:?}",
        play.game.physics.rate.label(),
        adapter.name,
        adapter.backend
    );
    let start = Instant::now();
    while play.world.pending() {
        gpu.wait(play.frame(&gpu, &target.color, &target.depth)?)?;
        ensure!(
            start.elapsed() < Duration::from_secs(30),
            "stream took too long"
        );
    }
    assert_eq!(play.world.exposure, 1.2);
    play.world.set_exposure(1.35);
    assert_eq!(play.world.exposure, 1.35);
    play.world.set_exposure(2.);
    assert_eq!(play.world.exposure, 1.2);
    let view = |play: &mut Play, name, x, y| {
        capture(
            play,
            &gpu,
            &target,
            &out,
            name,
            [x, y, 80., 0., if x > 0. { 180. } else { 0. }],
        )
    };
    let glass = view(&mut play, "glass", -180., -2048.)?;
    let clear = view(&mut play, "portal-open", -164., -4096.)?;
    let closed = view(&mut play, "portal-closed", -192., -4096.)?;
    let front = view(&mut play, "studio-front", -195., 2048.)?;
    let half = view(&mut play, "studio-midpoint", -225., 2048.)?;
    let far = view(&mut play, "studio-faded", -250., 2048.)?;
    let back = view(&mut play, "studio-back", 195., 2048.)?;
    let beam = view(&mut play, "dynamic-laser", -180., 4096.)?;
    let normal = view(&mut play, "lut-neutral", -180., 8192.)?;
    let point = Vec3::new(-180., 6144., 80.);
    play.advance(Duration::from_secs(1), true)?;
    assert_eq!(play.world.correction_weight(point), 0.);
    let start = view(&mut play, "lut-start", -180., 6144.)?;
    play.advance(Duration::from_millis(250), false)?;
    assert_eq!(play.world.correction_weight(point), 0.5);
    let mid_grade = view(&mut play, "lut-midpoint", -180., 6144.)?;
    play.advance(Duration::from_millis(250), false)?;
    assert_eq!(play.world.correction_weight(point), 1.);
    let grade = view(&mut play, "lut-graded", -180., 6144.)?;
    let terrain = view(&mut play, "terrain", -180., -6144.)?;
    let eye = [-245., 155., 193., 22., -32.];
    let empty = capture(&mut play, &gpu, &target, &out, "editor-before", eye)?;
    let edit = |p: &mut Play, line| assert!(p.ui.edit_zone(&mut p.game, line));
    edit(&mut play, "!zone new start");
    play.game.view.player.position = Vec3::new(-88., -72., 1.);
    edit(&mut play, "!zone p1 feet");
    play.game.view.player.position = Vec3::Z;
    play.game.controls.aim(30., 40.);
    play.ui.update(&play.game, Duration::ZERO);
    let stretched = play.ui.zone.preview().context("live corner")?.0.zone.bounds;
    ensure!(
        stretched.max.x > 40. && stretched.max.y > 40.,
        "no live preview"
    );
    capture(&mut play, &gpu, &target, &out, "editor-stretch", eye)?;
    play.game.view.player.position = Vec3::new(88., 72., 1.);
    edit(&mut play, "!zone p2 feet");
    play.game.view.player.position = Vec3::Z;
    play.game.controls.aim(0., -90.);
    edit(&mut play, "!zone face +z");
    let wire = capture(&mut play, &gpu, &target, &out, "editor-box", eye)?;
    edit(&mut play, "!zone spawn");
    assert!(
        play.ui
            .zone
            .preview()
            .context("preview")?
            .0
            .zone
            .spawn
            .is_some()
    );
    let editor = capture(&mut play, &gpu, &target, &out, "editor", eye)?;
    let orange = |p: &[u8]| count(p, |r, g, b| r > 210 && g < 170 && b < 80);
    let mid = count(&half, |r, g, b| r > 140 && r < 200 && g < 140 && b < 110);
    println!("mid-fade orange pixels={mid}");
    ensure!(mid > 10000 && orange(&half) == 0, "prop fade interpolation");
    let bright = |p: &[u8]| count(p, |r, g, b| r > 220 && g > 140 && b < 120);
    let green = count(&beam, |r, g, b| r < 110 && g > 220 && b < 165);
    println!(
        "portal orange={}/{} studio orange={}/{}/{} dynamic={} laser green={green} editor gold={}/{}",
        orange(&clear),
        orange(&closed),
        orange(&front),
        orange(&back),
        orange(&far),
        orange(&beam),
        bright(&empty),
        bright(&editor)
    );
    ensure!(
        orange(&clear) == 0 && orange(&closed) > 10000,
        "portal crossing"
    );
    ensure!(
        orange(&front) > 10000 && orange(&far) == 0 && orange(&back) == 0,
        "prop coverage"
    );
    ensure!(
        orange(&beam) > orange(&front) && green > 1000,
        "dynamic prop and beam"
    );
    ensure!(
        bright(&editor) > bright(&empty) + 1000,
        "wireframe and facing arrow"
    );
    let arrow = |p: &[u8]| {
        count(&p[1280 * 4 * 320..1280 * 4 * 540], |r, g, b| {
            r > 210 && g < 160 && b < 145
        })
    };
    println!(
        "spawn marker pixels before={} after={}",
        arrow(&wire),
        arrow(&editor)
    );
    ensure!(arrow(&editor) > arrow(&wire) + 80, "authored spawn arrow");
    let mids = [380, 640, 900].map(|x| pixel(&terrain, x, 360));
    println!("terrain samples={mids:?}");
    ensure!(
        mids[0][0] > mids[0][1] && mids[2][1] > mids[2][0],
        "displacement blend"
    );
    let [r, g, b] = pixel(&normal, 710, 345);
    let swapped = pixel(&grade, 710, 345);
    let mid_grade = pixel(&mid_grade, 710, 345);
    ensure!(
        pixel(&start, 710, 345) == [r, g, b]
            && mid_grade[0] > r
            && mid_grade[0] < b
            && mid_grade[0].abs_diff(mid_grade[2]) <= 3,
        "LUT fade"
    );
    ensure!(
        r.abs_diff(b) > 30
            && [b, g, r]
                .into_iter()
                .zip(swapped)
                .all(|(a, b)| a.abs_diff(b) <= 3),
        "RGB cube"
    );
    let tint = pixel(&glass, 710, 345);
    ensure!(
        tint[0] > r && tint[1] > g && tint[2] >= b && tint[0] < 180,
        "translucent neutral glass {tint:?}"
    );
    #[cfg(feature = "audio")]
    {
        let mut owned = 0;
        for i in 0..48 {
            let (x, y) = [
                (-164., -4096.),
                (-192., -4096.),
                (-195., 2048.),
                (-225., 2048.),
                (-250., 2048.),
                (-225., 2048.),
            ][i % 6];
            play.eye = Some([x, y, 80., 0., 0.]);
            gpu.upload_counts();
            let counts = allocation_counter::measure(|| {
                play.ui.update(&play.game, Duration::from_millis(5));
                play.prepare_frame(&gpu, None).unwrap();
            });
            let (_, _, staging) = gpu.upload_counts();
            owned += counts.count_total - staging;
            gpu.wait(play.submit_prepared(&gpu, &target.color, &target.depth, None)?)?;
        }
        println!("editor+gate crossings frames=48 owned allocations={owned}");
        assert_eq!(owned, 0);
    }
    println!("validation errors {}", gpu.errors());
    gpu.check()
}
