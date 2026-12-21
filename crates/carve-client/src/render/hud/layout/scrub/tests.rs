use super::*;
use crate::interface::scrub::stage_tick;
use crate::{interface::HudView, render::hud::atlas};
use anyhow::Result;
use carve_net::watch::WatchMeta;
use winit::keyboard::KeyCode::*;

fn replay() -> Result<Game> {
    let mut g = Game::local(
        crate::test_level::cinema(carve_db::Sqlite::memory()?)?,
        Default::default(),
    )?;
    g.view.playback = Some(ReplayTimeline {
        tick: 125,
        last: 200,
        quarters: 4,
        cin: true,
    });
    g.controls.route(InputOwner::Watch);
    let mut meta = Box::new(WatchMeta {
        generation: 1,
        focus_epoch: 99,
        last: 200,
        total_ns: 1_998_123_456,
        ..Default::default()
    });
    meta.stage_ticks.extend([32, 100, 174]);
    g.test_meta = Some(meta);
    g.view.hud.stages = 4;
    Ok(g)
}

fn command(s: &str) -> Intent {
    Intent::command(Text::from(s).unwrap())
}

#[test]
fn dock_visibility_dynamic_hit_targets_stages_and_cinematic_tab() -> Result<()> {
    let mut g = replay()?;
    let mut ui = Interface::default();
    let a = atlas::Atlas::new(1., false)?;
    let mut data = Vec::with_capacity(8192);
    for size in [[1280., 720.], [1920., 1080.], [3440., 1440.]] {
        let bar = Bar::new(&g, size);
        assert_eq!(bar.actions.len(), 11);
        assert_eq!(bar.frame[1], size[1] - 96.);
        let mid = [size[0] / 2., size[1] - 76.];
        for view in [HudView::Normal, HudView::Full, HudView::Clean] {
            ui.set_view(view);
            for (scores, rate) in [(false, 0), (false, 4), (true, 0), (true, 8)] {
                g.controls.preview_scores(scores);
                g.view.playback.as_mut().unwrap().quarters = rate;
                let visible = scores || (view != HudView::Clean && rate == 0);
                assert_eq!(Scrub::visible(&g, &ui), visible);
                assert_eq!(
                    Scrub::hit(&g, &ui, size, mid),
                    visible.then_some(Scrub::Tick(100))
                );
                let mut c = Canvas {
                    dropped: &mut 0,
                    halo: true,
                    field: None,
                    data: &mut data,
                    a: &a,
                    size,
                };
                c.data.clear();
                c.dock(&g, &ui);
                assert!(c.halo);
                assert_eq!(!c.data.is_empty(), visible);
                if visible {
                    for &n in &g.watch_meta().unwrap().stage_ticks {
                        let x = bar.track[0] + bar.track[2] * (n as f32 / 200.);
                        assert!(c.data.iter().any(|q| q.rect == [x, mid[1], 2., 10.]));
                    }
                }
                for &(action, [x, y, w, h]) in &bar.actions {
                    let p = [x + w * 0.5, y + h * 0.5];
                    assert_eq!(Scrub::hit(&g, &ui, size, p), visible.then_some(action));
                }
                for modal in [
                    ClientModal::Chat,
                    ClientModal::Console,
                    ClientModal::Studio,
                    ClientModal::Lobby,
                ] {
                    ui.open(&mut g, modal);
                    assert_eq!(Scrub::hit(&g, &ui, size, mid), None);
                }
                ui.open(&mut g, ClientModal::Play);
            }
        }
    }
    for (key, cmd) in [
        (Space, "!seek pause"),
        (ArrowLeft, "!seek back"),
        (ArrowRight, "!seek step"),
        (PageUp, "!seek tick 32"),
        (PageDown, "!seek tick 174"),
        (Home, "!seek tick 0"),
        (End, "!seek tick 200"),
    ] {
        assert_eq!(Scrub::shortcut(&g, key).unwrap().intent(&g), command(cmd));
    }
    for k in [Escape, Backspace, Digit1, Digit2, Digit3, Digit4] {
        assert_eq!(Scrub::shortcut(&g, k), None);
    }
    assert_eq!(Scrub::Practice.press(&mut g, &mut ui), command("!p"));
    assert_eq!(Scrub::Exit.press(&mut g, &mut ui), command("!spec off"));
    for (tick, back, next) in [
        (0, None, Some(32)),
        (32, Some(0), Some(100)),
        (200, Some(100), None),
    ] {
        g.view.playback.as_mut().unwrap().tick = tick;
        assert_eq!(stage_tick(&g, -1), back);
        assert_eq!(stage_tick(&g, 1), next);
    }
    for count in [1, 0, 4] {
        g.view.hud.stages = count;
        if count == 4 {
            g.test_meta.as_mut().unwrap().stage_ticks.clear();
        }
        assert_eq!(Bar::new(&g, [1280., 720.]).actions.len(), 9);
        for k in [PageUp, PageDown] {
            assert_eq!(Scrub::shortcut(&g, k).unwrap().intent(&g), Intent::None);
        }
    }
    let mut setup = carve_plugins::Setup::for_map("bhop_cinema");
    setup.features.practice = false;
    let server = carve_server::Server::configured(
        g.arena.clone(),
        g.physics,
        Box::new(carve_db::Sqlite::memory()?),
        setup,
    )?;
    let mut g = Game::local(carve_server::Local::new(server, "A")?, Default::default())?;
    g.view.playback = Some(ReplayTimeline {
        tick: 0,
        last: 200,
        quarters: 4,
        cin: false,
    });
    assert_eq!(Bar::new(&g, [1280., 720.]).actions.len(), 8);
    assert_eq!(Scrub::Practice.intent(&g), Intent::None);
    Ok(())
}

#[test]
fn seek_drag_coalesces_until_ack_and_retires_on_modal_replacement_or_hidden_release() -> Result<()>
{
    let mut g = replay()?;
    let mut ui = Interface::default();
    let size = [3440., 1440.];
    g.controls.preview_scores(true);
    Scrub::Tick(12).press(&mut g, &mut ui);
    assert!(g.seek_ready());
    for x in 0..5000 {
        Scrub::drag(&g, &mut ui, size, x as f32);
    }
    assert_eq!(ui.seek.unwrap().tick, 200);
    Scrub::flush(&mut g, &mut ui);
    assert!(!g.seek_ready());
    for x in (0..5000).rev() {
        Scrub::drag(&g, &mut ui, size, x as f32);
        Scrub::flush(&mut g, &mut ui);
    }
    assert_eq!(ui.seek.unwrap().tick, 0);
    assert!(ui.seek.unwrap().pending);
    Scrub::release(&mut ui);
    assert!(!ui.seek.unwrap().held);
    // The local ordered queue holds exactly one request. A motion storm
    // cannot consume capacity needed for the next deliberate command.
    for _ in 0..15 {
        assert!(g.enqueue("!p"));
    }
    assert!(!g.enqueue("!p"));
    g.controls.preview_scores(false);
    Scrub::reconcile(&g, &mut ui);
    assert!(ui.seek.is_none());
    g.view.playback.as_mut().unwrap().quarters = 0;
    Scrub::Tick(100).press(&mut g, &mut ui);
    g.test_meta.as_mut().unwrap().generation += 1;
    Scrub::reconcile(&g, &mut ui);
    assert!(ui.seek.is_some());
    g.test_meta.as_mut().unwrap().focus_epoch += 1;
    Scrub::reconcile(&g, &mut ui);
    assert!(ui.seek.is_none());
    Scrub::Tick(70).press(&mut g, &mut ui);
    assert!(ui.seek.is_some());
    ui.open(&mut g, ClientModal::Chat);
    assert!(ui.seek.is_none());
    Ok(())
}

#[test]
fn old_dock_cannot_address_a_new_focus_unpaused_timeline_or_blurred_window() -> Result<()> {
    use crate::render::hud::FrameGeometry;
    let mut g = replay()?;
    let mut ui = Interface::default();
    let size = [1280, 720];
    let point = [640., 644.];
    g.view.playback.as_mut().unwrap().quarters = 0;
    let mut frame = FrameGeometry::new(size, &g, &ui);
    frame.transport = Transport::new(&g, &ui, [1280., 720.]);
    assert_eq!(ui.scrub_hit(&g, size, point), None);
    ui.submitted(&frame, &g, size);
    assert_eq!(ui.scrub_hit(&g, size, point), Some(Scrub::Tick(100)));
    g.view.playback.as_mut().unwrap().quarters = 4;
    assert_eq!(ui.scrub_hit(&g, size, point), None);
    g.view.playback.as_mut().unwrap().quarters = 0;
    g.view.playback.as_mut().unwrap().last += 1;
    assert_eq!(ui.scrub_hit(&g, size, point), None);
    g.view.playback.as_mut().unwrap().last -= 1;
    g.test_meta.as_mut().unwrap().focus_epoch += 1;
    assert_eq!(ui.scrub_hit(&g, size, point), None);
    frame.transport = Transport::new(&g, &ui, [1280., 720.]);
    ui.submitted(&frame, &g, size);
    ui.scrub_hit(&g, size, point)
        .unwrap()
        .press(&mut g, &mut ui);
    assert!(ui.seek.is_some());
    ui.blur(&mut g);
    Scrub::flush(&mut g, &mut ui);
    assert!(ui.seek.is_none() && g.seek_ready());
    assert_eq!(ui.scrub_hit(&g, size, point), None);
    Ok(())
}

#[test]
fn live_switcher_keys_share_the_same_eligibility_as_the_buttons() -> Result<()> {
    let mut g = replay()?;
    let ui = Interface::default();
    let size = [1280., 720.];
    g.view.playback = None;
    g.view.focus = Some(carve_net::SessionId(7));
    let buttons = Switcher::new(size).buttons;
    for scores in [true, false] {
        g.controls.preview_scores(scores);
        for count in [0, 1, 2, 500] {
            g.test_meta.as_mut().unwrap().eligible_live_count = count;
            for (i, key, cmd) in [
                (0, ArrowLeft, "!spec live prev"),
                (1, ArrowRight, "!spec live next"),
            ] {
                let (action, [x, y, w, h]) = buttons[i];
                let key = Scrub::shortcut(&g, key).unwrap();
                assert_eq!(action, key);
                assert_eq!(
                    Scrub::hit(&g, &ui, size, [x + w / 2., y + h / 2.]),
                    scores.then_some(action)
                );
                assert_eq!(
                    key.intent(&g),
                    if count > 1 {
                        command(cmd)
                    } else {
                        Intent::None
                    }
                );
            }
        }
    }
    Ok(())
}

#[test]
fn metadata_lag_cannot_redirect_a_drag_to_an_equal_length_replacement() -> Result<()> {
    let mut g = replay()?;
    let mut ui = Interface::default();
    g.controls.preview_scores(true);
    let meta = g.test_meta.take();
    Scrub::Tick(90).press(&mut g, &mut ui);
    Scrub::flush(&mut g, &mut ui);
    assert!(g.seek_ready());
    g.view.view_epoch += 1;
    g.test_meta = meta;
    Scrub::flush(&mut g, &mut ui);
    assert!(ui.seek.is_none() && g.seek_ready());
    Ok(())
}
