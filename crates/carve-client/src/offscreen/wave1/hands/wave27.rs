//! Render real frame submissions on a local map. Ballots, roster rows and
//! practice checkpoint values are controlled presentation inputs. Pass the
//! CANDIDATE line from the writer receipt test as CARVE_WR_CANDIDATE.
use super::*;
use crate::interface::{ClientModal, HudView, Intent, studio::StudioPreview};
use carve_net::{Ballot, MapTimer, MapTimerKind, NoticeTone, VoteOption, ballot::ActiveVote};
use carve_sim::MoveMode;

fn election(play: &mut Play, extend: bool) -> Result<()> {
    let labels: &[(&str, u16)] = if extend {
        &[("Yes · Reset to 15:00", 3), ("No · Vote next map", 2)]
    } else {
        &[
            ("surf_me", 1),
            ("surf_ace", 2),
            ("surf_quirky", 1),
            ("surf_nuclear", 0),
            ("surf_beginner", 1),
        ]
    };
    let mut options = [VoteOption::default(); 5];
    for (row, &(label, count)) in options.iter_mut().zip(labels) {
        row.label = label.try_into()?;
        row.votes = count;
    }
    let g = &mut play.game;
    let bytes = Ballot {
        world_epoch: g.view.world_epoch,
        election_id: 43,
        active: Some(ActiveVote {
            extend,
            sample_tick: g.view.tick,
            remaining_ticks: 2_000,
            interval_ns: g.physics.rate.interval().subsec_nanos(),
            my_vote: 2,
            count: labels.len() as u8,
            options,
        }),
    }
    .encode()
    .context("encode ballot")?;
    let ballot = Ballot::decode(&bytes).context("decode ballot")?;
    g.test_vote = ballot.project(g.view.tick, g.view.tick, Duration::from_secs(8));
    g.view.hud.map_timer = MapTimer {
        kind: MapTimerKind::Vote,
        seconds: 22,
    };
    Ok(())
}

fn inspect_buttons(p: &mut Play, tag: &str, count: usize) -> Result<()> {
    let [w, h] = p.size;
    let scale = w as f32 / p.hud.logical[0];
    let card = p.ui.frame.scores.context("scoreboard not submitted")?;
    assert_eq!(card.card_buttons().count(), count);
    for (i, [x, y, width, height]) in card.card_buttons().enumerate() {
        let bounds = [x, y, width, height].map(|v| v * scale);
        ensure!(
            x >= 0.
                && y >= 0.
                && (x + width) * scale <= w as f32
                && (y + height) * scale <= h as f32,
            "button outside the viewport"
        );
        let center = [x + width * 0.5, y + height * 0.5];
        let Intent::Command(value) = p.ui.score_click(&mut p.game, p.size, center) else {
            anyhow::bail!("no command at {center:?}");
        };
        let expected = match tag {
            "follow" => "!follow".to_owned(),
            kind => format!("!vote {kind} {} 43", i + 1),
        };
        assert_eq!(value.as_str(), expected);
        println!(
            "HIT {w}x{h} {tag} scale={} pixels={bounds:?} command={expected}",
            p.ui.mode_hud.scale
        );
    }
    Ok(())
}

fn receipt(p: &mut Play) -> Result<()> {
    let message = std::env::var("CARVE_WR_CANDIDATE")?;
    ensure!(
        message.starts_with("WR candidate queued for verification  •  "),
        "unexpected receipt"
    );
    let g = &mut p.game;
    let local = g.fixture_local()?;
    local
        .server
        .session_mut(local.id())
        .context("runner")?
        .runner
        .notice(format_args!("{message}"));
    g.view.hud.phase = Phase::Finished;
    g.view.hud.elapsed_ns = 52_712_330_000;
    g.view.hud.comparison = None;
    g.view.timer_tone = None;
    g.motion.snap(&g.view);
    p.ui.options.calm_commands = false;
    p.ui.update(g, Duration::ZERO);
    assert!(
        p.ui.recent(false)
            .any(|l| l.tone == NoticeTone::Reply && l.as_str() == message)
    );
    println!("WR_RECEIPT {message}");
    Ok(())
}

#[test]
#[ignore = "Vulkan, MAPS, CSS, CARVE_CAPTURE_DIR and CARVE_WR_CANDIDATE"]
fn wave27_gallery() -> Result<()> {
    let (gpu, out) = setup()?;
    let mut o = outfit("w27", "surf_4am", true)?;
    let mut p = stage(o.clone(), &gpu, &Target::new(&gpu, 1920, 1080)?)?;
    let base = p.game.view;
    o.path = None;
    o.page = Page::Maps;
    o.maps_dir = std::env::var("MAPS")?.into();
    let mut lobby = Lobby::new(o);
    for (size, multiplier) in [
        ([1280, 720], 0.85),
        ([1920, 1080], 1.0),
        ([2560, 1440], 1.25),
        ([1024, 576], 1.5),
    ] {
        let f = Frame {
            gpu: &gpu,
            target: Target::new(&gpu, size[0], size[1])?,
            out: out.clone(),
            size,
        };
        p.resize(&gpu, size)?;
        p.ui.open(&mut p.game, ClientModal::Play);
        wave26c::instrument(&mut p, base, "practice")?;
        p.ui.mode_hud.scale = multiplier;
        p.ui.text.log.clear();
        p.game.view.player.mode = MoveMode::Noclip;
        p.game.view.hud.noclip_ignore_triggers = true;
        p.game.motion.snap(&p.game.view);
        p.ui.update(&p.game, Duration::ZERO);
        f.check(&mut p, "noclip", None)?;
        p.game.controls.preview_scores(true);
        p.game.controls.unlock_scores();
        for (stage, choices) in [("extend", 2), ("map", 5), ("follow", 1)] {
            if stage == "follow" {
                p.game.test_vote = None;
                p.game.view.hud.map_timer = MapTimer {
                    kind: MapTimerKind::Overtime,
                    seconds: 98,
                };
            } else {
                election(&mut p, stage == "extend")?;
            }
            p.game.motion.snap(&p.game.view);
            p.ui.update(&p.game, Duration::ZERO);
            f.check(&mut p, stage, None)?;
            inspect_buttons(&mut p, stage, choices)?;
        }
        p.game.controls.preview_scores(false);
        if matches!(size[0], 1280 | 1920) {
            p.game.view.hud.map_timer = MapTimer::default();
            p.ui.open(&mut p.game, ClientModal::Studio);
            p.ui.studio.preview = StudioPreview::Practice;
            f.check(&mut p, "studio", None)?;
            p.ui.open(&mut p.game, ClientModal::Play);
            wave26c::instrument(&mut p, base, "run")?;
            p.ui.text.log.clear();
            receipt(&mut p)?;
            f.check(&mut p, "candidate", None)?;
            p.ui.set_view(HudView::Clean);
            f.check(&mut p, "passive-clean", None)?;
            let mut menu = Hud::menu(&gpu, Target::FORMAT, size)?;
            lobby.open(Page::Maps);
            f.boot(&mut menu, &mut lobby, "lobby")?;
            lobby.open_console(true);
            f.boot(&mut menu, &mut lobby, "console")?;
        }
    }
    gpu.check()
}
