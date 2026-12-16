//! Four deterministic UI captures on the owner's read-only maps. The records
//! and three illustrative volumes are isolated in an in-memory local server.
use super::*;
use anyhow::Context;
use carve_sim::{Vec3, buttons::*};
use std::path::PathBuf;

fn records(play: &mut Play) -> Result<()> {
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
    let m = play.game.menu().context("missing records")?;
    assert_eq!((m.page, m.pages, m.rows.len()), (1, 2, 5));
    play.game.select(8)?;
    assert_eq!(play.game.menu().context("page two")?.page, 2);
    play.game.select(7)?;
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
pub(super) fn trainer(play: &mut Play) -> Result<()> {
    let game = &mut play.game;
    let l = game.fixture_local()?;
    l.server.command(l.id(), "!strafetrainer on")?;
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
    assert!(game.widgets().0.iter().all(Option::is_some));
    let values = game.view.widgets.0;
    println!("movement widgets {values:?}");
    assert!(values[0][0] > 0 && values[1][1] > 0);
    Ok(())
}

#[test]
#[ignore = "requires local Steam maps and a headless GPU"]
fn four_hud_frames() -> Result<()> {
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../artifacts/v02/p5/renders");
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
        let mut play = settle(o.clone(), &gpu, &mut None, Instant::now(), None)?;
        match tag {
            "bhop" => trainer(&mut play)?,
            "records" => records(&mut play)?,
            "rules" => volumes(&mut play)?,
            _ => {}
        }
        play.draw(&gpu, &target.color, &target.depth, None)?;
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
