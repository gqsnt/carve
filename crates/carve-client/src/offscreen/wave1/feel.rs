//! Real maps and production camera/rendering. Time, splits, scores and
//! per-flight metrics are controlled display inputs, never submitted runs.
use super::*;
use crate::config::{HudSettings, Palette, Preset};
use crate::interface::ClientModal;
use carve_net::{CourseContext, Readout, Scoreboard, SessionId, Standing, TimerTone};
use carve_sim::{
    Mode, Weapon,
    game::{Comparison, Delta, Gate, Step},
};

fn scores() -> Result<Scoreboard> {
    let mut board = Scoreboard {
        viewer: 1,
        total: 6,
        ..Default::default()
    };
    for (i, name) in ["Marin", "You", "Cedar", "Haze", "Quartz", "Lynx"]
        .into_iter()
        .enumerate()
    {
        let phase = [
            Phase::Finished,
            Phase::Running,
            Phase::Running,
            Phase::Ready,
            Phase::Practice,
            Phase::Idle,
        ][i];
        let hud = Readout {
            elapsed_ns: 54_320_000_000 - i as u64 * 8_315_000_000,
            phase,
            ..Default::default()
        };
        board.slots[i] = Some(Standing::from_hud(
            SessionId(20 + i as u32),
            name.try_into()?,
            Default::default(),
            hud,
            Some(12 + 4 * i as u16),
        ));
    }
    Ok(board)
}
pub(super) fn setup_card(p: &mut Play) -> Result<()> {
    let g = &mut p.game;
    let bhop = g.mode() == Mode::Bhop;
    g.test_card = Some(CourseContext {
        map: g.arena.name.as_str().try_into().ok().context("map name")?,
        tier: Some(if bhop { 2 } else { 3 }),
        track: 0,
        style: g.view.player.style,
        interval_ns: g.physics.rate.interval().subsec_nanos(),
        max_velocity: g.physics.max_velocity,
        wr_ns: Some(62_341_000_000),
        holder: Some("Marin".try_into()?),
        pb_ns: Some(65_880_000_000),
        rank: Some((14, 902)),
        stage: if bhop { 0 } else { 3 },
        stage_wr_ns: (!bhop).then_some(8_120_000_000),
        stage_pb_ns: (!bhop).then_some(8_541_000_000),
        spectators: 3,
        prespeed_limit: None,
        ..Default::default()
    });
    g.test_scores = Some(Box::new(scores()?));
    Ok(())
}

pub(super) fn frame(p: &mut Play, tag: &str) -> Result<()> {
    use crate::interface::Interface;
    let preset = match tag {
        "three" => Preset::Standard,
        "cvd" | "studio" => Preset::Telemetry,
        _ => Preset::Flow,
    };
    p.game.test_status = None;
    p.ui = Interface::default();
    let ui = &mut p.ui;
    let g = &mut p.game;
    let bhop = g.mode() == Mode::Bhop;
    ui.configure_hud(g, HudSettings::preset(preset))?;
    if tag == "cvd" {
        ui.options.palette = Palette::Cvd;
    }
    if tag == "peek" {
        g.view.hud.phase = Phase::Ready;
        ui.update(g, Duration::from_millis(250));
        g.view.hud.phase = Phase::Running;
        g.motion.vh = if bhop { 369 } else { 343 };
        ui.update(g, g.physics.rate.interval());
    }
    let v = &mut g.view;
    let phase = match tag {
        "start" => Phase::Ready,
        "finish" => Phase::Finished,
        _ => Phase::Running,
    };
    v.hud = Readout {
        phase,
        stage: if bhop { 1 } else { 3 },
        stages: if bhop {
            1
        } else if g.arena.name == "surf_4am" {
            7
        } else {
            8
        },
        checkpoints: if bhop { 10 } else { 0 },
        checkpoint: if bhop { 4 } else { 0 },
        jumps: 142,
        strafes: 377,
        sync: 9140,
        ..Default::default()
    };
    if phase != Phase::Ready {
        v.hud.elapsed_ns = 52_712_330_000;
        v.hud.split_ns = 52_356_000_000;
        v.hud.comparison = Some(Comparison {
            gate: if phase == Phase::Finished {
                Gate::Finish
            } else if bhop {
                Gate::Checkpoint(4)
            } else {
                Gate::Stage(3)
            },
            speed: 174500,
            personal: Some(Delta {
                millis: -374,
                speed: None,
            }),
            world: Some(Delta {
                millis: 146,
                speed: None,
            }),
        });
    }
    if phase == Phase::Finished {
        let card = g.test_card.as_mut().context("missing context")?;
        card.finish = Some(TimerTone::PersonalBest);
        card.rank_gain = Some(5);
        card.rank = Some((9, 902));
        card.wr_ns = Some(52_566_000_000);
        card.pb_ns = Some(v.hud.elapsed_ns);
        v.hud.wr_ns = card.wr_ns;
        v.hud.pr_ns = card.pb_ns;
        v.timer_tone = Some((v.tick, TimerTone::PersonalBest));
        g.test_status = Some(carve_net::results::RunStatus {
            in_end: true,
            completion: Some(carve_net::results::Completion {
                serial: 1,
                tick: v.tick,
                elapsed_ns: Some(v.hud.elapsed_ns),
                speed: 174_500,
                jumps: v.hud.jumps,
                strafes: v.hud.strafes,
                sync: v.hud.sync,
                wr_ns: card.wr_ns,
                pr_ns: Some(53_086_000_000),
                launch_rank: Some((14, 902)),
                rank: card.rank,
                rank_gain: card.rank_gain,
                outcome: card.finish,
                ..Default::default()
            }),
            ..Default::default()
        });
    }
    v.widgets = Default::default();
    v.player.equipment.active = Weapon::Knife;
    let speed = if phase == Phase::Ready {
        if bhop { 250. } else { 0. }
    } else if bhop && preset == Preset::Telemetry {
        532.
    } else if bhop {
        474.
    } else {
        1600.
    };
    v.player.velocity = carve_sim::Vec3::new(
        speed,
        0.,
        if phase == Phase::Running && !bhop {
            -1680.
        } else {
            0.
        },
    );
    v.player.ground = None;
    g.motion.cut(v, &g.physics);
    g.motion.tick(
        v,
        &Step::default(),
        &g.physics,
        g.test_card
            .and_then(|c| c.prespeed_limit)
            .filter(|_| phase == Phase::Ready),
    );
    ui.update(g, Duration::from_secs(1));
    if phase == Phase::Running {
        if bhop {
            super::super::fixtures::widget_bank(g)?;
            ui.update(g, Duration::from_millis(100));
        } else {
            for _ in 0..10 {
                g.view.player.velocity.x += 4.;
                g.motion.tick(&g.view, &Step::default(), &g.physics, None);
                ui.update(g, g.physics.rate.interval());
            }
            g.view.player.equipment.active = Weapon::Scout;
        }
    }
    if tag == "studio" {
        ui.open(g, ClientModal::Studio);
        ui.message("Ready for the next run");
    }
    if tag == "paused" {
        ui.open(g, ClientModal::Lobby);
    }
    if let Some(speed) = tag.strip_prefix("speed-") {
        ui.mode_hud.show_vz = true; // Explicit opt-in alignment specimen.
        g.motion.vh = speed.parse()?;
    }
    g.controls.preview_scores(tag == "peek");
    ui.update(g, Duration::from_millis(120));
    Ok(())
}

#[test]
#[ignore = "Vulkan and local maps, deterministic HUD states"]
fn feel_frames() -> Result<()> {
    let out = PathBuf::from(std::env::var("CARVE_CAPTURE_DIR")?);
    std::fs::create_dir_all(&out)?;
    let gpu = Gpu::new(&Instance::default(), None, true)?;
    let info = gpu.adapter.get_info();
    println!(
        "capture {} {:?} {}",
        info.name, info.backend, info.driver_info
    );
    let initial = Target::new(&gpu, 1920, 1080)?;
    for (map, tags) in [
        (
            "surf_me",
            &[
                "flow",
                "start",
                "peek",
                "finish",
                "paused",
                "speed-0",
                "speed-250",
                "speed-1842",
                "speed-10240",
            ][..],
        ),
        ("surf_4am", &["flow"][..]),
        (
            "bhop_lego2",
            &["flow", "three", "start", "peek", "finish", "studio"][..],
        ),
        ("bhop_monster_jam", &["flow", "three", "cvd"][..]),
    ] {
        let o = outfit("unused", map, true)?;
        let mut p = stage(o.clone(), &gpu, &initial)?;
        assert_eq!(p.game.mode() == Mode::Bhop, map.starts_with("bhop"));
        if map == "bhop_monster_jam" {
            p.eye = Some([-992., 150., 8448., 12., -92.]);
        }
        let base = p.game.view;
        for size in [[1920, 1080], [2560, 1440], [3440, 1440]] {
            let [w, h] = size;
            p.resize(&gpu, size)?;
            let target = Target::new(&gpu, w, h)?;
            for tag in tags {
                assert_eq!(p.game.controls.modal(), ClientModal::Play);
                p.game.view = base;
                p.game.controls.preview_scores(false);
                setup_card(&mut p)?;
                frame(&mut p, tag)?;
                let calls = p.hud.calls.get();
                if *tag == "paused" {
                    assert!(p.paused());
                    let mut menu = Lobby::new(o.clone());
                    menu.overlay(&mut p, crate::options::Page::Home);
                    p.advance_menu(&mut menu);
                    gpu.wait(p.draw(&gpu, &target.color, &target.depth, Some(&mut menu))?)?;
                    // Replacing the presentation model does not release input
                    // ownership. Exercise the native return path between frames.
                    menu.resume(&mut p.ui, &mut p.game);
                } else {
                    gpu.wait(p.frame(&gpu, &target.color, &target.depth)?)?;
                    if *tag == "studio" {
                        assert_eq!(p.game.controls.modal(), ClientModal::Studio);
                        p.ui.open(&mut p.game, ClientModal::Play);
                    }
                }
                assert_eq!(p.game.controls.modal(), ClientModal::Play);
                assert_eq!(p.hud.calls.get() - calls, 1);
                if matches!(*tag, "flow" | "three" | "cvd") {
                    p.hud.check_flow(p.game.mode() == Mode::Bhop)?;
                }
                if tag.starts_with("speed-") {
                    p.hud.check_flow(false)?;
                    p.hud
                        .check_speed(&target.pixels(&gpu)?, p.game.motion.vh, false)?;
                } else if *tag == "paused" {
                    p.hud.check_pause(&target.pixels(&gpu)?)?;
                } else if *tag == "flow" && p.game.mode() == Mode::Bhop {
                    p.hud
                        .check_speed(&target.pixels(&gpu)?, p.game.motion.vh, true)?;
                }
                ensure!(
                    p.world.assets.errors == 0 && !p.world.plan.draws.is_empty(),
                    "scene error"
                );
                gpu.check()?;
                assert_eq!(gpu.errors(), 0);
                let name = format!("{w}x{h}-{map}-{tag}.png");
                target.save(&gpu, &out.join(&name))?;
                let camera = p.camera();
                println!(
                    "capture={name} rate={}t camera={:?} pitch={} yaw={} world_draws={} hud_draws=1 opaque=1 validation={}",
                    p.game.physics.rate.label(),
                    camera.eye,
                    camera.pitch,
                    camera.yaw,
                    p.world.plan.draws.len(),
                    gpu.errors()
                );
            }
        }
    }
    Ok(())
}
