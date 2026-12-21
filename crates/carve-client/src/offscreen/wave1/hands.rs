//! Exercise the window's prepare / submit path. The GPU driver allocates staging
//! space inside Queue::write_buffer. Count only those nested scopes separately.
use super::*;
use crate::{lobby::Section, options::Page};

mod shell;
mod wave26c;
mod wave26d;
mod wave27;
mod wave28;

struct Frame<'a> {
    gpu: &'a Gpu,
    target: Target,
    out: PathBuf,
    size: [u32; 2],
}

impl Frame<'_> {
    fn boot(&self, hud: &mut Hud, menu: &mut Lobby, tag: &str) -> Result<()> {
        let [w, h] = self.size;
        let (gpu, target, out) = (self.gpu, &self.target, &self.out);
        let (id, layout) = hud.menu_frame(gpu, menu, &target.color, &target.depth)?;
        assert!(menu.submitted(layout, self.size, None));
        gpu.wait(id)?;
        let before = hud.calls.get();
        gpu.upload_counts();
        let mut prepared = Ok(());
        let allocs =
            allocation_counter::measure(|| prepared = hud.prepare_menu(gpu, menu)).count_total;
        prepared?;
        let (writes, bytes, driver) = gpu.upload_counts();
        let owned = allocs - driver;
        gpu.wait(hud.submit_menu(gpu, &target.color, &target.depth)?)?;
        assert_eq!(hud.calls.get() - before, 1);
        assert_eq!(owned, 0, "steady boot {tag}");
        assert_eq!(hud.halos(), 0);
        assert_eq!(hud.dropped(), 0);
        hud.verify_surface(self.size, tag);
        target.save(gpu, &out.join(format!("{tag}-{w}x{h}.png")))?;
        println!(
            "HANDS {w}x{h} boot {tag} hud=1 quads={} dropped=0 halos=0 writes={writes} bytes={bytes} allocs={allocs} driver={driver} owned={owned} errors={}",
            hud.quads(),
            gpu.errors()
        );
        gpu.check()?;
        Ok(())
    }

    fn check(&self, play: &mut Play, tag: &str, mut menu: Option<&mut Lobby>) -> Result<()> {
        if let Some(lobby) = menu.as_deref_mut() {
            play.advance_menu(lobby);
        }
        self.capture(play, tag, menu)
    }

    fn capture(&self, play: &mut Play, tag: &str, mut menu: Option<&mut Lobby>) -> Result<()> {
        let gpu = self.gpu;
        let t = &self.target;
        let [w, h] = self.size;
        gpu.wait(play.draw(gpu, &t.color, &t.depth, menu.as_deref_mut())?)?;
        let calls = play.hud.calls.get();
        let uploads = play.hud.uploads;
        let state = |p: &Play| {
            (
                p.game.ticks,
                p.game.local_generation(),
                p.game.view.tick,
                p.game.device_opens(),
                (
                    p.game.controls.modal(),
                    p.game.controls.generation(),
                    p.game.controls.score_page(),
                    p.game.view.playback,
                    p.ui.seek
                        .map(|d| (d.world, d.view, d.tick, d.pending, d.held)),
                ),
                p.ui.draws,
                p.ui.text.log.len(),
                p.ui.frame.boxes,
                menu.as_deref().map(|m| {
                    (
                        m.live.request,
                        m.selected,
                        m.offset,
                        m.visible,
                        m.hits.len(),
                    )
                }),
            )
        };
        let before = state(play);
        gpu.upload_counts();
        let mut prepared = Ok(());
        let alloc =
            allocation_counter::measure(|| prepared = play.prepare_frame(gpu, menu.as_deref()));
        prepared?;
        assert_eq!(before, state(play), "prepare_frame mutated {tag}");
        let (writes, bytes, driver) = gpu.upload_counts();
        let owned = alloc.count_total - driver;
        gpu.wait(play.submit_prepared(gpu, &t.color, &t.depth, None)?)?;
        gpu.check()?;
        let draws = play.hud.calls.get() - calls;
        let hud_writes = play.hud.uploads - uploads;
        let halos = play.hud.halos();
        let quads = play.hud.quads();
        play.hud.verify_surface(self.size, tag);
        let dropped = play.hud.dropped();
        assert_eq!(dropped, 0, "{tag}");
        println!(
            "HANDS {w}x{h} {} {}t {tag} hud={draws} quads={quads} dropped={dropped} halos={halos} writes={writes} bytes={bytes} allocs={} driver={driver} owned={owned} hud_writes={hud_writes} zones={} errors={}",
            play.game.arena.name,
            play.game.physics.rate.label(),
            alloc.count_total,
            play.actors.zones,
            gpu.errors()
        );
        ensure!(
            (if tag.ends_with("-clean") {
                draws == 0 && quads == 0 && hud_writes == 0 && play.actors.zones == 0
            } else {
                draws == 1 && quads > 0
            }) && play.world.assets.errors == 0
                && !play.world.plan.draws.is_empty(),
            "scene error {tag}"
        );
        if let Some(menu) = menu
            && (menu.tool() != Some(crate::lobby::Tool::Ssj) || menu.dialog.is_some())
        {
            ensure!(halos == 0, "modal halos");
        }
        t.save(gpu, &self.out.join(format!("{tag}-{w}x{h}.png")))?;
        ensure!(owned == 0, "{tag} allocated on a steady frame");
        Ok(())
    }
}

fn sizes() -> impl Iterator<Item = [u32; 2]> {
    [[1920, 1080], [1280, 720], [2560, 1440], [3440, 1440]]
        .into_iter()
        .take(if std::env::var_os("CARVE_HANDS_QUICK").is_some() {
            2
        } else {
            4
        })
}

fn setup() -> Result<(Gpu, PathBuf)> {
    let dir = capture_dir("wave1_7_2c/renders");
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
    play.ui.update(&play.game, Duration::ZERO);
    play.ui.text.log.clear();
    for _ in 0..10 {
        ensure!(play.game.enqueue("!r"), "queue full");
        play.game.step(play.game.view.player.look())?;
        play.ui
            .update(&play.game, play.game.physics.rate.interval());
    }
    assert!(
        play.ui.text.log.is_empty(),
        "restart generated chat: {:?}",
        play.ui.text.log
    );
    assert_eq!(play.ui.recent(true).count(), 0);
    println!("HANDS bhop_lego2 100t restarts=10 calm_lines=0");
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
            (Page::Maps, Section::Controls, "local"),
            (Page::HubMaps, Section::Controls, "maps"),
            (
                Page::Sheet(carve_net::menu::Kind::Styles),
                Section::Controls,
                "styles",
            ),
            (Page::Ranks, Section::Controls, "ranks"),
            (Page::Practice, Section::Controls, "practice"),
            (Page::Settings, Section::Controls, "settings"),
            (Page::Binds, Section::Controls, "binds"),
            (Page::Binds, Section::Controls, "conflict"),
            (Page::Settings, Section::Crosshair, "crosshair"),
            (Page::Settings, Section::Audio, "audio"),
            (Page::Settings, Section::Video, "video"),
            (Page::Settings, Section::Game, "game"),
            (Page::Home, Section::Controls, "palette"),
        ] {
            menu.open(page);
            menu.section = section;
            if page == Page::HubMaps {
                // A fixture Hub directory is attached to a local game. Local
                // worlds serve WR but have no Hub catalog or browse worker.
                shell::catalog(&mut menu)?;
                menu.live.request = None;
            }
            if tag == "palette" {
                menu.palette(false);
            } else if tag == "conflict" {
                menu.action(crate::lobby::Action::Bind(0));
                menu.key(winit::keyboard::KeyCode::KeyD, None, false);
                ensure!(menu.conflict.is_some(), "expected key conflict");
            } else if tag == "crosshair" {
                use crate::config::{Sight, Tint};
                menu.options.profile.update(|cfg| {
                    let r = &mut cfg.hud.options.reticle;
                    r.style = Sight::Both;
                    r.color = Tint::Mint;
                    r.size = 10;
                    r.gap = 5;
                    Ok(())
                })?;
            }
            frame.check(&mut play, tag, Some(&mut menu))?;
            if tag == "play" {
                play.hud.check_pause(&frame.target.pixels(&gpu)?)?;
            }
            if page.table().is_some() {
                ensure!(menu.count() > 0, "empty {tag} sheet");
            }
        }
    }
    Ok(())
}

fn overlay_transitions(play: &mut Play, menu: &mut Lobby) -> Result<()> {
    use crate::{
        input::{InputOwner, Key},
        interface::{ClientModal, Intent},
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
        menu.sync(&mut play.game);
        assert_eq!(play.game.controls.buttons(), 0);
        if i % 2 == 0 {
            play.game.controls.key(w, false);
        }
        assert_eq!(menu.key(Escape, None, false), Intent::Resume);
        menu.back_to_game(play);
        play.ui.open(&mut play.game, ClientModal::Play);
        samples.push(start.elapsed());
        let c = &mut play.game.controls;
        assert_eq!(c.owner(), InputOwner::Play);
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
        let frame = Frame {
            gpu: &gpu,
            target: Target::new(&gpu, w, h)?,
            size: [w, h],
            out: out.clone(),
        };
        let mut hud = Hud::menu(&gpu, Target::FORMAT, [w, h])?;
        for (page, tag) in [
            (Page::Home, "boot"),
            (Page::Maps, "library"),
            (Page::Ranks, "boot-ranks"),
            (Page::Practice, "boot-practice"),
            (Page::Settings, "boot-settings"),
        ] {
            menu.open(page);
            frame.boot(&mut hud, &mut menu, tag)?;
        }
    }
    Ok(())
}

#[test]
#[ignore = "Local maps, rendered course surfaces and HUD telemetry"]
fn hands_course() -> Result<()> {
    let (gpu, out) = setup()?;
    let initial = Target::new(&gpu, 1920, 1080)?;
    for (map, mode) in [("bhop_lego2", "bhop"), ("surf_4am", "surf")] {
        let o = outfit("hands", map, true)?;
        let mut play = stage(o, &gpu, &initial)?;
        directory(&mut play)?;
        let base = play.game.view;
        for size in sizes() {
            let [w, h] = size;
            play.resize(&gpu, size)?;
            let frame = Frame {
                gpu: &gpu,
                target: Target::new(&gpu, w, h)?,
                out: out.clone(),
                size,
            };
            course_frames(&mut play, &frame, base, mode)?;
            typing_frames(&mut play, &frame, mode)?;
            spectator_frames(&mut play, &frame, base, mode)?;
        }
    }
    Ok(())
}

fn course_frames(p: &mut Play, frame: &Frame, base: carve_net::View, mode: &str) -> Result<()> {
    for tag in ["start", "finish", "expired", "peek", "practice-end", "flow"] {
        p.game.view = base;
        p.game.controls.preview_scores(false);
        feel::setup_card(p)?;
        feel::frame(
            p,
            match tag {
                "expired" | "practice-end" => "finish",
                _ => tag,
            },
        )?;
        if tag == "expired" {
            // Start the elapsed-time assertion at the first receipt. The
            // standard capture fixture has already advanced by 120 ms.
            p.ui.finish = Default::default();
            p.ui.update(&p.game, Duration::ZERO);
            p.game.test_status.as_mut().unwrap().in_end = false;
            p.game.view.hud.phase = Phase::Ready;
            p.game.view.view_epoch += 1;
            p.game.motion.cut(&p.game.view, &p.game.physics);
            p.ui.update(&p.game, Duration::from_millis(4999));
            assert!(p.ui.finish.centered(false).is_some());
            p.ui.update(&p.game, Duration::from_millis(1));
            assert!(p.ui.finish.last.is_some());
        }
        if tag == "practice-end" {
            p.game.view.hud.phase = Phase::Practice;
            p.game.view.hud.elapsed_ns = 0;
            let f = p
                .game
                .test_status
                .as_mut()
                .unwrap()
                .completion
                .as_mut()
                .unwrap();
            f.practice = true;
            f.serial += 1;
            f.elapsed_ns = None;
            f.outcome = None;
            p.game.motion.authority(&p.game.view);
            p.ui.update(&p.game, Duration::ZERO);
        }
        assert_eq!(
            p.ui.finish.centered(p.game.controls.scores()).is_some(),
            matches!(tag, "finish" | "practice-end"),
            "{tag}"
        );
        frame.check(p, &format!("{mode}-{tag}"), None)?;
        if tag == "peek" {
            p.hud.check_scoreboard(1, false)?;
        } else if tag == "expired" {
            p.hud.check_clear_center()?;
        }
    }
    Ok(())
}

fn typing_frames(p: &mut Play, frame: &Frame, mode: &str) -> Result<()> {
    use crate::{chat::Geometry, config::Height, interface::ClientModal};
    use carve_net::{SessionId, chat};
    for (i, (name, channel, body)) in [
        ("Kai", chat::WORLD, "Anyone trying the bonus?"),
        ("André", chat::DIRECT, "Just finished a clean run."),
        ("Rowan", chat::HUB, "Which channel are you on?"),
        ("Nova", chat::WORLD, "I'm still learning the last jump."),
        ("Marin", chat::DIRECT, "Nice time!"),
        ("Kai", chat::WORLD, "See you at the start."),
        ("Sol", chat::HUB, "Anyone up for a race?"),
        ("River", chat::WORLD, "I'm in."),
        ("Ezra", chat::WORLD, "Waiting for one more."),
        ("Nova", chat::DIRECT, "Ready."),
        ("Sol", chat::HUB, "Starting in a minute."),
        ("Kai", chat::WORLD, "Good luck!"),
        ("André", chat::DIRECT, "Thanks!"),
        ("River", chat::WORLD, "One more run."),
    ]
    .into_iter()
    .enumerate()
    {
        p.ui.tagged(
            &format!("{name}{}{body}", chat::SEPARATOR),
            chat::Span {
                author: SessionId(120 + i as u32),
                name_len: name.len() as u8,
                channel,
            },
        );
    }
    assert_eq!(p.ui.recent(true).count(), 0);
    for panel in [ClientModal::Chat, ClientModal::Console] {
        let chat = panel == ClientModal::Chat;
        p.ui.open(&mut p.game, panel);
        if chat {
            p.ui.text.insert("Ready for another run?");
        } else {
            for i in 1..=12 {
                p.ui.message(&format!("Saved location {i}"));
            }
            p.ui.text.insert("!saves");
        }
        let mut last = 0.;
        for height in [Height::Compact, Height::Normal, Height::Expanded] {
            let size = p.hud.logical;
            let g = if chat {
                p.ui.options.chat_height = height;
                Geometry::chat(size, height)
            } else {
                p.ui.options.console_height = height;
                Geometry::console(size, height)
            };
            let tag = format!("{mode}-{panel:?}-{height:?}").to_ascii_lowercase();
            frame.check(p, &tag, None)?;
            p.hud.check_editor(g)?;
            assert!(g.rect[3] > last);
            last = g.rect[3];
        }
    }
    p.ui.open(&mut p.game, ClientModal::Play);
    Ok(())
}

fn spectator_frames(p: &mut Play, frame: &Frame, base: carve_net::View, mode: &str) -> Result<()> {
    let surf = mode == "surf";
    for (tag, live) in [("spectate", true), ("replay", false)] {
        observe(p, base, surf, live)?;
        frame.check(p, &format!("{mode}-{tag}"), None)?;
        p.hud.check_strip(surf, live, false)?;
    }
    Ok(())
}

fn observe(p: &mut Play, base: carve_net::View, surf: bool, live: bool) -> Result<()> {
    use carve_net::{Avatar, ReplayTimeline, SessionId, Watching};
    use carve_plugins::Stance;
    use carve_sim::{Weapon, buttons::*};
    p.game.view = base;
    feel::frame(p, "flow")?;
    let g = &mut p.game;
    let v = &mut g.view;
    let rate = g.physics.rate;
    let slot = usize::from(!live);
    v.focus = live.then_some(SessionId(20));
    v.playback = (!live).then_some(ReplayTimeline {
        tick: 3462,
        last: 8122,
        quarters: 8,
        cin: true,
    });
    v.hud.watching = Some(Watching {
        world: live,
        weapon: Weapon::Knife,
        speed: if surf { 162844 } else { 47402 },
        buttons: if live { JUMP } else { DUCK },
        eye: 4096,
    });
    v.hud.phase = if live { Phase::Running } else { Phase::Invalid };
    v.ghosts = [None, None];
    let pose = Avatar::player(&v.player, 13);
    let mut start = pose;
    let dt = rate.dt() * if live { 1. } else { 2. };
    start.position.z += 516. * dt;
    start.yaw -= if live { 120. } else { -120. } * dt;
    v.ghosts[slot] = Some(start);
    g.motion.cut(v, &g.physics);
    assert!(!g.motion.show_vz);
    v.tick = v.tick.wrapping_add(1);
    if let Some(t) = v.playback.as_mut() {
        t.tick += 2
    }
    v.ghosts[slot] = Some(pose);
    v.hud.watching.as_mut().unwrap().buttons = match (surf, live) {
        (true, true) => LEFT | TURN_LEFT,
        (true, false) => RIGHT | TURN_RIGHT | DUCK,
        (false, true) => FORWARD | RIGHT,
        (false, false) => LEFT | RIGHT | DUCK,
    };
    g.motion.watch(v, &g.physics);
    assert!(g.motion.show_vz);
    assert_eq!(g.motion.vz, -516);
    assert_eq!(g.motion.indicators.jumping(), live);
    assert_eq!(g.stance(), Stance::Spectate);
    p.ui.update(g, Duration::from_millis(300));
    Ok(())
}

#[test]
#[ignore = "Local maps and Vulkan, broadcast composition and transport"]
fn cinema_gallery() -> Result<()> {
    let (gpu, out) = setup()?;
    let initial = Target::new(&gpu, 1920, 1080)?;
    for (map, surf) in [("bhop_lego2", false), ("surf_4am", true)] {
        let mut p = stage(outfit("cinema", map, true)?, &gpu, &initial)?;
        directory(&mut p)?;
        let base = p.game.view;
        p.hud.check_play_vertical(&gpu, &mut p.game);
        for size in sizes().chain([[192, 104]]) {
            let [w, h] = size;
            p.resize(&gpu, size)?;
            let frame = Frame {
                gpu: &gpu,
                target: Target::new(&gpu, w, h)?,
                out: out.clone(),
                size,
            };
            if w > 192 {
                observe(&mut p, base, surf, false)?;
                let cam = p.camera();
                let [x, y, z] = cam.eye.to_array();
                p.eye = Some([x, y, z, if surf { 88. } else { -88. }, cam.yaw]);
                for bg in if surf {
                    &["wood"][..]
                } else {
                    &["white", "night", "sky"][..]
                } {
                    p.prepare_frame(&gpu, None)?;
                    p.hud.specimens(&gpu, &p.game, &p.ui, bg);
                    let calls = p.hud.calls.get();
                    gpu.wait(p.submit_prepared(
                        &gpu,
                        &frame.target.color,
                        &frame.target.depth,
                        None,
                    )?)?;
                    assert_eq!(p.hud.calls.get() - calls, 1);
                    frame
                        .target
                        .save(&gpu, &out.join(format!("contrast-{bg}-{w}x{h}.png")))?;
                    p.hud.contrast(&frame.target.pixels(&gpu)?, bg)?;
                    gpu.check()?;
                }
                p.eye = None;
            }
            for (tag, live) in [("live", true), ("replay", false)] {
                observe(&mut p, base, surf, live)?;
                feel::setup_card(&mut p)?;
                if !surf {
                    p.game.view.hud.checkpoints = 0;
                    p.game.view.hud.checkpoint = 0;
                }
                if live {
                    let row = p.game.test_scores.as_mut().context("scores")?.slots[0]
                        .as_mut()
                        .context("runner")?;
                    row.name = if surf {
                        "Runner"
                    } else {
                        "Étoile_Übergröße_WWWWWWWWWWWWWWWWWWWWWWWWW"
                    }
                    .try_into()?;
                }
                p.ui.zones = true;
                p.ui.message("Marin   ·   Good luck on the next run!");
                if let Some(t) = p.game.view.playback.as_mut() {
                    t.quarters = if surf { 0 } else { 2 };
                }
                p.game.motion.authority(&p.game.view);
                assert_eq!(p.game.motion.cadence.hud, p.game.view.hud);
                assert_eq!(p.game.motion.cadence.playback, p.game.view.playback);
                let name = format!("{map}-{tag}");
                if w > 192 {
                    frame.check(&mut p, &format!("{name}-normal"), None)?;
                    p.hud.check_strip(surf, live, false)?;
                    let paused = !live && surf;
                    let stack = p.hud.broadcast(paused, false)?;
                    assert_eq!(p.actors.zones, 0);
                    p.ui.cycle_watch(true);
                    frame.check(&mut p, &format!("{name}-full"), None)?;
                    assert_eq!(p.actors.zones, 0);
                    p.hud.check_strip(surf, live, true)?;
                    assert_eq!(stack, p.hud.broadcast(paused, true)?);
                    println!("STACK {name} {w}x{h} stack_shift_px=0");
                    p.ui.cycle_watch(true);
                } else {
                    p.ui.cycle_watch(false);
                }
                p.ui.debug = true;
                p.ui.crosshair = true;
                p.game.controls.preview_scores(true);
                p.ui.update(&p.game, Duration::from_millis(100));
                assert!(p.ui.cinema());
                // Holding TAB is an explicit overlay even in Clean. Release
                // must restore the zero-draw view on the very next frame.
                frame.check(&mut p, &format!("{name}-tab"), None)?;
                if w > 192 {
                    p.hud.check_scoreboard(1, true)?;
                }
                p.game.controls.preview_scores(false);
                assert!(p.ui.cinema());
                let uploads = p.hud.uploads;
                gpu.upload_counts();
                p.resize(&gpu, [w - 1, h - 1])?;
                p.resize(&gpu, size)?;
                assert_eq!(gpu.upload_counts().0, 0);
                frame.check(&mut p, &format!("{name}-clean"), None)?;
                assert_eq!(p.hud.uploads, uploads);
                println!("CINEMA {name} {w}x{h} resize_uploads=0 first_frame_uploads=0");
                p.game.controls.preview_scores(false);
                if w > 192 {
                    p.ui.edit_hud();
                    assert!(p.ui.debug);
                    p.ui.debug = false;
                    frame.check(&mut p, &format!("{name}-studio"), None)?;
                    p.ui.close_studio(false);
                    assert!(p.ui.cinema());
                    p.ui.cycle_watch(true);
                    p.hud.watch_interactions(&gpu, &mut p.game, &mut p.ui);
                }
            }
        }
        gpu.check()?;
    }
    Ok(())
}
