//! Real local BSPs and production render paths. The review controls the
//! camera, HUD samples and commands. No records are submitted.
use super::*;
use crate::{
    config::Video,
    interface::{HudView, Intent},
};
use carve_sim::game::Delta;

#[test]
#[ignore = "Vulkan, MAPS, CSS, CARVE_RAMP_MAP, CARVE_CAPTURE_DIR"]
fn wave28_gallery() -> Result<()> {
    let (gpu, out) = setup()?;
    let f = Frame {
        gpu: &gpu,
        target: Target::new(&gpu, 1920, 1080)?,
        out,
        size: [1920, 1080],
    };
    {
        let mut p = stage(outfit("w28", "surf_4am", true)?, &gpu, &f.target)?;
        let base = p.game.view;
        for (size, multiplier) in [([1024, 576], 1.5), ([3440, 1440], 0.85)] {
            let frame = Frame {
                target: Target::new(&gpu, size[0], size[1])?,
                out: f.out.clone(),
                size,
                gpu: &gpu,
            };
            splits(&frame, &mut p, base, multiplier)?;
        }
        splits(&f, &mut p, base, 1.)?;
        // Lock the view across all four draws. The fog controller is active.
        p.eye = Some([1180., -3480., 11900., 17., -120.]);
        p.ui.set_view(HudView::Clean);
        for tag in ["base", "bright", "fog", "slope"] {
            let video = Video {
                fullbright: tag == "bright",
                no_fog: tag == "fog",
                slope_tint: tag == "slope",
                ..Default::default()
            };
            p.world.set_video(&video, video.exposure);
            f.check(&mut p, &format!("{tag}-clean"), None)?;
        }
    }
    {
        let map = std::env::var("CARVE_RAMP_MAP").context("private ramp fixture name")?;
        let mut p = stage(outfit("w28", &map, true)?, &gpu, &f.target)?;
        inspector(&mut p, &["!probe", "!showclips", "!showtriggers"])?;
        p.eye = Some([-10480., -11924., 1310., 42., -172.]);
        probe(&f, &mut p, "teleport", "TRIGGER")?;
        p.eye = Some([1534., 150., 2682., 29., 38.]);
        probe(&f, &mut p, "clips", "PLAYERCLIP")?;
        // Keep the toggles armed right up to prepare. No UI update in between.
        p.game.view.hud.phase = Phase::Running;
        p.game.motion.snap(&p.game.view);
        f.check(&mut p, "timed", None)?;
        assert!(!p.actors.visible());
        p.game.view.hud.phase = Phase::Practice;
        assert!(!p.ui.inspection(&p.game).probe);
        p.ui.set_view(HudView::Clean);
        f.check(&mut p, "ramp-clean", None)?;
        let video = Video {
            slope_tint: true,
            ..Default::default()
        };
        p.world.set_video(&video, video.exposure);
        f.check(&mut p, "tint-clean", None)?;
    }
    {
        let mut p = stage(outfit("w28", "surf_kitsune", true)?, &gpu, &f.target)?;
        inspector(&mut p, &["!probe", "!showpush"])?;
        p.eye = Some([-100., -1540., 456., 12., -63.]);
        probe(&f, &mut p, "push", "TRIGGER")?;
    }
    gpu.check()
}

fn splits(f: &Frame<'_>, p: &mut Play, base: carve_net::View, scale: f32) -> Result<()> {
    p.resize(f.gpu, f.size)?;
    wave26c::instrument(p, base, "run")?;
    p.ui.text.log.clear();
    p.ui.zones = true;
    p.game.request_zones()?;
    let hud = &mut p.game.view.hud;
    hud.target_delta_ms = Some(-84);
    hud.target_speed_delta = Some(-126);
    let cmp = hud.comparison.as_mut().context("missing split")?;
    cmp.personal = Some(Delta {
        millis: -84,
        speed: Some(-3460),
    });
    cmp.world = Some(Delta {
        millis: 146,
        speed: Some(15200),
    });
    p.game.motion.snap(&p.game.view);
    p.ui.update(&p.game, Duration::ZERO);
    p.ui.set_view(HudView::Full);
    p.ui.mode_hud.scale = scale;
    f.check(p, "legend", None)?;
    assert!(p.actors.zones > 0);
    if f.size[0] == 1920 {
        p.ui.debug = true;
        f.check(p, "diagnostics", None)?;
        p.ui.debug = false;
    }
    p.ui.zones = false;
    p.ui.set_view(HudView::Normal);
    p.ui.mode_hud.scale = scale;
    f.check(p, "split", None)
}

fn inspector(p: &mut Play, commands: &[&'static str]) -> Result<()> {
    wave26c::instrument(p, p.game.view, "practice")?;
    p.ui.set_view(HudView::Normal);
    p.ui.split_time = Duration::ZERO;
    for &line in commands {
        let Intent::Inspect(cmd) = Intent::typed(line.try_into()?) else {
            anyhow::bail!("inspector parsing {line}")
        };
        p.ui.inspect(&p.game, cmd);
    }
    p.ui.text.log.clear();
    p.ui.update(&p.game, Duration::ZERO);
    Ok(())
}

fn probe(f: &Frame<'_>, p: &mut Play, tag: &str, contents: &str) -> Result<()> {
    f.check(p, tag, None)?;
    let hit = p.ui.inspection(&p.game).hit.context("no probe hit")?;
    assert_eq!(hit.contents, contents);
    assert!(p.actors.visible());
    println!("PROBE {tag} {hit:?}");
    Ok(())
}
