//! Phase 2 receipts. Map and renderer are real. Times, records, sessions,
//! loading progress and air totals are controlled presentation inputs.
use super::*;
use crate::{
    config::{Ssj, Trigger},
    interface::{
        ClientModal, HudView,
        studio::{Region, StudioPreview},
    },
    link::Link,
    loading::{LoadFailure, LoadScope, Phase as LoadPhase, Progress},
    lobby::{Action, Confirm},
    options::MapIssue,
};
use carve_net::{
    SessionId, TimerTone, View,
    browse::{Place, Status},
    results::{Completion, RunStatus},
    tools::{Checkpoint, Tools},
    watch::{Selector, WatchMeta},
};
use carve_plugins::detect::AirTotals;
use carve_sim::{Mode, MoveMode, Style, Weapon, buttons::*};

fn reports(p: &mut Play) -> Result<()> {
    use crate::game::sample_ssj;
    let settings = Ssj {
        trigger: Trigger::Every,
        ..Default::default()
    };
    let meta = p.game.watch_meta();
    for (n, speed, last, gain, gaining) in [
        (4, 735., 714., 67., 49),
        (5, 768., 735., 78., 56),
        (6, 842., 768., 88., 63),
    ] {
        let totals = AirTotals {
            speed: last,
            z: 0.,
            peak: 56.,
            gain,
            cap: 100.,
            air: 67,
            gaining,
            strafes: 4,
        };
        let line =
            sample_ssj(settings, meta, Some(n), speed, Some(totals)).context("SSJ report")?;
        assert!(line.colors.iter().filter(|(a, b, _)| b > a).count() >= 4);
        p.ui.text.log.push_back(line);
    }
    Ok(())
}

fn systems(f: &Frame<'_>, p: &mut Play, mut o: Options) -> Result<()> {
    o.path = None;
    o.maps_dir = std::env::var("MAPS")?.into();
    let mut m = Lobby::new(o);
    m.open(Page::Home);
    let mut hud = Hud::menu(f.gpu, Target::FORMAT, f.size)?;
    let mut minimum = 21_f64;
    let mut dialog = |m: &mut Lobby, tag: &str| -> Result<()> {
        minimum = minimum.min(f.ink_menu(&mut hud, m, tag)?);
        Ok(())
    };
    m.loading(LoadScope::ColdConnect, "surf_4am".into());
    let now = Instant::now();
    for (dt, n) in [(0, 91_400_000), (1, 103_800_000)] {
        m.progress(
            Progress {
                phase: LoadPhase::Downloading,
                done_bytes: n,
                total_bytes: 158_000_000,
                network_bytes: n,
            },
            false,
            now + Duration::from_secs(dt),
        );
    }
    dialog(&mut m, "dialog-loading")?;
    for mismatch in [false, true] {
        let issue = MapIssue {
            map: "surf_4am".into(),
            expected: "ae891cb0ee51fcd2070912d8eaaf09c0".repeat(2),
            supplement: mismatch.then(|| "9474c5ab37e21403814be12473e0b29d".repeat(2)),
            searched: vec![
                "cstrike/maps/surf_4am.bsp".into(),
                "cstrike/download/maps/surf_4am.bsp".into(),
                "maps/surf_4am.bsp".into(),
            ],
            mismatch,
        };
        m.load_error(issue.into());
        if mismatch {
            m.action(Action::Details);
        }
        dialog(
            &mut m,
            if mismatch {
                "dialog-mismatch-details"
            } else {
                "dialog-missing"
            },
        )?;
    }
    // A maximum-length wire stem and long search paths must wrap without
    // pushing the controls or the digest past the edge of the glass.
    m.load_error(
        MapIssue {
            map: "surf_long_trial_".repeat(12),
            expected: "ae891cb0ee51fcd2070912d8eaaf09c0".repeat(2),
            supplement: None,
            searched: (1..=12)
                .map(|i| {
                    format!(
                        "library-{i}/download/maps/{}.bsp",
                        "surf_long_trial_".repeat(12)
                    )
                })
                .collect(),
            mismatch: false,
        }
        .into(),
    );
    m.action(Action::Details);
    dialog(&mut m, "dialog-paths")?;
    m.scroll(-100.);
    dialog(&mut m, "dialog-paths-scrolled")?;
    m.set_dialog(None);
    let invite = Link::parse("carve://v1/watch/192.0.2.41:27015/1")?;
    m.invitation(invite, false);
    dialog(&mut m, "dialog-invite-unknown")?;
    m.failure(LoadFailure::Unreachable);
    dialog(&mut m, "dialog-unreachable")?;
    m.failure(LoadFailure::Banned(
        "This account has been suspended by the Hub operator.".into(),
    ));
    dialog(&mut m, "dialog-banned")?;
    m.set_dialog(None);

    m.overlay(p, Page::Home);
    m.live.current_hub = true;
    m.live.status = Some(Status {
        is_vip: true,
        place: Place::Solo,
    });
    m.options
        .profile
        .data
        .favorites
        .push(crate::config::Endpoint {
            address: ([192, 0, 2, 41], 27015).into(),
            name: "Carve Surf".into(),
        });
    m.invitation(invite, true);
    minimum = minimum.min(f.ink(p, "dialog-invite-solo", Some(&mut m))?);
    m.confirm(Confirm::Checkpoints);
    minimum = minimum.min(f.ink(p, "dialog-confirm", Some(&mut m))?);
    m.loading(LoadScope::Transfer, "surf_4am".into());
    m.progress(
        Progress {
            phase: LoadPhase::Joining,
            ..Default::default()
        },
        true,
        now,
    );
    minimum = minimum.min(f.ink(p, "dialog-entering", Some(&mut m))?);
    m.set_dialog(None);
    p.ui.open(&mut p.game, ClientModal::Play);
    println!("SYSTEMS {:?} minimum={minimum:.4} missing=0", f.size);
    ensure!(minimum >= 4.5, "system text contrast {minimum}");
    Ok(())
}

pub(super) fn instrument(p: &mut Play, base: View, kind: &str) -> Result<()> {
    let surf = p.game.mode() == Mode::Surf;
    p.game.test_meta = None;
    p.game.test_tools = None;
    p.game.controls.preview_scores(false);
    p.game.view = base;
    feel::setup_card(p)?;
    if matches!(kind, "live" | "replay") {
        let live = kind == "live";
        observe(p, base, surf, live)?;
        let g = &mut p.game;
        let mut meta = WatchMeta {
            generation: 1,
            focus_epoch: 3,
            world_epoch: base.world_epoch,
            view_epoch: base.view_epoch,
            selector: if live {
                Selector::Live(SessionId(20))
            } else {
                Selector::Wr
            },
            holder_name: "Marin".try_into()?,
            eligible_live_count: if live { 5 } else { 0 },
            ping_ms: live.then_some(22),
            pr_ns: live.then_some(65_880_000_000),
            ..Default::default()
        };
        if let Some(t) = g.view.playback.as_mut() {
            t.quarters = 4;
            t.tick = if surf { 3514 } else { 5271 };
            meta.last = t.last;
            meta.total_ns = u64::from(t.last) * u64::from(g.physics.rate.interval().subsec_nanos());
            if surf {
                meta.stage_ticks
                    .extend([1340, 2810, 4250, 5630, 6340, 7390]);
            }
        }
        g.test_meta = Some(Box::new(meta));
        if let Some(row) = &mut g.test_scores.as_mut().context("score page")?.slots[0] {
            row.phase = Phase::Running;
            row.elapsed_ms = (g.view.hud.elapsed_ns / 1_000_000) as u32;
        }
    } else {
        feel::frame(p, "flow")?;
        let g = &mut p.game;
        g.test_widgets = None;
        g.view.widgets = Default::default();
        if kind == "practice" {
            let s = &mut g.view.hud;
            s.phase = Phase::Practice;
            s.saved = 5;
            s.selection = 3;
            let mut tools = Tools {
                selected: 3,
                ..Default::default()
            };
            for i in 1..=5 {
                tools.checkpoints.push(Checkpoint {
                    stage: if surf { i } else { 0 },
                    speed: 481 + u32::from(i) * 184,
                    elapsed_ns: u64::from(i) * 11_256_000_000,
                });
            }
            g.test_tools = Some(tools);
            g.test_status = Some(RunStatus {
                practice_clocked: true,
                clocked_saves: 31,
                ..Default::default()
            });
        }
        g.view.player.equipment.active = Weapon::Scout;
        g.view.player.yaw += g.physics.rate.dt() * 110.;
        g.view.player.old_buttons = LEFT | JUMP;
        g.last_input.buttons = LEFT;
        g.motion
            .tick(&g.view, &carve_sim::game::Step::default(), &g.physics, None);
    }
    p.game.motion.snap(&p.game.view);
    p.ui.update(&p.game, Duration::from_millis(50));
    p.ui.split_time = Duration::from_millis(750);
    if !surf {
        reports(p)?;
    } else if kind != "replay" {
        p.ui.options.calm_chat = false;
        p.ui.tagged(
            &format!("Cedar{}Nice ramp entry.", carve_net::chat::SEPARATOR),
            carve_net::chat::Span {
                author: SessionId(22),
                channel: carve_net::chat::WORLD,
                name_len: 5,
            },
        );
    }
    Ok(())
}

fn result(p: &mut Play, kind: &str) -> Result<()> {
    let g = &mut p.game;
    let practice = matches!(kind, "practice" | "noclip");
    let timed = kind != "noclip";
    g.view.tick = g.view.tick.wrapping_add(1);
    g.view.hud.phase = if practice {
        Phase::Practice
    } else {
        Phase::Finished
    };
    if !timed {
        g.view.player.mode = MoveMode::Noclip;
        g.view.hud.elapsed_ns = 0;
    }
    let outcome = match kind {
        "wr" => Some(TimerTone::WorldRecord),
        "pr" | "first" => Some(TimerTone::PersonalBest),
        "regular" => Some(TimerTone::Finish),
        _ => None,
    };
    let rank = match kind {
        "wr" => Some((1, 902)),
        "pr" => Some((9, 902)),
        "first" => Some((54, 902)),
        _ => None,
    };
    let prior = kind != "first";
    let c = Completion {
        serial: 2,
        tick: g.view.tick,
        practice,
        elapsed_ns: timed.then_some(52_712_330_000),
        speed: 174_500,
        jumps: 142,
        strafes: 377,
        sync: 9140,
        wr_ns: Some(if kind == "wr" {
            52_993_000_000
        } else {
            52_566_000_000
        }),
        pr_ns: prior.then_some(if kind == "regular" {
            52_639_000_000
        } else {
            53_086_000_000
        }),
        launch_rank: (!practice && prior).then_some((57, 901)),
        rank,
        rank_gain: rank.filter(|_| prior).map(|(n, _)| 57 - n as i32),
        outcome,
        track: u16::from(kind == "first"),
        stage: if kind == "wr" { 3 } else { 0 },
        style: if kind == "pr" {
            Style::Scroll
        } else {
            Style::Normal
        },
    };
    g.test_status = Some(RunStatus {
        practice_clocked: practice && timed,
        clocked_saves: 31,
        completion: Some(c),
        in_end: true,
        ..Default::default()
    });
    g.motion.snap(&g.view);
    p.ui.update(g, Duration::ZERO);
    ensure!(
        p.ui.finish.centered(false).is_some(),
        "missing {kind} receipt"
    );
    Ok(())
}
fn modes(f: &Frame<'_>, p: &mut Play, o: &Options, base: View, mode: &str) -> Result<()> {
    for kind in ["run", "practice", "live", "replay"] {
        instrument(p, base, kind)?;
        for (view, name) in [
            (HudView::Normal, "normal"),
            (HudView::Full, "full"),
            (HudView::Clean, "clean"),
        ] {
            p.ui.set_view(view);
            p.ui.debug = view == HudView::Clean;
            p.ui.zones = view == HudView::Clean;
            if view == HudView::Clean
                && let Some(t) = &mut p.game.view.playback
            {
                t.quarters = 0;
            }
            f.check(p, &format!("{mode}-{kind}-{name}"), None)?;
        }
        p.ui.set_view(HudView::Normal);
        p.ui.debug = false;
        p.ui.zones = false;
        let watch = matches!(kind, "live" | "replay");
        if kind == "replay" {
            p.game.motion.snap(&p.game.view);
            p.ui.update(&p.game, Duration::ZERO);
            f.check(p, &format!("{mode}-replay-paused"), None)?;
            p.game.view.playback.as_mut().unwrap().quarters = 4;
            p.game.motion.snap(&p.game.view);
        }
        let practice = kind == "practice";
        if practice {
            result(p, "practice")?;
        }
        p.game.controls.preview_scores(true);
        let mut board = None;
        for (view, tag) in [
            (HudView::Clean, "clean-tab"),
            (HudView::Full, "full-tab"),
            (HudView::Normal, "tab"),
        ] {
            p.ui.set_view(view);
            f.check(p, &format!("{mode}-{kind}-{tag}"), None)?;
            p.hud
                .check_scoreboard(if practice { 3 } else { 1 }, watch)?;
            let bytes = p.hud.tab_layers(
                board.as_deref(),
                mode == "surf",
                watch,
                view == HudView::Full,
            )?;
            if view == HudView::Clean {
                board = Some(bytes.to_vec());
            }
        }
        p.game.controls.preview_scores(false);
        if kind == "run" && mode == "bhop" {
            p.ui.open(&mut p.game, ClientModal::Chat);
            f.check(p, "ssj-chat", None)?;
            let mut menu = Lobby::new(o.clone());
            menu.options.profile.data.ssj.trigger = Trigger::Every;
            menu.overlay(p, Page::Ssj);
            f.check(p, "ssj-tool", Some(&mut menu))?;
            p.ui.open(&mut p.game, ClientModal::Play);
        }
        if matches!(kind, "practice" | "replay") {
            p.ui.edit_hud();
            p.ui.studio.preview = if watch {
                StudioPreview::Replay
            } else {
                StudioPreview::Practice
            };
            p.ui.mode_hud = p.ui.mode_hud.full(p.game.mode(), watch);
            let target = &f.target;
            f.gpu
                .wait(p.draw(f.gpu, &target.color, &target.depth, None)?)?;
            let [x, y, w, h] = p.ui.frame.boxes[Region::Speed as usize];
            let at = [x + w * 0.5, y + h * 0.5];
            p.ui.studio
                .press(&p.ui.frame.boxes, p.ui.mode_hud.layout, at);
            p.ui.studio_drag(p.hud.logical, [at[0] + 7., at[1]]);
            assert!(p.ui.studio.snapped);
            f.check(p, &format!("{mode}-{kind}-studio"), None)?;
            p.ui.close_studio(false);
        }
    }
    Ok(())
}

#[test]
#[ignore = "Vulkan and installed maps, detached surfaces and Phase 2b HUD matrix"]
fn wave26c_gallery() -> Result<()> {
    let (gpu, out) = setup()?;
    let initial = Target::new(&gpu, 1920, 1080)?;
    for (mode, map) in [("surf", "surf_4am"), ("bhop", "bhop_lego2")] {
        let o = outfit("wave26c", map, true)?;
        let mut p = stage(o.clone(), &gpu, &initial)?;
        directory(&mut p)?;
        let base = p.game.view;
        for size in [[1280, 720], [1920, 1080]] {
            let frame = Frame {
                gpu: &gpu,
                target: Target::new(&gpu, size[0], size[1])?,
                out: out.clone(),
                size,
            };
            p.resize(&gpu, size)?;
            if mode == "surf" {
                instrument(&mut p, base, "run")?;
                systems(&frame, &mut p, o.clone())?;
            }
            modes(&frame, &mut p, &o, base, mode)?;
            for kind in ["wr", "pr", "first", "regular", "practice", "noclip"] {
                instrument(
                    &mut p,
                    base,
                    if matches!(kind, "practice" | "noclip") {
                        "practice"
                    } else {
                        "run"
                    },
                )?;
                result(&mut p, kind)?;
                frame.check(&mut p, &format!("{mode}-finish-{kind}"), None)?;
                p.hud.check_finish(kind)?;
            }
        }
        gpu.check()?;
    }
    Ok(())
}

#[test]
#[ignore = "Vulkan and installed surf_4am, passive resize and explicit Clean surfaces"]
fn clean_interactions() -> Result<()> {
    use crate::interface::{Confirmation, Intent};
    use carve_sim::Vec3;
    let (gpu, out) = setup()?;
    let frame = |[w, h]: [u32; 2]| -> Result<Frame<'_>> {
        Ok(Frame {
            gpu: &gpu,
            target: Target::new(&gpu, w, h)?,
            size: [w, h],
            out: out.clone(),
        })
    };
    let wide = frame([1920, 1080])?;
    let small = frame([1280, 720])?;
    let mut p = stage(outfit("clean", "surf_4am", true)?, &gpu, &wide.target)?;
    let base = p.game.view;
    instrument(&mut p, base, "run")?;
    p.ui.zones = true;
    p.ui.debug = true;
    assert!(p.ui.zones_visible());
    p.ui.set_view(HudView::Clean);
    assert!(!p.ui.zones_visible());
    let logical = p.hud.logical;
    p.resize(&gpu, small.size)?;
    small.check(&mut p, "deferred-clean", None)?;
    assert_eq!(p.hud.logical, logical);
    let at = Instant::now();
    let request = Intent::command("!spec wr".try_into()?);
    assert_eq!(p.game.request(request, None, at), Intent::None);
    assert_eq!(p.game.controls.confirmation(at), Some(Confirmation::Repeat));
    small.check(&mut p, "clean-repeat", None)?;
    assert_ne!(p.hud.logical, logical);
    p.game.controls.cancel_confirmation();
    p.resize(&gpu, wide.size)?;
    wide.check(&mut p, "editor-before-clean", None)?;
    assert_ne!(p.hud.logical, logical);
    let parts = p.actors.solid_parts();
    let camera = p.game.camera(1., 90.);
    let center = camera.eye + camera.axes().0 * 196.;
    let player = p.game.view.player;
    assert!(p.ui.edit_zone(&mut p.game, "!zone new start"));
    for (sign, line) in [(-1., "!zone p1 feet"), (1., "!zone p2 feet")] {
        p.game.view.player.position = center + Vec3::splat(sign * 48.);
        assert!(p.ui.edit_zone(&mut p.game, line));
    }
    p.game.view.player = player;
    assert!(p.ui.zone.locked());
    wide.check(&mut p, "clean-editor", None)?;
    assert_eq!(p.hud.logical, logical);
    assert!(p.actors.solid_parts() >= parts + 12);
    assert!(p.ui.edit_zone(&mut p.game, "!zone cancel"));
    wide.check(&mut p, "editor-after-clean", None)?;
    assert_eq!(p.actors.solid_parts(), parts);
    gpu.check()
}
