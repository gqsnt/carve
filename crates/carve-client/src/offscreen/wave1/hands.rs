//! Exercise the window's prepare / submit path. The GPU driver allocates staging
//! space inside Queue::write_buffer. Count only those nested scopes separately.
use super::*;
use crate::{lobby::Section, options::Page};

struct Frame<'a> {
    gpu: &'a Gpu,
    target: Target,
    out: PathBuf,
    size: [u32; 2],
}

impl Frame<'_> {
    fn check(&self, play: &mut Play, tag: &str, mut menu: Option<&mut Lobby>) -> Result<()> {
        let gpu = self.gpu;
        let t = &self.target;
        let [w, h] = self.size;
        gpu.wait(play.draw(gpu, &t.color, &t.depth, menu.as_deref_mut())?)?;
        let calls = play.hud.calls.get();
        gpu.upload_counts();
        let mut prepared = Ok(());
        let alloc =
            allocation_counter::measure(|| prepared = play.prepare_frame(gpu, menu.as_deref_mut()));
        prepared?;
        let (writes, bytes, driver) = gpu.upload_counts();
        let owned = alloc.count_total - driver;
        gpu.wait(play.submit_prepared(gpu, &t.color, &t.depth, None)?)?;
        gpu.check()?;
        let draws = play.hud.calls.get() - calls;
        let halos = play.hud.halos();
        let quads = play.hud.quads();
        println!(
            "HANDS {w}x{h} {} {}t {tag} hud={draws} quads={quads} halos={halos} writes={writes} bytes={bytes} allocs={} driver={driver} owned={owned} errors={}",
            play.game.arena.name,
            play.game.physics.rate.label(),
            alloc.count_total,
            gpu.errors()
        );
        ensure!(
            draws == 1
                && quads > 0
                && play.world.assets.errors == 0
                && !play.world.plan.draws.is_empty(),
            "scene error {tag}"
        );
        if menu.is_some() {
            ensure!(halos == 0, "modal halos");
        }
        t.save(gpu, &self.out.join(format!("{tag}-{w}x{h}.png")))?;
        ensure!(owned == 0, "{tag} allocated on a steady frame");
        Ok(())
    }
}

fn sizes() -> impl Iterator<Item = [u32; 2]> {
    [[1920, 1080], [2560, 1440], [3440, 1440]].into_iter().take(
        if std::env::var_os("CARVE_HANDS_QUICK").is_some() {
            1
        } else {
            3
        },
    )
}

fn setup() -> Result<(Gpu, PathBuf)> {
    let dir = capture_dir("wave1_7_2b/renders");
    std::fs::create_dir_all(&dir)?;
    let gpu = Gpu::new(&Instance::default(), None, true)?;
    let a = gpu.adapter.get_info();
    println!("HANDS {} {:?} {} Quad=52", a.name, a.backend, a.driver_info);
    Ok((gpu, dir))
}

#[test]
#[ignore = "Local maps, rendered visual and allocation checks"]
fn hands_overlay() -> Result<()> {
    let (gpu, out) = setup()?;
    let o = outfit("hands", "bhop_lego2", true)?;
    let mut play = stage(o.clone(), &gpu, &Target::new(&gpu, 1920, 1080)?)?;
    directory(&mut play)?;
    super::super::fixtures::records(&mut play)?;
    let mut menu = Lobby::new(o);
    for _ in 0..5 {
        play.game.step(play.game.view.player.look())?;
    }
    {
        let local = play.game.fixture_local()?;
        local.server.command(local.id(), "!save")?;
    }
    overlay_transitions(&mut play, &mut menu)?;
    menu.overlay(&mut play, Page::Home);
    for size in sizes() {
        let [w, h] = size;
        play.resize(&gpu, size)?;
        let frame = Frame {
            gpu: &gpu,
            target: Target::new(&gpu, w, h)?,
            out: out.clone(),
            size,
        };
        for (page, section, tag) in [
            (Page::Home, Section::Controls, "play"),
            (Page::Rooms, Section::Controls, "rooms"),
            (Page::Maps, Section::Controls, "local"),
            (
                Page::Sheet(carve_net::menu::Kind::Styles),
                Section::Controls,
                "styles",
            ),
            (
                Page::Sheet(carve_net::menu::Kind::Ssj),
                Section::Controls,
                "ssj",
            ),
            (Page::Ranks, Section::Controls, "ranks"),
            (Page::Practice, Section::Controls, "practice"),
            (Page::Settings, Section::Controls, "settings"),
            (Page::Binds, Section::Controls, "binds"),
            (Page::Settings, Section::Hud, "crosshair"),
            (Page::Settings, Section::Audio, "audio"),
            (Page::Settings, Section::Video, "video"),
            (Page::Settings, Section::Advanced, "advanced"),
            (Page::Home, Section::Controls, "palette"),
        ] {
            menu.open(page);
            menu.section = section;
            if tag == "palette" {
                menu.palette(false);
            }
            frame.check(&mut play, tag, Some(&mut menu))?;
            if tag == "play" {
                play.hud.check_pause(&frame.target.pixels(&gpu)?)?;
            }
            if matches!(page, Page::Ranks | Page::Practice | Page::Sheet(_)) {
                ensure!(menu.count() > 0, "empty {tag} sheet");
            }
        }
    }
    Ok(())
}

fn overlay_transitions(play: &mut Play, menu: &mut Lobby) -> Result<()> {
    use crate::{
        input::{InputOwner, Key},
        interface::{Intent, Panel},
    };
    use winit::keyboard::KeyCode::*;
    let w = Key::code(KeyW);
    let [pitch, yaw] = play.game.controls.look();
    let mut samples = Vec::with_capacity(10_000);
    for i in 0..10_000 {
        play.game.controls.key(w, true);
        play.game.controls.motion((0.3, -0.5));
        let aim = play.game.controls.look();
        let start = Instant::now();
        menu.overlay(play, Page::Home);
        menu.sync(&mut play.game, &play.ui);
        assert_eq!(play.game.controls.buttons(), 0);
        if i % 2 == 0 {
            play.game.controls.key(w, false);
        }
        assert_eq!(menu.key(Escape, None, false), Intent::Resume);
        menu.back_to_game(play);
        play.ui.open(&mut play.game, Panel::Play);
        samples.push(start.elapsed());
        let c = &mut play.game.controls;
        assert_eq!(c.owner, InputOwner::Play);
        assert_eq!(aim, c.look());
        assert_eq!(
            c.buttons(),
            if i % 2 == 0 {
                0
            } else {
                carve_sim::buttons::FORWARD
            }
        );
        c.key(w, false);
        assert_eq!(c.buttons(), 0);
    }
    play.game.controls.aim(pitch, yaw);
    samples.sort_unstable();
    println!(
        "HANDS bhop_lego2 100t overlay open+directory+Escape+restore n=10000 CPU p99={:?} snap=0 stuck=0",
        samples[9899]
    );
    ensure!(
        samples[9899] < Duration::from_millis(1),
        "overlay transition p99"
    );
    Ok(())
}

#[test]
#[ignore = "Render the launch menu with a real local catalog"]
fn hands_boot() -> Result<()> {
    let (gpu, out) = setup()?;
    let mut o = outfit("hands", "bhop_lego2", true)?;
    o.path = None;
    o.maps_dir = PathBuf::from(std::env::var("MAPS")?);
    let mut menu = Lobby::new(o);
    for [w, h] in sizes() {
        let target = Target::new(&gpu, w, h)?;
        let mut hud = Hud::menu(&gpu, Target::FORMAT, [w, h])?;
        for (page, tag) in [
            (Page::Home, "boot"),
            (Page::Maps, "library"),
            (Page::Ranks, "boot-ranks"),
            (Page::Practice, "boot-practice"),
            (Page::Settings, "boot-settings"),
        ] {
            menu.open(page);
            let before = hud.calls.get();
            gpu.wait(hud.menu_frame(&gpu, &mut menu, &target.color, &target.depth)?)?;
            assert_eq!(hud.calls.get() - before, 1);
            assert_eq!(hud.halos(), 0);
            target.save(&gpu, &out.join(format!("{tag}-{w}x{h}.png")))?;
            println!(
                "HANDS {w}x{h} boot {tag} hud=1 quads={} halos=0 errors={}",
                hud.quads(),
                gpu.errors()
            );
            gpu.check()?;
        }
    }
    Ok(())
}
