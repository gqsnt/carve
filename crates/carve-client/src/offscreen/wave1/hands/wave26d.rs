//! Native frame preparation and readback with a disposable issuer, controlled
//! HUD speeds and one comparison avatar at measured camera distances.
use super::*;
use crate::{interface::HudView, lobby::Action};
use carve_sim::Vec3;

fn accounts(f: &Frame<'_>) -> Result<()> {
    let mut hud = Hud::menu(f.gpu, Target::FORMAT, f.size)?;
    Lobby::capture_login(|m, state| {
        m.open(Page::Home);
        assert!(m.resolving());
        assert!(f.ink_menu(&mut hud, m, &format!("hubs-{state}"))? >= 4.5);
        assert!(m.hits.iter().any(|h| h.action == Action::Steam));
        if state == "guest" {
            m.open(Page::Connect);
            m.insert("surf-eu.carve-rs.dev:27025");
            assert!(m.resolving());
            assert!(f.ink_menu(&mut hud, m, "direct-hostname")? >= 4.5);
        }
        m.action(Action::Section(Section::Game));
        assert!(f.ink_menu(&mut hud, m, &format!("settings-{state}"))? >= 4.5);
        assert!(m.hits.iter().any(|h| h.action == Action::Steam));
        Ok(())
    })
}

fn fade(f: &Frame<'_>, p: &mut Play) -> Result<()> {
    p.ui.set_view(HudView::Clean);
    p.game.view.ghosts = [None; 2];
    f.check(p, "no-ghost-clean", None)?;
    let base = f.target.pixels(f.gpu)?;
    let cam = p.camera();
    let mut pixels = [0; 5];
    for (i, distance) in [120., 150., 225., 300., 330.].into_iter().enumerate() {
        let center = cam.eye + cam.axes().0 * distance;
        p.game.view.ghosts[0] = Some(carve_net::Avatar {
            position: center - Vec3::Z * 36.,
            pitch: 0.,
            yaw: cam.yaw + 145.,
            grounded: true,
            ducked: false,
            cut: i as u8,
        });
        f.check(p, &format!("ghost-{distance}-clean"), None)?;
        assert_eq!(p.actors.ghost_count, 1);
        assert_eq!(p.actors.ghost_draws(), 1);
        pixels[i] = f
            .target
            .pixels(f.gpu)?
            .as_chunks::<4>()
            .0
            .iter()
            .zip(base.as_chunks::<4>().0)
            .filter(|(a, b)| a != b)
            .count();
        println!(
            "FADE center={distance} changed_pixels={} normalized={:.1}",
            pixels[i],
            pixels[i] as f32 * distance * distance
        );
    }
    assert_eq!(pixels[0], 0);
    // Distances are to the body center. Far-side fragments can extend past
    // 150 even at the inner cutoff. Compare projected areas at each distance.
    assert!(pixels[1] * 10 < pixels[2] && pixels[3] > 0 && pixels[4] > 0);
    let half = pixels[2] * 225 * 225;
    let full = pixels[3] * 300 * 300;
    assert!((full / 3..full * 2 / 3).contains(&half));
    p.game.view.ghosts = [None; 2];
    Ok(())
}

#[test]
#[ignore = "Vulkan and installed surf_4am, Steam loopback and controlled visual comparisons"]
fn wave26d_gallery() -> Result<()> {
    let (gpu, out) = setup()?;
    let mut play = stage(
        outfit("wave26d", "surf_4am", true)?,
        &gpu,
        &Target::new(&gpu, 1920, 1080)?,
    )?;
    feel::setup_card(&mut play)?;
    for size in [[1280, 720], [1920, 1080]] {
        let f = Frame {
            gpu: &gpu,
            target: Target::new(&gpu, size[0], size[1])?,
            out: out.clone(),
            size,
        };
        accounts(&f)?;
        play.resize(&gpu, size)?;
        feel::frame(&mut play, "flow")?;
        play.ui.set_view(HudView::Normal);
        play.ui.text.log.clear();
        play.ui.debug = true;
        play.ui.zones = true;
        f.check(&mut play, "zones-debug", None)?;
        play.ui.debug = false;
        f.check(&mut play, "zones", None)?;
        play.ui.zones = false;
        for speed in [287, 1468, 12345] {
            play.game.motion.vh = speed;
            f.check(&mut play, &format!("speed-{speed}"), None)?;
        }
        fade(&f, &mut play)?;
    }
    gpu.check()
}
