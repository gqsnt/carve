use anyhow::Result;
use carve_bsp::{
    Entities,
    collision::{CollisionBuilder, Level, SOLID},
};
use carve_client::{
    game::Game,
    input::{Bindings, Key},
};
use carve_db::Sqlite;
use carve_server::{Arena, Local, Server};
use carve_sim::{Bounds, Physics, TickRate, Vec3, game::Map};
use std::{sync::Arc, time::Duration};
use winit::keyboard::KeyCode;

fn session(rate: TickRate) -> Result<Game> {
    Game::local(local(rate)?, Bindings::default())
}
fn local(rate: TickRate) -> Result<Local> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-30000.), Vec3::new(30000., 30000., 0.)),
        SOLID,
        0,
    )?;
    let arena=Arc::new(Arena{
        name:"flat".into(),identity:Default::default(),reads:Default::default(),extra_hulls:0,
        map:Map::compile(Level{collision:b.finish(),models:vec![],entities:Entities::parse(
            br#"{ "classname" "worldspawn" } { "classname" "info_player_terrorist" "origin" "0 0 1" "angles" "0 45 0" }"#.to_vec())?})?
    });
    let server = Server::new(
        arena,
        Physics {
            rate,
            ..Physics::BHOP
        },
        Box::new(Sqlite::memory()?),
    )?;
    Local::new(server, "player")
}
#[test]
fn presentation_at_360_and_47_hz_produces_the_same_ticks() -> Result<()> {
    for running in [false, true] {
        for rate in TickRate::ALL {
            let mut a = session(rate)?;
            let mut b = session(rate)?;
            for (fps, game) in [(360, &mut a), (47, &mut b)] {
                game.controls.key(Key::code(KeyCode::KeyW), true);

                let mut last = Duration::ZERO;
                for i in 1..=fps * 6 {
                    if i == if running { fps + 1 } else { 1 } {
                        game.controls.key(Key::code(KeyCode::Space), true);
                    }
                    let d = Duration::from_nanos(i * 1_000_000_000 / fps);
                    game.advance(d - last, false)?;
                    last = d;
                }
                assert_eq!(game.fraction(), 0.);
                assert_eq!(
                    game.ticks as u128,
                    6_000_000_000 / rate.interval().as_nanos()
                );
                if running {
                    assert!(game.view.player.position.x > 500.);
                    assert!((game.view.player.speed() - 260.).abs() < 0.001);
                } else {
                    assert!((game.view.player.speed() - 30.).abs() < 0.0001);
                    let distance = game.view.player.position.truncate().length();
                    assert!((distance - 180.).abs() < 0.003);
                }
                assert_eq!((game.stalls, game.overflows), (0, 0));
            }
            assert_eq!(a.view, b.view);
        }
    }
    Ok(())
}
#[test]
fn restart_cuts_the_camera_while_small_steps_interpolate() -> Result<()> {
    let mut g = session(TickRate::Hundred)?;
    g.controls.key(Key::code(KeyCode::KeyW), true);
    for _ in 0..50 {
        g.advance(Duration::from_millis(10), false)?;
    }
    let eye = g.view.player.eye();
    assert!(eye.x > 45.);
    g.advance(Duration::from_millis(15), false)?;
    let cam = g.camera(1., 90.);
    assert!(
        cam.eye
            .abs_diff_eq(eye.lerp(g.view.player.eye(), 0.5), 0.0001)
    );
    g.controls.motion((80., 0.));
    assert_ne!(g.camera(1., 90.).yaw, g.view.player.yaw);
    assert!(g.enqueue("!r"));
    g.advance(Duration::from_millis(10), false)?;
    assert_eq!(g.camera(1., 90.).eye, g.view.player.eye());
    assert_eq!(g.camera(1., 90.).yaw, 45.);
    let tick = g.ticks;
    g.advance(Duration::from_secs(4), true)?;
    assert_eq!(g.ticks, tick);
    assert_eq!(g.stalls, 0);
    assert_eq!(g.advance(Duration::from_secs(4), false)?, 25);
    assert_eq!(g.stalls, 1);
    Ok(())
}

#[test]
fn live_camera_interpolates_at_360_hz_across_yaw_wrap_and_stops_at_cuts() -> Result<()> {
    use carve_client::game::CameraFeed;
    for rate in TickRate::ALL {
        let mut l = local(rate)?;
        let other = l.server.join("Target", false)?;
        let target = l.server.session_mut(other).unwrap();
        target.runner.player.yaw = 359.;
        let id = target.session;
        l.server.watch(l.id(), id)?;
        let mut g = Game::local(l, Bindings::default())?;
        assert_eq!(g.camera_feed(), CameraFeed::LiveSpectate(id));
        let initial = g.camera(1.6, 90.);
        let pose = g.view.ghosts[0].as_mut().unwrap();
        pose.position.x += 10.;
        pose.yaw = 1.;
        let mut frames = 0;
        let mut prev = initial.eye.x;
        let dt = Duration::from_secs_f64(1. / 360.);
        while g.until_tick() > dt {
            g.advance(dt, false)?;
            let cam = g.camera(1.6, 90.);
            assert!(cam.eye.x > prev && cam.eye.x < initial.eye.x + 10.);
            assert!((359. ..=361.).contains(&cam.yaw));
            prev = cam.eye.x;
            frames += 1;
        }
        assert!(frames >= 2);
        let pose = g.view.ghosts[0].as_mut().unwrap();
        pose.cut = pose.cut.wrapping_add(1);
        assert_eq!(g.camera(1.6, 90.).eye.x, initial.eye.x + 10.);
    }
    Ok(())
}

#[test]
fn practice_tables_bypass_the_paused_input_queue_and_chat_stays_literal() -> Result<()> {
    use carve_plugins::Stance;
    let mut game = session(TickRate::ALL[0])?;
    assert!(game.can_pause());
    assert!(game.network().is_none());
    assert!(game.enqueue("say !p"));
    assert!(game.enqueue("!p"));
    for _ in 2..16 {
        assert!(game.enqueue("say hello"));
    }
    assert!(!game.enqueue("!r"));
    let tick = game.view.tick;
    game.request_table("!wr")?;
    assert!(game.sheet().is_some());
    assert_eq!(game.advance(Duration::from_secs(2), true)?, 0);
    assert_eq!(game.view.tick, tick);
    assert_eq!(game.stance(), Stance::Run);
    game.tick()?;
    assert_eq!(game.stance(), Stance::Run);
    assert!(game.enqueue("!r"));
    game.tick()?;
    assert_eq!(game.stance(), Stance::Practice);
    Ok(())
}

#[test]
fn editor_submission_confirms_a_deep_command_without_holding_enter() -> Result<()> {
    use carve_client::interface::{ClientModal, Confirmation, Intent, Interface, ModalInput};
    use carve_sim::game::Phase;
    use std::time::Instant;

    let mut game = session(TickRate::Hundred)?;
    game.view.hud.phase = Phase::Running;
    game.view.hud.elapsed_ns = 5_000_000_001;
    let mut ui = Interface::default();
    for modal in [ClientModal::Chat, ClientModal::Console] {
        ui.open(&mut game, modal);
        assert_eq!(
            ui.modal().input(true, game.controls.owner, false),
            ModalInput::Text
        );
        for cmd in ["!p", "!n", "!s2"] {
            let time = Instant::now();
            let submit = |ui: &mut Interface, game: &mut Game| {
                ui.text.insert(cmd);
                ui.editor_key(game, KeyCode::Enter, None, false)
            };
            let first = submit(&mut ui, &mut game);
            assert!(matches!(first, Intent::Command(line) if line.as_str() == cmd));
            assert_eq!(
                ui.protection.request(&game, first, None, time),
                Intent::None
            );
            assert_eq!(ui.protection.prompt(time), Some(Confirmation::Repeat));
            assert_eq!(ui.modal(), modal);
            let second = submit(&mut ui, &mut game);
            let later = time + Duration::from_secs(2);
            assert_eq!(ui.protection.request(&game, second, None, later), first);
            assert_eq!(ui.protection.prompt(later), None);
        }
    }
    for line in ["say !p", "say noclip", "say noclip is fun", "say /end"] {
        ui.text.insert(line);
        let action = ui.editor_key(&mut game, KeyCode::Enter, None, false);
        assert!(matches!(action, Intent::Command(text) if text.as_str() == line));
        assert_eq!(
            ui.protection.request(&game, action, None, Instant::now()),
            action
        );
    }
    Ok(())
}
