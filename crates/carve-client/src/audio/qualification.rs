//! Count actual queued cues before they can mask each other in a mix, and
//! inspect the exact 48 kHz mono samples that feed the stereo callback.
use super::*;
use crate::volume::MovementPreset;
use mixer::{BLOCK, RATE};
use std::time::{Duration, Instant};

fn peak(pcm: &[i16]) -> f64 {
    f64::from(pcm.iter().map(|s| s.unsigned_abs()).max().unwrap()) / 32767.
}

// Parseval, subtracting both halves of the DFT at or below 2 kHz.
// Use a recurrence so this independent measurement needs no FFT library.
fn above_2khz_db(samples: &[i16]) -> f64 {
    let n = samples.len() as f64;
    let total = n * samples.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>();
    let mut low = samples.iter().map(|&x| f64::from(x)).sum::<f64>().powi(2);
    for k in 1..=samples.len() * 2000 / RATE as usize {
        let c = 2. * (std::f64::consts::TAU * k as f64 / n).cos();
        let (mut a, mut b) = (0., 0.);
        for &x in samples {
            (a, b) = (f64::from(x) + c * a - b, a);
        }
        low += 2. * (a * a + b * b - c * a * b);
    }
    assert!(total > low);
    10. * ((total - low) / total).log10()
}

pub(super) fn movement_pcm(bank: &effects::Bank, installed: bool) {
    println!("installed={installed} mono_pcm_bytes={}", bank.bytes());
    for sound in [Sound::Hop, Sound::Land] {
        assert_eq!(bank.installed(sound).is_some(), installed);
        for v in 0..4 {
            let pcm = bank.pcm(bank.slot(sound, v).unwrap());
            let next = bank.pcm(bank.slot(sound, v + 1).unwrap());
            assert!(pcm != next);
            let db = 20. * peak(pcm).log10();
            assert_eq!(pcm[0], 0);
            assert_eq!(pcm[pcm.len() - 1], 0);
            if sound == Sound::Hop {
                assert_eq!(pcm.len(), 58 * 48);
                let tail = 20. * (peak(&pcm[35 * 48..]) / peak(pcm)).log10();
                println!("hop variant={v} peak_dbfs={db:.4} after_35_ms_db={tail:.4}");
                assert!(tail <= -18.);
                assert!((db + 17.).abs() <= 0.25);
            } else {
                assert_eq!(pcm.len(), if installed { 150 } else { 165 } * 48);
                let high = above_2khz_db(pcm);
                println!("land variant={v} peak_dbfs={db:.4} above_2khz_db={high:.4}");
                assert!(high <= -24.);
                assert!((db + 12.).abs() <= 0.25);
            }
        }
    }
}

#[test]
fn prepared_pcm_peaks_and_spectral_bounds() {
    use TimerTone::*;
    let bank = effects::Bank::prepare(None);
    movement_pcm(&bank, false);
    assert_eq!(
        bank.pcm(bank.slot(Sound::Teleport, 0).unwrap()).len(),
        110 * 48
    );
    for (sound, expected) in [
        (Sound::Timer(Start), -23.),
        (Sound::Timer(SplitFaster), -18.),
        (Sound::Timer(SplitSlower), -20.),
        (Sound::Timer(Split), -20.),
        (Sound::Timer(Finish), -15.),
        (Sound::Timer(PersonalBest), -13.),
        (Sound::Timer(WorldRecord), -12.),
        (Sound::Save, -21.),
        (Sound::Load, -22.),
        (Sound::Rewind, -29.),
    ] {
        let pcm = bank.pcm(bank.slot(sound, 0).unwrap());
        let db = 20. * peak(pcm).log10();
        println!("{sound:?} peak_dbfs={db:.4} frames={}", pcm.len());
        assert!((db - expected).abs() <= 0.25);
        assert_eq!(pcm[0], 0);
        assert_eq!(pcm[pcm.len() - 1], 0);
    }
}

use anyhow::{Context, Result};
use carve_sim::{Bounds, Physics, Player, UserCmd, buttons, game::MapState};

fn floor() -> Result<Map> {
    use carve_bsp::collision::{CollisionBuilder, Level, SOLID};
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-128.), Vec3::new(128., 128., 0.)),
        SOLID,
        0,
    )?;
    Map::compile(Level {
        collision: b.finish(),
        entities: carve_bsp::Entities::parse(br#"{"classname" "worldspawn"}"#.to_vec())?,
        models: Vec::new(),
    })
}

#[test]
fn hundred_consecutive_hops_at_each_rate_and_preset() -> Result<()> {
    use MovementPreset::*;
    let map = floor()?;
    for rate in TickRate::ALL {
        let physics = Physics {
            rate,
            ..Physics::BHOP
        };
        for preset in [Subtle, Classic, Minimal] {
            let levels = Volume {
                movement_preset: preset,
                ..Default::default()
            };
            let (mut audio, mut mixer, _) = Audio::channel(rate, levels, Contacts::default());
            let mut view = View::default();
            let mut io = MapState::default();
            view.player.ground = Some(0);
            view.player.position.z = carve_bsp::collision::EPSILON;
            let mut jumps = 0;
            let mut contacts = 0;
            let mut heard = 0;
            let cmd = UserCmd {
                buttons: buttons::JUMP,
                ..Default::default()
            };
            for tick in 1..=rate.ticks(100.) {
                let before = view;
                view.tick = tick;
                let step = map.step(&physics, &mut view.player, &mut io, cmd);
                audio.step(tick, before, view, step, None);
                audio.step(tick, before, view, step, None);
                if step.movement.landed {
                    contacts += 1;
                }
                if step.movement.jumped {
                    jumps += 1;
                    if preset != Minimal {
                        let cue = mixer.take_cue().context("missing immediate hop")?;
                        assert_eq!(cue.sound, Sound::Hop);
                        assert_eq!(cue.gain, if preset == Classic { 1. } else { 0.8 });
                        heard += 1;
                    }
                }
                assert!(mixer.take_cue().is_none(), "unexpected double hit or step");
                if jumps == 100 {
                    break;
                }
            }
            assert_eq!(jumps, 100);
            assert_eq!(contacts, 99);
            assert_eq!(heard, if preset == Minimal { 0 } else { 100 });
            println!(
                "flat rate={} preset={preset:?} takeoffs={jumps} immediate_hops={heard} double_hits=0",
                rate.label()
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "read-only surf_4am BSP, set MAPS"]
fn surf_4am_relative_stages() -> Result<()> {
    let path =
        std::path::PathBuf::from(std::env::var_os("MAPS").context("MAPS")?).join("surf_4am.bsp");
    let arena = carve_server::Arena::open(&path, None)?;
    let map = &arena.map;
    // The six stage brushes translate by +4 on z. The remaining relative
    // teleport has a large negative offset and is not one of these drops.
    let stages = map
        .exits()
        .filter_map(|(id, exit)| {
            let e = map.entities.get(id)?;
            let offset = e.vector("teleportoffset")?;
            (e.class() == "trigger_teleport_relative" && offset.z == 4.).then_some((
                id,
                exit.position - offset,
                exit.position,
            ))
        })
        .collect::<Vec<_>>();
    assert_eq!(stages.len(), 6);
    // Install temporary gates in memory only. A thin gate just below
    // head height registers arrival at the authored destination, then
    // arms the next section as the hull drops out of it.
    use carve_db::{Sqlite, Storage};
    use carve_server::{Local, Server};
    use carve_sim::game::{Gate, Phase, Pose};
    use carve_sim::game::{Zone, ZoneKind};
    let zone = |kind, number, position| Zone {
        kind,
        number,
        track: 0,
        branch: 0,
        brush: 0,
        meta: Default::default(),
        spawn: (kind != ZoneKind::Finish).then_some(Pose {
            position,
            ..Default::default()
        }),
        speed_limit: 0.,
        bounds: Bounds::point(position + Vec3::Z * 56.).expand(Vec3::new(32., 32., 2.)),
    };
    use carve_sim::TraceWorld;
    let courses = carve_plugins::courses::Courses::discover(
        map,
        Physics::SURF,
        &arena.name,
        arena.identity.directory,
        arena.identity.supplement,
        vec![],
    )?;
    let spawn = courses.track(0).context("missing main")?.spawn.position;
    let floor = map.world(&MapState::default()).trace(
        spawn,
        spawn - Vec3::Z * 1024.,
        Physics::SURF.body.hull(false),
        carve_sim::PLAYER_SOLID,
    );
    assert!(floor.hit() && !floor.start_solid && floor.normal.z >= 0.7);
    assert!((spawn.z - floor.end.z - 128.).abs() < 0.125);
    let mut gates = vec![zone(ZoneKind::Start, 0, spawn)];
    for (i, &(_, _, exit)) in stages.iter().enumerate() {
        gates.push(zone(ZoneKind::Stage, i as u16 + 2, exit));
    }
    gates.push(zone(ZoneKind::Finish, 0, spawn + Vec3::X * 512.));
    for rate in TickRate::ALL {
        let physics = Physics {
            rate,
            ..Physics::SURF
        };
        let mut db = Sqlite::memory()?;
        let key = db.map(&arena.name, arena.identity.directory)?;
        db.replace_zones(key, &gates)?;
        let mut link = Local::new(Server::new(arena.clone(), physics, Box::new(db))?, "Runner")?;
        let (mut audio, mut mixer, _) = Audio::channel(
            rate,
            Volume {
                teleport_sound: true,
                ..Default::default()
            },
            Contacts::default(),
        );
        let mut view = link.view()?;
        let mut splits = 0;
        for command in [None, Some("!r")] {
            let mut starts = 0;
            let mut hit = None;
            let mut line = command.map(carve_net::Text::try_from).transpose()?;
            for tick in 1..=rate.ticks(1.) {
                let frame = link.step(UserCmd::default(), line.take())?;
                audio.step(frame.view.tick, view, frame.view, frame.result, None);
                view = frame.view;
                if frame.result.movement.landed {
                    assert!(hit.replace(tick).is_none());
                }
                while let Some(c) = mixer.take_cue() {
                    assert_eq!(c.sound, Sound::Timer(TimerTone::Start));
                    starts += 1;
                }
            }
            let hit = hit.context("missing spawn landing")?;
            assert!(hit > movement::ticks(rate, 260) && hit < movement::ticks(rate, 850));
            assert!(view.player.grounded() && view.hud.phase == Phase::Running);
            assert_eq!(starts, 1);
            println!(
                "surf_4am rate={} case={} spawn_z={} ground_z={} contact_tick={hit} starts={starts} land=0",
                rate.label(),
                command.unwrap_or("spawn"),
                spawn.z,
                view.player.position.z
            );
        }
        for (i, &(id, entry, exit)) in stages.iter().enumerate() {
            // Stage only the approach to each brush. The server owns the
            // teleport, subsequent floor contact, crossings and timer tones.
            link.server
                .session_mut(link.id())
                .context("runner")?
                .runner
                .player = Player {
                position: entry - Vec3::Z * 16.,
                ..Default::default()
            };
            view = link.view()?;
            let mut landed = false;
            for t in 0..=movement::ticks(rate, 900) {
                let prev = view;
                let frame = link.step(UserCmd::default(), None)?;
                let step = frame.result;
                view = frame.view;
                if t == 0 {
                    assert!(step.teleported, "stage {id}");
                    assert_eq!(view.player.position, exit);
                    assert_eq!(view.player.velocity, Vec3::ZERO);
                    assert_eq!(
                        view.hud.comparison.context("split")?.gate,
                        Gate::Stage(i as u16 + 2)
                    );
                    assert_eq!(view.timer_tone, Some((view.tick, TimerTone::Split)));
                } else {
                    assert!(!step.teleported);
                }
                audio.step(view.tick, prev, view, step, None);
                audio.timer(view.timer_tone);
                if t == 0 {
                    assert_eq!(
                        mixer.take_cue().context("split")?.sound,
                        Sound::Timer(TimerTone::Split)
                    );
                    splits += 1;
                }
                assert!(
                    mixer.take_cue().is_none(),
                    "unexpected cue stage {id}, tick {t}"
                );
                if step.movement.landed {
                    let drop = exit.z - view.player.position.z;
                    println!(
                        "surf_4am rate={} trigger={id} landed_at_tick={t} elapsed_ms={:.3} drop={drop:.2}",
                        rate.label(),
                        t as f32 * rate.dt() * 1000.
                    );
                    assert!(!landed && t <= movement::ticks(rate, 260));
                    landed = true;
                }
            }
            assert!(landed, "stage {id}");
        }
        assert_eq!(splits, 6);
        println!(
            "surf_4am rate={} relative_portals=6 split_cues={splits} land=0 whoosh=0",
            rate.label()
        );
    }
    Ok(())
}

#[test]
fn predicted_portal_waits_for_its_authoritative_split_even_across_wrap() {
    let edge = Step {
        teleported: true,
        ..Default::default()
    };
    let view = View {
        tick: u32::MAX - 2,
        ..Default::default()
    };
    for (tone, age, cut, expected) in [
        (
            Some(TimerTone::SplitSlower),
            2,
            false,
            Some(Sound::Timer(TimerTone::SplitSlower)),
        ),
        (None, 0, false, Some(Sound::Teleport)),
        (None, 1, true, None),
        (None, 26, false, None),
    ] {
        let (mut output, mut mixer, _) = Audio::channel(
            TickRate::Hundred,
            Volume {
                teleport_sound: true,
                ..Default::default()
            },
            Contacts::default(),
        );
        output.step(0, view, view, edge, None);
        output.authority(&view, &view, false);
        assert!(mixer.take_cue().is_none());
        let reply = View {
            tick: age,
            timer_tone: tone.map(|t| (0, t)),
            ..view
        };
        output.authority(&view, &reply, cut);
        output.authority(&reply, &reply, false);
        assert_eq!(mixer.take_cue().map(|c| c.sound), expected);
        assert!(mixer.take_cue().is_none());
    }
}

#[test]
fn portal_chain_rearms_both_guards_and_never_masks_a_split() -> Result<()> {
    for rate in TickRate::ALL {
        let hard = movement::ticks(rate, 260);
        let first = movement::ticks(rate, 850);
        for teleport_sound in [false, true] {
            let (mut output, mut mixer, _) = Audio::channel(
                rate,
                Volume {
                    teleport_sound,
                    ..Default::default()
                },
                Contacts::default(),
            );
            let mut view = View::default();
            let step = Step {
                teleported: true,
                ..Default::default()
            };
            for i in 0..6 {
                // All six portals arrive inside the preceding settling window.
                for _ in 1..hard {
                    view.tick += 1;
                    output.step(view.tick, view, view, Step::default(), None);
                }
                let previous = view;
                view.tick += 1;
                let tone = [
                    TimerTone::SplitFaster,
                    TimerTone::SplitSlower,
                    TimerTone::Split,
                ][i % 3];
                view.timer_tone = Some((view.tick, tone));
                output.step(view.tick, previous, view, step, None);
                output.timer(view.timer_tone);
                assert_eq!(
                    mixer.take_cue().context("missing split")?.sound,
                    Sound::Timer(tone)
                );
                assert!(mixer.take_cue().is_none());
            }
            // Consume the one-shot on a late, otherwise audible, floor drop.
            for t in 1..=first + 2 {
                view.tick += 1;
                let drop = if t == first {
                    landed(600.)
                } else {
                    Step::default()
                };
                output.step(view.tick, view, view, drop, None);
                assert!(mixer.take_cue().is_none());
            }
            view.tick += 1;
            output.step(view.tick, view, view, step, None);
            assert_eq!(
                mixer.take_cue().map(|c| c.sound),
                teleport_sound.then_some(Sound::Teleport)
            );
            // Water cancels the one-shot. The hard window still applies.
            for t in 1..=hard + 2 {
                view.tick += 1;
                view.player.water_level = u8::from(t == 1);
                let drop = if t == hard {
                    landed(600.)
                } else {
                    Step::default()
                };
                output.step(view.tick, view, view, drop, None);
                assert!(mixer.take_cue().is_none());
            }
            println!(
                "chain rate={} teleport_sound={teleport_sound} portals=6 splits=6 hard={hard} first={first} false_lands=0",
                rate.label()
            );
        }
    }
    Ok(())
}

fn landed(down: f32) -> Step {
    let mut s = Step::default();
    s.movement.landed = true;
    s.movement.approach = Some(Vec3::NEG_Z * down);
    s
}
fn jumping() -> Step {
    let mut s = Step::default();
    s.movement.jumped = true;
    s
}

#[test]
fn pending_contact_window_velocity_and_footstep_cadence() {
    use movement::{Impact, Movement, ticks};
    for rate in TickRate::ALL {
        let v = View::default();
        let mut ground = v;
        ground.player.ground = Some(0);
        let mut motion = Movement::new(rate);
        let normal = Volume::default();
        let minimal = Volume {
            movement_preset: MovementPreset::Minimal,
            ..normal
        };
        let quiet = Step::default();
        for _ in 0..ticks(rate, 850) {
            assert_eq!(motion.advance(&v, &v, &quiet, normal), None);
        }
        // Every possible accepted jump cancels the landing, including
        // engine branches that set both bits in the same step.
        for delay in 0..=2 {
            for i in 0..=4 {
                let mut step = if i == 0 { landed(540.) } else { quiet };
                step.movement.jumped = i == delay;
                let before = if i == 0 || i > delay { &v } else { &ground };
                let after = if i >= delay { &v } else { &ground };
                let expected = (i == delay).then_some(Impact::Hop(0.8));
                assert_eq!(motion.advance(before, after, &step, normal), expected);
            }
        }
        for (down, levels, expected) in [
            (0., normal, None),
            (179.9, normal, None),
            (180., normal, None),
            (181., normal, Some(0.000_012_225_46)),
            (390., normal, Some(0.36)),
            (600., normal, Some(0.72)),
            (800., normal, Some(0.72)),
            (349.9, minimal, None),
            (350., minimal, Some(0.258_386_8)),
        ] {
            let impact = landed(down);
            assert_eq!(motion.advance(&v, &ground, &impact, levels), None);
            assert_eq!(motion.advance(&ground, &ground, &quiet, levels), None);
            let decision = motion.advance(&ground, &ground, &quiet, levels);
            match (decision, expected) {
                (Some(Impact::Land(g)), Some(want)) => {
                    assert!((g - want).abs() < 0.000001, "{down} {g}")
                }
                (None, None) => (),
                _ => panic!("{down} {decision:?}"),
            }
            assert_eq!(motion.advance(&ground, &ground, &quiet, levels), None);
        }
        let mut probe = landed(20.);
        probe.movement.probe_velocity_z = -390.;
        assert_eq!(motion.advance(&v, &ground, &probe, normal), None);
        assert_eq!(motion.advance(&ground, &ground, &quiet, normal), None);
        assert_eq!(
            motion.advance(&ground, &ground, &quiet, normal),
            Some(Impact::Land(0.36))
        );
        ground.player.velocity.x = 220.;
        let first = ticks(rate, 90);
        let cadence = rate.ticks(0.31);
        for i in 1..=first + 2 * cadence {
            let step = motion.advance(&ground, &ground, &quiet, normal);
            assert_eq!(
                step,
                [first, first + cadence, first + 2 * cadence]
                    .contains(&i)
                    .then_some(Impact::Step)
            );
        }
        println!(
            "rate={} pending=0/1/2 accepted stop_latency_ms={} walk_after={first} cadence={cadence}",
            rate.label(),
            rate.dt() * 2000.
        );
    }
}

#[test]
fn settling_boundaries_and_first_contact_cancellation() {
    use movement::{Impact, Movement, ticks};
    let normal = Volume::default();
    let air = View::default();
    let mut ground = air;
    ground.player.ground = Some(0);
    let mut water = air;
    water.player.water_level = 1;
    let quiet = Step::default();
    let mut ramp = quiet;
    ramp.movement.ramp_touch = true;
    let fall = landed(600.);
    for (rate, hard, first) in [
        (TickRate::Source, 18, 57),
        (TickRate::Hundred, 26, 85),
        (TickRate::OneTwentyEight, 34, 109),
    ] {
        assert_eq!(ticks(rate, 260), hard);
        assert_eq!(ticks(rate, 850), first);
        for (action, pose, cancel) in [
            (jumping(), air, true),
            (quiet, water, true),
            (ramp, air, true),
            (quiet, air, false),
        ] {
            let boundary = if cancel { hard } else { first };
            for at in [boundary, boundary + 1] {
                let mut motion = Movement::new(rate);
                motion.advance(&air, &pose, &action, normal);
                for _ in 2..at {
                    assert_eq!(motion.advance(&air, &air, &quiet, normal), None);
                }
                assert_eq!(motion.advance(&air, &ground, &fall, normal), None);
                assert_eq!(motion.advance(&ground, &ground, &quiet, normal), None);
                assert_eq!(
                    motion.advance(&ground, &ground, &quiet, normal),
                    (at > boundary).then_some(Impact::Land(0.72))
                );
                // A consumed guard cannot suppress another real fall.
                motion.advance(&ground, &air, &quiet, normal);
                motion.advance(&air, &ground, &fall, normal);
                motion.advance(&ground, &ground, &quiet, normal);
                assert_eq!(
                    motion.advance(&ground, &ground, &quiet, normal),
                    Some(Impact::Land(0.72))
                );
            }
        }
    }
}

#[test]
fn elevated_start_restart_restore_and_remote_cut_clear_pending() -> Result<()> {
    use carve_sim::{MoveMode, game::Phase};
    let map = floor()?;
    for rate in TickRate::ALL {
        let physics = Physics {
            rate,
            ..Physics::SURF
        };
        let (mut audio, mut mixer, _) =
            Audio::channel(rate, Volume::default(), Contacts::default());
        let mut view = View::default();
        for case in [
            "spawn",
            "!r",
            "block",
            "death",
            "noclip",
            "epoch",
            "load",
            "adjust.cut",
            "portal",
        ] {
            if case != "spawn" {
                // Register a loud real candidate. A cut at N+1 must
                // invalidate it as well as arming both new windows.
                let old = view;
                view.tick += 1;
                audio.step(view.tick, old, view, landed(600.), None);
                assert!(mixer.take_cue().is_none());
            }
            let mut old = view;
            view.tick += 1;
            view.player = Player {
                position: Vec3::Z * 128.,
                ..Default::default()
            };
            let mut reset = Step::default();
            match case {
                "spawn" => (),
                "!r" => reset.reset_view = true,
                "block" => reset.block_reset = true,
                "death" => reset.died = true,
                "noclip" => old.player.mode = MoveMode::Noclip,
                "epoch" => view.world_epoch += 1,
                "load" => {
                    old.hud.saved = 1;
                    view.hud.saved = 1;
                    view.hud.selection = 1;
                    view.view_epoch += 1;
                    view.hud.phase = Phase::Practice;
                }
                "adjust.cut" => audio.authority(&old, &view, true),
                "portal" => reset.teleported = true,
                _ => unreachable!(),
            }
            audio.step(view.tick, old, view, reset, None);
            if case == "load" {
                assert_eq!(mixer.take_cue().context("load")?.sound, Sound::Load);
            }
            assert!(mixer.take_cue().is_none());
            let mut io = MapState::default();
            let mut hit = None;
            for t in 1..=rate.ticks(1.) {
                old = view;
                view.tick += 1;
                let step = map.step(&physics, &mut view.player, &mut io, UserCmd::default());
                audio.step(view.tick, old, view, step, None);
                if step.movement.landed {
                    assert!(hit.replace(t).is_none());
                }
                assert!(mixer.take_cue().is_none(), "{case} tick {t}");
            }
            let t = hit.context("floor contact")?;
            assert!(t > movement::ticks(rate, 260) && t < movement::ticks(rate, 850));
            println!(
                "elevated_128 rate={} case={case} drop_ticks={t} false_lands=0",
                rate.label()
            );
        }
    }
    Ok(())
}

#[test]
fn each_mute_preserves_the_fader_and_mixes_exact_silence() {
    for ch in Channel::ALL {
        let levels = Volume {
            peers: 75,
            wind: if ch == Channel::Wind { 78 } else { 0 },
            ..Default::default()
        };
        let (mut audio, mut mixer, tx) =
            Audio::channel(TickRate::Hundred, levels, Contacts::default());
        let push = |a: &mut Audio, t| match ch {
            Channel::Wind => a.speed(1600.),
            Channel::Ambient => tx.lock().unwrap().push((0, [0.7; BLOCK])).unwrap(),
            _ => a.emit(
                t,
                0,
                Cue {
                    sound: match ch {
                        Channel::Ui => Sound::Save,
                        Channel::Timer => Sound::Timer(TimerTone::Start),
                        Channel::Weapons => Sound::Fire(Weapon::Glock),
                        _ => Sound::Hop,
                    },
                    gain: 1.,
                    pan: 0.,
                    peer: ch == Channel::Peers,
                },
            ),
        };
        let mut frames = [0.; BLOCK];
        push(&mut audio, 1);
        mixer.render(&mut frames);
        assert!(frames.iter().any(|&v| v != 0.), "{ch:?}");
        let mut v = levels;
        ch.toggle(&mut v);
        assert_eq!(ch.percent(levels), ch.percent(v));
        audio.levels(v);
        push(&mut audio, 2);
        mixer.render(&mut frames);
        assert_eq!(frames, [0.; BLOCK], "{ch:?}");
        ch.toggle(&mut v);
        assert_eq!(v, levels);
        audio.levels(v);
        push(&mut audio, 3);
        mixer.render(&mut frames);
        assert!(frames.iter().any(|&v| v != 0.), "{ch:?}");
        println!(
            "mute={ch:?} silent_samples={BLOCK} slider={} restored",
            ch.percent(v)
        );
    }
}

#[test]
fn faders_release_and_timer_survival_across_cuts() {
    let v = Volume::default();
    let (mut audio, mut mixer, tx) = Audio::channel(TickRate::Hundred, v, Contacts::default());
    tx.lock().unwrap().push((0, [1.; BLOCK])).unwrap();
    audio.levels(Volume { ambient: 0, ..v });
    let mut frames = [0.; BLOCK];
    mixer.render(&mut frames);
    for (i, pair) in frames.as_chunks::<2>().0.iter().enumerate() {
        let expected = 0.25 * 0.65 * (1. - (i + 1) as f32 / 480.).max(0.);
        assert!((pair[0] - expected).abs() < 2e-6);
        assert_eq!(pair[0], pair[1]);
    }
    assert!(frames[958..].iter().all(|&x| x == 0.));
    audio.local(1, 1, Sound::Land, 1.);
    mixer.render(&mut frames);
    audio.cut();
    mixer.render(&mut frames);
    assert!(frames[200..458].iter().any(|&x| x != 0.));
    assert!(frames[478..].iter().all(|&x| x == 0.));
    // A queued, unplayed movement voice can be discarded. The timer
    // stamped before the cut must be bit-identical to the timer alone.
    audio.local(2, 0, Sound::Hop, 1.);
    audio.timer(Some((2, TimerTone::SplitSlower)));
    audio.cut();
    mixer.render(&mut frames);
    let (mut a, mut m, _) = Audio::channel(TickRate::Hundred, v, Contacts::default());
    a.timer(Some((2, TimerTone::SplitSlower)));
    let mut control = [0.; BLOCK];
    m.render(&mut control);
    assert_eq!(frames, control);
    assert!(control.iter().any(|&x| x != 0.));
}

#[test]
fn practice_ticks_require_explicit_rewind_and_preview_is_debounced() {
    use carve_net::Rewind;
    let (mut audio, mut mixer, _) =
        Audio::channel(TickRate::Hundred, Volume::default(), Contacts::default());
    let mut prev = View::default();
    for tick in 1..=31 {
        let mut view = prev;
        view.tick = tick;
        view.hud.rewind.back_deci_s = tick as u16;
        if tick == 10 {
            view.hud.rewind.flags = Rewind::REWINDING;
        }
        let cut = tick == 10;
        audio.authority(&prev, &view, cut);
        audio.authority(&prev, &view, cut);
        audio.authority(&view, &prev, false);
        if matches!(tick, 11 | 19 | 27) {
            assert_eq!(mixer.take_cue().unwrap().sound, Sound::Rewind);
        }
        assert!(mixer.take_cue().is_none());
        prev = view;
    }
    prev.hud.rewind = Default::default();
    let mut current = prev;
    current.tick += 1;
    current.hud.saved = 1;
    audio.authority(&prev, &current, false);
    assert_eq!(mixer.take_cue().unwrap().sound, Sound::Save);
    let t = Instant::now();
    for (ch, sound) in [
        (Channel::Movement, Sound::Hop),
        (Channel::Timer, Sound::Timer(TimerTone::Split)),
        (Channel::Weapons, Sound::Fire(Weapon::Usp)),
    ] {
        for ms in 0..=180 {
            audio.preview(ch, t + Duration::from_millis(ms));
            if ms == 0 || ms == 180 {
                let cue = mixer.take_cue().unwrap();
                assert_eq!(cue.sound, sound);
                assert!(cue.gain > 0. && cue.gain <= 0.4);
            }
            assert!(mixer.take_cue().is_none());
        }
        let mut v = Volume::default();
        ch.toggle(&mut v);
        audio.levels(v);
        audio.preview(ch, t + Duration::from_secs(2));
        assert!(mixer.take_cue().is_none());
    }
}

#[test]
fn null_device_callback_is_allocation_free_under_load() -> Result<()> {
    use std::sync::atomic::AtomicU32;
    let (mut audio, mut mixer, tx) = Audio::channel(
        TickRate::Hundred,
        Volume {
            peers: 80,
            wind: 30,
            ..Default::default()
        },
        Contacts::default(),
    );
    let count = Arc::new(AtomicU32::new(0));
    let allocations = count.clone();
    let invalid = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let bad_sample = invalid.clone();
    audio.speed(1400.);
    for lane in 0..32 {
        audio.emit(
            1,
            lane,
            Cue {
                sound: Sound::Fire(Weapon::Scout),
                gain: 1.,
                pan: 0.,
                peer: lane >= 16,
            },
        );
    }
    audio.timer(Some((1, TimerTone::WorldRecord)));
    tx.lock().unwrap().push((0, [0.6; BLOCK])).unwrap();
    // Includes first access, queue drain, full 20-voice mix, limiter,
    // interrupted voices, and steady-state work on the backend thread.
    let mut out = driver::Output::open(true, move |samples| {
        let stats = allocation_counter::measure(|| mixer.render(samples));
        allocations.fetch_add(stats.count_total as u32, Ordering::Relaxed);
        if samples.iter().any(|s| !s.is_finite() || s.abs() > 1.) {
            bad_sample.store(true, Ordering::Release);
        }
    })?;
    let limit = Instant::now() + Duration::from_secs(2);
    while audio.counters()[1] < 16 && Instant::now() < limit {
        thread::sleep(Duration::from_millis(2));
    }
    out.stop().map_err(|e| anyhow::anyhow!("{e:?}"))?;
    drop(out);
    let [samples, active] = audio.counters();
    assert!(active >= 16);
    assert!(!invalid.load(Ordering::Acquire));
    assert_eq!(count.load(Ordering::Acquire), 0);
    println!(
        "null_device_callback rate={RATE} stereo samples={samples} sounding_callbacks={active} allocations=0"
    );
    Ok(())
}

#[test]
fn settings_apply_preview_to_the_live_device_before_leaving_menu() -> Result<()> {
    use crate::{
        lobby::{Action, Lobby},
        options::{Options, Page},
    };
    let options =
        Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.context("settings")?;
    let mut lobby = Lobby::new(options);
    lobby.live.map = Some(carve_net::Text::from("surf_test")?);
    lobby.open(Page::Settings);
    let (mut output, mut mixer, _) =
        Audio::channel(TickRate::Hundred, Volume::default(), Contacts::default());
    for ch in [Channel::Movement, Channel::Timer, Channel::Weapons] {
        lobby.action(Action::Volume(ch, 85));
        lobby.apply_audio(Some(&mut output));
        assert_eq!(lobby.page, Page::Settings);
        assert_eq!(ch.percent(output.levels), 85);
        let cue = mixer.take_cue().context("preview")?;
        assert_eq!(cue.channel(), ch);
        assert!(cue.gain > 0. && cue.gain <= 0.4);
        lobby.action(Action::Mute(ch));
        lobby.action(Action::Volume(ch, 55));
        lobby.apply_audio(Some(&mut output));
        assert_eq!(ch.percent(output.levels), 55);
        assert!(ch.muted(output.levels));
        assert!(mixer.take_cue().is_none());
    }
    Ok(())
}

/// Exercise the real prediction correction path through Game::advance.
/// A 128 u position change with no epoch change can only arm the guards
/// via Adjust::cut. Let the old guards expire before each correction.
#[test]
fn loopback_restart_and_position_only_cut_silence_a_real_floor_drop() -> Result<()> {
    use crate::game::Game;
    use carve_server::{Arena, Server, ServerRuntime};
    use carve_sim::game::Pose;
    let mut map = floor()?;
    map.spawns.push(Pose {
        position: Vec3::Z * 128.,
        ..Default::default()
    });
    let arena = Arc::new(Arena {
        name: "surf_drop".into(),
        identity: carve_net::Identity {
            directory: 42,
            gameplay: 99,
            ..Default::default()
        },
        map,
        reads: Default::default(),
        extra_hulls: 0,
    });
    for rate in TickRate::ALL {
        let physics = Physics {
            rate,
            ..Physics::SURF
        };
        let server = Server::new(
            arena.clone(),
            physics,
            Box::new(carve_db::Sqlite::memory()?),
        )?;
        let mut service = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
        let addr = service.local_addr()?;
        let trust = carve_net::HubTrust::Pinned(vec![service.public_key()]);
        let remote = thread::scope(|scope| -> Result<_> {
            let client = scope.spawn(|| {
                carve_net::Remote::connect_as(
                    addr,
                    "Runner",
                    arena.identity,
                    &arena.map,
                    None,
                    &trust,
                    || true,
                )
                .map_err(anyhow::Error::from)
            });
            let start = Instant::now();
            while !client.is_finished() {
                service.poll()?;
                anyhow::ensure!(
                    start.elapsed() < Duration::from_secs(6),
                    "loopback join timeout"
                );
                thread::yield_now();
            }
            client.join().ok().context("join thread")?
        })?;
        let mut game = Game::remote(arena.clone(), remote, Default::default());
        assert!(!game.can_pause());
        let (output, mut mix, _) = Audio::channel(rate, Volume::default(), Contacts::default());
        let control = output.control.clone();
        game.sound = Some(Box::new(output));
        game.bind_audio();
        // An ordinary correction below 64 u must still yield one Land at N+2.
        for case in ["spawn", "!r", "adjust.cut", "ordinary"] {
            let ordinary = case == "ordinary";
            let epoch = game.view.view_epoch;
            let cuts = control.cut.load(Ordering::Acquire);
            if case == "!r" {
                assert!(game.enqueue("!r"));
            } else if case == "adjust.cut" || ordinary {
                let p = &mut service
                    .landing_mut()
                    .context("missing world")?
                    .session_mut(0)
                    .context("runner")?
                    .runner
                    .player;
                p.position.z = if ordinary { 48. } else { 128. };
                p.velocity = Vec3::ZERO;
                p.ground = None;
            }
            let mut contact = None;
            let mut sound = None;
            let mut highest = 0_f32;
            let mut approach = 0_f32;
            for tick in 0..rate.ticks(1.25) {
                let before = service.traffic().received;
                game.tick()?;
                if game.last_step.movement.landed {
                    assert!(contact.replace(tick).is_none());
                }
                let start = Instant::now();
                while service.traffic().received == before {
                    service.poll()?;
                    anyhow::ensure!(start.elapsed() < Duration::from_secs(2), "loopback input");
                }
                let sent = service.traffic().snapshots;
                let seen = game.network().context("remote")?.0.snapshots;
                assert_eq!(service.release(Instant::now())?.errors, 0);
                loop {
                    // Even with Pause open we must poll authority on a remote link.
                    assert_eq!(game.advance(Duration::ZERO, case == "spawn")?, 0);
                    if service.traffic().snapshots == sent
                        || game.network().context("remote")?.0.snapshots > seen
                    {
                        break;
                    }
                    anyhow::ensure!(start.elapsed() < Duration::from_secs(2), "loopback state");
                    thread::yield_now();
                }
                highest = highest.max(game.view.player.position.z);
                approach = approach.max(-game.view.player.velocity.z);
                while let Some(cue) = mix.take_cue() {
                    assert_ne!(cue.sound, Sound::Hop);
                    if cue.sound == Sound::Land {
                        assert!(sound.replace(tick).is_none());
                    }
                }
            }
            assert!(game.view.player.grounded());
            let hit = contact.context("did not land")?;
            if ordinary {
                assert!(highest > 40. && approach > 230.);
                assert_eq!(sound, Some(hit + 2));
            } else {
                assert!(highest > 120. && approach > 350.);
                assert_eq!(sound, None, "{case}");
            }
            let changes = control.cut.load(Ordering::Acquire) - cuts;
            assert_eq!(changes, u32::from(matches!(case, "!r" | "adjust.cut")));
            assert_eq!(epoch != game.view.view_epoch, case == "!r");
            assert_eq!(
                game.context().context("missing card")?.map.as_str(),
                "surf_drop"
            );
            println!(
                "udp rate={} case={case} cuts={changes} peak_z={highest} v_down={approach} contact={hit} sound={sound:?} false_lands=0",
                rate.label()
            );
        }
    }
    Ok(())
}
