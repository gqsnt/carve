//! Four deterministic UI captures on the owner's read-only maps. The records
//! and three illustrative volumes are isolated in an in-memory local server.
use super::*;
use anyhow::Context;
use carve_sim::{Vec3, buttons::*};
use std::path::PathBuf;

pub(super) fn records(play: &mut Play) -> Result<()> {
    let l = play.game.fixture_local()?;
    let id = l.id();
    let board = l.server.session(id).context("no player")?.runner.board();
    let rate = l.server.host.physics().rate;
    let db = l.server.host.storage();
    for (i, name) in [
        "Sol",
        "Vector",
        "Sea glass",
        "Dune",
        "Sidewinder",
        "Cove",
        "Helix",
    ]
    .into_iter()
    .enumerate()
    {
        let player = db.player(name)?;
        let ticks = rate.ticks(51.24 + i as f32 * 0.57);
        db.submit(
            carve_db::Run {
                board,
                player,
                rate,
                ticks,
                elapsed_ns: u64::from(ticks) * rate.interval().as_nanos() as u64,
                jumps: 2,
                strafes: 40,
                sync: 8750,
                finish_speed: None,
            },
            &[],
            None,
        )?;
    }
    l.server.command(id, "!wr")?;
    let m = play.game.sheet().context("missing records")?;
    assert_eq!((m.page, m.pages, m.rows.len()), (1, 2, 5));
    play.game.ask(m.ask(carve_net::menu::Choice::Next))?;
    assert_eq!(play.game.sheet().context("page two")?.page, 2);
    play.game.ask(
        play.game
            .sheet()
            .context("second page")?
            .ask(carve_net::menu::Choice::Previous),
    )?;
    Ok(())
}
fn volumes(play: &mut Play) -> Result<()> {
    let camera = play.camera();
    let (front, right, _) = camera.axes();
    let l = play.game.fixture_local()?;
    let id = l.id();
    let origin = l
        .server
        .session(id)
        .context("no player")?
        .runner
        .player
        .position;
    for (side, cmd) in [
        (-1., "!zone autobhop 1"),
        (0., "!zone nobhop 1"),
        (1., "!zone antiprespeed 1 350/250"),
    ] {
        l.server
            .session_mut(id)
            .context("no player")?
            .runner
            .player
            .position = camera.eye + front * 333. + right * (side * 202.) - Vec3::Z * 48.;
        l.server.command(id, cmd)?;
    }
    l.server
        .session_mut(id)
        .context("no player")?
        .runner
        .player
        .position = origin;
    play.game.view = l.view()?;
    play.game.motion.snap(&play.game.view);
    assert!(
        play.game
            .zones()
            .iter()
            .filter(|z| z.kind.movement())
            .count()
            >= 3
    );
    play.ui.zones = true;
    Ok(())
}
pub(super) fn widget_bank(game: &mut crate::game::Game) -> Result<()> {
    use carve_net::Definitions;
    use carve_net::hud::{Definition as WidgetDef, SLOTS as MAX_SLOTS, SlotId};
    let mut defs = Definitions::default();
    for i in 0..MAX_SLOTS as u8 {
        let slot = SlotId::new(i).context("invalid test slot")?;
        defs.set(WidgetDef {
            slot,
            order: MAX_SLOTS as u8 - i,
            caption: carve_net::hud::Caption::from(&format!("Metric {}", i + 1))
                .ok()
                .context("test caption")?,
            accent: i % 4,
            hints: carve_net::hud::Hints {
                bands: [[5, 10, 20], [0; 3], [5, 10, 20]],
                ..Default::default()
            },
        });
        let value = 3 * i32::from(i) + 1;
        game.view.widgets.set(slot, [value, value + 1, value + 2]);
    }
    game.motion.snap(&game.view);
    let wire = defs.encode().context("encode widget bank")?;
    game.test_widgets = Some(Definitions::decode(&wire).context("decode widget bank")?);
    assert_eq!(defs, game.widgets());
    Ok(())
}

pub(super) fn widgets(play: &mut Play) -> Result<()> {
    let game = &mut play.game;
    let mut cmd = game.view.player.look();
    cmd.forward = 400.;
    cmd.buttons = FORWARD;
    for _ in 0..28 {
        game.step(cmd)?;
    }
    cmd.buttons |= JUMP;
    game.step(cmd)?;
    cmd.buttons = RIGHT;
    cmd.side = 400.;
    cmd.forward = 0.;
    for _ in 0..4 {
        cmd.yaw -= 6.5;
        game.step(cmd)?;
    }
    widget_bank(game)?;
    assert!(game.widgets().0.iter().all(Option::is_some));
    let values = game.motion.cadence.widgets.0;
    assert_eq!(values, game.view.widgets.0);
    println!("movement widgets {values:?}");
    assert!(values[0][0] > 0 && values[1][1] > 0);
    Ok(())
}

#[test]
#[ignore = "requires local Steam maps and a headless GPU"]
fn four_hud_frames() -> Result<()> {
    let out = capture_dir("v02/p5/renders");
    let gpu = Gpu::new(&Instance::default(), None, true)?;
    let adapter = gpu.adapter.get_info();
    println!(
        "{} {:?} {}",
        adapter.name, adapter.backend, adapter.driver_info
    );
    let target = Target::new(&gpu, 1600, 900)?;
    for (tag, map) in [
        ("surf", "surf_me"),
        ("bhop", "bhop_lego2"),
        ("records", "surf_me"),
        ("rules", "surf_me"),
    ] {
        let path = PathBuf::from(std::env::var("MAPS")?).join(format!("{map}.bsp"));
        let file = out.join(format!("{tag}.png"));
        let o = Options::parse(vec![
            "--no-config".into(),
            "--no-cfg".into(),
            "--game".into(),
            std::env::var_os("CSS").context("CSS")?,
            path.into(),
            "--no-cache".into(),
            "--size".into(),
            "1600x900".into(),
            "--render".into(),
            file.into(),
        ])?
        .context("no options")?;
        assert!(o.offscreen() && o.db.is_none());
        let mut play = wave1::stage(o.clone(), &gpu, &target)?;
        match tag {
            "bhop" => widgets(&mut play)?,
            "records" => records(&mut play)?,
            "rules" => volumes(&mut play)?,
            _ => {}
        }
        let mut menu = (tag == "records").then(|| {
            let mut menu = Lobby::new(o.clone());
            menu.overlay(&mut play, crate::options::Page::Ranks);
            play.advance_menu(&mut menu);
            assert!(
                menu.browse
                    .records
                    .as_ref()
                    .is_some_and(|s| s.rows.len() == 7 && s.pages == 1)
            );
            menu
        });
        play.draw(&gpu, &target.color, &target.depth, menu.as_mut())?;
        gpu.drain()?;
        gpu.check()?;
        assert!(play.hud.visible());
        save(&o, &target, &gpu)?;
        println!(
            "{tag} {map} {}t, {} draws including one HUD, all opaque, {} validation errors",
            play.game.physics.rate.label(),
            play.ui.draws,
            gpu.errors()
        );
    }
    Ok(())
}

/// Real view, controls and shader. Split references and stage progress are
/// fixed display inputs, never measured times or leaderboard submissions.
#[test]
#[ignore = "read-only maps and headless GPU"]
fn movement_hud_views() -> Result<()> {
    use carve_sim::{
        Equip, Weapon,
        game::{Comparison, Delta, Gate, Phase},
    };
    let dir = capture_dir("wave1_6/hud");
    let gpu = Gpu::new(&Instance::default(), None, true)?;
    let adapter = gpu.adapter.get_info();
    println!(
        "{} {:?} {}",
        adapter.name, adapter.backend, adapter.driver_info
    );
    for (name, stem) in [("surf", "surf_me"), ("widgets", "bhop_lego2")] {
        let map = PathBuf::from(
            std::env::var_os("CARVE_DIAGNOSTIC_MAPS").context("CARVE_DIAGNOSTIC_MAPS")?,
        )
        .join(format!("{stem}.bsp"));
        let mut o = Options::parse(vec![
            "--no-config".into(),
            "--no-cfg".into(),
            "--game".into(),
            std::env::var_os("CARVE_GAME").context("CARVE_GAME")?,
            map.into(),
            "--no-cache".into(),
            "--size".into(),
            "1920x1080".into(),
            "--render".into(),
            dir.join("preview.png").into(),
        ])?
        .context("no options")?;
        assert!(o.offscreen() && o.db.is_none());
        let mut play = wave1::stage(o.clone(), &gpu, &Target::new(&gpu, 1920, 1080)?)?;
        let game = &mut play.game;
        if name == "widgets" {
            let mut cmd = game.view.player.look();
            cmd.buttons = Equip::Glock.bits() | FORWARD;
            cmd.forward = 400.;
            for _ in 0..18 {
                game.step(cmd)?;
                cmd.buttons = FORWARD;
            }
            cmd.buttons = JUMP | RIGHT;
            cmd.forward = 0.;
            cmd.side = 400.;
            for _ in 0..94 {
                cmd.yaw -= 4.5;
                game.step(cmd)?;
                play.ui.update(game, Duration::from_millis(10));
            }
            widget_bank(game)?;
            assert_eq!(game.view.player.equipment.active, Weapon::Glock);
        } else {
            let mut cmd = game.view.player.look();
            cmd.buttons = Equip::Scout.bits();
            game.step(cmd)?;
            assert_eq!(game.view.player.equipment.active, Weapon::Scout);
            let h = &mut game.view.hud;
            h.phase = Phase::Running;
            h.elapsed_ns = 52_712_330_000;
            h.stage = 3;
            h.stages = 8;
            h.split_ns = 44_619_012_000;
            h.comparison = Some(Comparison {
                gate: Gate::Stage(3),
                speed: 174529,
                world: Some(Delta {
                    millis: 146,
                    speed: Some(-1063),
                }),
                personal: Some(Delta {
                    millis: -374,
                    speed: Some(1784),
                }),
            });
            for i in 0..90 {
                game.view.player.velocity.x = 1437. + 2. * i as f32;
                game.motion
                    .tick(&game.view, &game.last_step, &game.physics, None);
                play.ui.update(game, game.physics.rate.interval());
            }
        }
        for height in [1080, 1440] {
            let width = height * 16 / 9;
            play.resize(&gpu, [width, height])?;
            let target = Target::new(&gpu, width, height)?;
            if name == "surf" && height == 1440 {
                let h = &mut play.game.view.hud;
                h.stage = 1;
                h.stages = 1;
                h.checkpoints = 5;
                h.checkpoint = 2;
                h.comparison.as_mut().unwrap().gate = Gate::Checkpoint(2);
                play.game.motion.authority(&play.game.view);
                assert_eq!(play.game.motion.cadence.hud.checkpoint, 2);
                play.ui.split_time = Duration::from_secs(2);
            }
            for studio in [false, true] {
                if studio && (name != "surf" || height != 1080) {
                    continue;
                }
                let tag = if studio { "studio" } else { name };
                if studio {
                    play.ui.edit_hud();
                }
                o.capture.render = Some(dir.join(format!("{tag}-{height}.png")));
                play.draw(&gpu, &target.color, &target.depth, None)?;
                gpu.drain()?;
                gpu.check()?;
                assert!(play.hud.visible());
                if studio {
                    assert!(play.ui.frame.boxes[4][2] > 0.);
                    play.ui.close_studio(false);
                }
                save(&o, &target, &gpu)?;
                println!(
                    "{tag} {width}x{height} {stem} {}t {} draws including one HUD, all opaque, {} validation errors",
                    play.game.physics.rate.label(),
                    play.ui.draws,
                    gpu.errors()
                );
            }
        }
    }
    Ok(())
}
