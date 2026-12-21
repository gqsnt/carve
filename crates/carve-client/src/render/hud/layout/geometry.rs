//! Exercise emitted production quads, including the Studio transform and
//! final device-pixel rounding. No mock font metrics or layout estimates.
use super::*;
use crate::{
    config::{HudSettings, SafeZone},
    interface::{
        HudView,
        studio::{Placement, Region as R, Regions},
    },
    render::hud::{Atlas, Face, LIMIT, Quad, overlay_scale},
};
use anyhow::Result;
use carve_net::{Readout, ReplayTimeline, Watching};
use carve_sim::{
    Mode, Weapon,
    game::{Comparison, Delta},
};
use std::time::Duration;

fn level(mode: Mode) -> Result<Game> {
    let host = crate::test_level::instrumented_level(carve_db::Sqlite::memory()?, mode)?;
    let g = Game::local(host, Default::default())?;
    assert_eq!(g.mode(), mode);
    Ok(g)
}

fn scene(g: &mut Game, watch: bool) -> Result<Interface> {
    g.view.hud = Readout {
        phase: Phase::Running,
        watching: watch.then_some(Watching {
            world: false,
            weapon: Weapon::Empty,
            speed: 99900,
            buttons: LEFT,
            eye: 4096,
        }),
        stage: 9,
        stages: 20,
        checkpoint: 9,
        checkpoints: 20,
        jumps: 9,
        comparison: Some(Comparison {
            gate: Gate::Stage(9),
            speed: 99900,
            personal: Some(Delta {
                millis: -390,
                speed: None,
            }),
            world: Some(Delta {
                millis: 190,
                speed: None,
            }),
        }),
        ..Default::default()
    };
    g.view.playback = watch.then_some(ReplayTimeline {
        tick: 12,
        last: 100,
        quarters: 4,
        cin: true,
    });
    g.motion.cut(&g.view, &g.physics);
    let mut ui = Interface::default();
    ui.configure_hud(g, HudSettings::default())?;
    ui.set_view(HudView::Full);
    ui.split_time = Duration::from_secs(1);
    Ok(ui)
}

fn origin(q: &Quad) -> f32 {
    q.rect[0] - 0.5 * q.rect[2]
}
fn edge(q: &Quad) -> f32 {
    q.rect[0] + 0.5 * q.rect[2]
}

fn anchors(c: &mut Canvas<'_>, g: &Game, ui: &Interface) -> [i32; 9] {
    let r = telemetry::Readings::new(g, ui);
    let mut b = Regions::default();
    let at = |q: &Quad| {
        let x = origin(q);
        assert!((x - x.round()).abs() < 0.001);
        x.round() as i32
    };
    let atlas = c.a;
    let glyph = |data: &[Quad], face: Face, ch| {
        let uv = atlas.glyph(face, ch).uv;
        at(data.iter().find(|q| q.uv == uv).unwrap())
    };
    c.data.clear();
    c.group(ui, &mut b, R::Speed, |c| c.speed(&r, g, ui));
    let speed = origin(&c.data[0]) + edge(c.data.last().unwrap());
    let [x, _, w, _] = b[R::Speed as usize];
    assert!((speed - ((2. * x + w) * c.a.scale).round()).abs() < 0.002);
    for (i, q) in c.data.iter().enumerate() {
        at(q);
        // Even at fractional studio scales, horizontal and vertical
        // screen pixels per atlas texel must match after gutter adjustment.
        let texels = q.uv[2] * atlas.width as f32;
        let scale = q.rect[3] / (q.uv[3] * atlas.height as f32);
        assert!((q.rect[2] - scale * texels * (1. + q.style[1])).abs() < 0.001);
        assert!((q.rect[2] - scale * texels).abs() <= 1.001);
        if i + 1 != c.data.len() {
            assert_eq!(q.style[1], 0.);
        }
    }
    let pitch =
        c.a.glyph(
            if r.mode == Mode::Bhop && !r.watch {
                Time
            } else {
                Speed
            },
            '0',
        )
        .advance;
    let width =
        pitch * if r.wide { 5. } else { 4. } * f32::from(ui.mode_hud.layout.movement.percent)
            / 100.;
    assert!((w * c.a.scale - width).abs() < 0.002);

    c.data.clear();
    c.group(ui, &mut b, R::Vertical, |c| c.vertical(&r, g, ui));
    let vz = at(c.data.last().unwrap());
    let [u, _, _, _] = b[R::Vertical as usize];
    assert!(
        u > x + w && origin(&c.data[0]) > (x + w) * c.a.scale,
        "vertical at {u} overlaps speed edge {}",
        x + w
    );
    let arrow = glyph(c.data, Label, '↓');
    c.data.clear();
    c.group(ui, &mut b, R::Timer, |c| c.timer(&r, g));
    let time = glyph(c.data, Time, '.');
    c.data.clear();
    c.group(ui, &mut b, R::Split, |c| c.split(&r, ui));
    let split = at(c.data.last().unwrap());
    c.data.clear();
    c.group(ui, &mut b, if r.watch { R::Stage } else { R::Sync }, |c| {
        c.stage_sync(&r, ui)
    });
    let stage = if r.watch {
        glyph(c.data, Label, '/')
    } else {
        0
    };
    let sync = glyph(c.data, Label, '%');
    let left_caption = at(&c.data[0]);
    let right_caption = if r.watch {
        glyph(c.data, Small, 'R')
    } else {
        left_caption
    };
    [
        speed.round() as i32,
        vz,
        arrow,
        time,
        split,
        stage,
        sync,
        left_caption,
        right_caption,
    ]
}

#[test]
fn production_instruments_have_fixed_pixel_anchors() -> Result<()> {
    let mut games = [level(Mode::Surf)?, level(Mode::Bhop)?];
    let mut data = Vec::with_capacity(LIMIT);
    let mut dropped = 0;
    let mut layouts = 0;
    let mut atlases = 0;
    for [w, h] in [[1280, 720], [1920, 1080], [2560, 1440], [3440, 1440]] {
        for step in 7..=15 {
            let scale = step as f32 / 10.;
            let px = overlay_scale(w, h, scale);
            let a = Atlas::new(px, false)?;
            atlases += 1;
            let size = [w as f32 / px, h as f32 / px];
            let mut c = Canvas {
                a: &a,
                size,
                halo: true,
                field: None,
                data: &mut data,
                dropped: &mut dropped,
            };
            for safe in [SafeZone::Wide, SafeZone::Full] {
                for g in &mut games {
                    for watch in [false, true] {
                        let mut ui = scene(g, watch)?;
                        let bhop = g.mode() == Mode::Bhop;
                        ui.mode_hud.show_sync = true;
                        ui.mode_hud.scale = scale;
                        ui.options.safe_zone = safe;
                        for percent in 60..=200 {
                            let p = Placement {
                                x: -31,
                                y: -14,
                                percent,
                            };
                            let l = &mut ui.mode_hud.layout;
                            l.movement = p;
                            l.timer = p;
                            l.split = p;
                            l.stage = p;
                            l.sync = p;
                            l.vertical = Placement {
                                x: 7,
                                y: 3,
                                percent: 100,
                            };
                            let (pad, rail) = c.lane(&ui, watch);
                            assert!((pad[0] - c.anchor(&ui, 0.885)).abs() < 0.01);
                            assert!(rail[1] > pad[1]);
                            for wide in [false, true] {
                                g.physics.max_velocity = if wide { 10000. } else { 3500. };
                                let mut reference = None;
                                for (speed, index, ns, ms, sync) in [
                                    (999, 9, 9_990_000_000, 190, 990),
                                    (1000, 10, 610_090_000_000, 10_990, 10000),
                                    (
                                        if wide { 10000 } else { 1999 },
                                        19,
                                        61_090_000_000,
                                        1090,
                                        9190,
                                    ),
                                ] {
                                    let s = &mut g.motion.cadence.hud;
                                    s.stage = index;
                                    s.checkpoint = index;
                                    s.stages = if bhop { 1 } else { 20 };
                                    s.elapsed_ns = ns;
                                    s.sync = sync;
                                    s.comparison
                                        .as_mut()
                                        .unwrap()
                                        .world
                                        .as_mut()
                                        .unwrap()
                                        .millis = ms;
                                    g.motion.vh = speed;
                                    g.motion.vz = -459;
                                    g.motion.show_vz = true;
                                    let positions = anchors(&mut c, g, &ui);
                                    assert_eq!(
                                        *reference.get_or_insert(positions),
                                        positions,
                                        "{w}x{h} {safe:?} {scale} {:?} watch={watch} {percent}% {speed}",
                                        g.mode()
                                    );
                                    layouts += 1;
                                }
                            }
                        }
                    }
                }
            }
            assert!(a.missing.get().is_none());
        }
    }
    assert_eq!(dropped, 0);
    assert_eq!(layouts, 4 * 9 * 2 * 2 * 2 * 141 * 2 * 3);
    println!(
        "fixed production instruments layouts={layouts} atlases={atlases} zones=Wide,Full placement=60..200 scale=0.7..1.5 jitter_px=0 dropped={dropped}"
    );
    Ok(())
}

#[test]
fn studio_draw_is_frozen_and_has_one_box_per_group() -> Result<()> {
    use crate::interface::studio::StudioPreview::*;
    let a = Atlas::new(1., false)?;
    let size = [1600., 900.];
    let mut data = Vec::with_capacity(LIMIT);
    let mut dropped = 0;
    for mode in [Mode::Surf, Mode::Bhop] {
        let mut g = level(mode)?;
        for preview in [Run, Practice, Live, Replay] {
            let watch = matches!(preview, Live | Replay);
            let mut ui = scene(&mut g, watch)?;
            ui.edit_hud();
            ui.studio.preview = preview;
            ui.mode_hud = ui.mode_hud.full(mode, watch);
            let mut paint = |g: &Game, ui: &Interface| {
                data.clear();
                let mut frame = crate::render::hud::FrameGeometry::default();
                Canvas {
                    a: &a,
                    size,
                    halo: true,
                    field: None,
                    data: &mut data,
                    dropped: &mut dropped,
                }
                .layout(g, ui, &mut frame);
                (
                    frame.boxes,
                    bytemuck::cast_slice::<Quad, u8>(&data).to_vec(),
                )
            };
            let (boxes, bytes) = paint(&g, &ui);
            let at = |region: R| {
                let [x, y, w, h] = boxes[region as usize];
                assert!(w > 0. && h > 0., "{region:?}");
                [(x + w * 0.5) / size[0], (y + h * 0.5) / size[1]]
            };
            let check = |region: R, x: f32, y: f32| {
                let [u, v] = at(region);
                assert!(
                    (u - x).abs() < 0.0001 && (v - y).abs() < 0.0001,
                    "{region:?} {u} {v}"
                );
            };
            if watch {
                check(R::Timer, 0.5, 0.082);
                check(R::State, 0.5, 0.036);
                check(R::Split, 0.5, 0.126);
                check(R::Speed, 0.5, 0.695);
                check(R::Stage, 0.5, 0.765);
                check(R::Actions, 0.885, 0.768);
                check(R::Turn, 0.885, 0.825);
                assert_eq!(boxes[R::Sync as usize], [0.; 4]);
                assert!((boxes[R::Card as usize][0] / size[0] - 0.025).abs() < 0.01);
            } else {
                let bhop = mode == Mode::Bhop;
                check(R::Speed, 0.5, if bhop { 0.805 } else { 0.605 });
                check(R::Timer, 0.5, if bhop { 0.745 } else { 0.668 });
                check(R::Split, 0.5, if bhop { 0.86 } else { 0.718 });
                check(R::Actions, 0.885, 0.835);
                check(R::Turn, 0.885, 0.89);
                if bhop {
                    check(R::Sync, 0.5, 0.908);
                }
                assert_eq!(boxes[R::Stage as usize], [0.; 4]);
                assert!(at(R::Weapon)[1] > 0.945 && at(R::Weapon)[1] < 0.96);
                assert!(at(R::Widgets)[1] < 0.64);
            }
            assert!(at(R::Vertical)[0] > 0.5 && at(R::Chat)[0] < 0.25);
            g.view.hud = Default::default();
            g.view.playback = None;
            g.view.player.velocity.z = 2000.;
            g.view.player.equipment.active = Weapon::Scout;
            g.motion.cut(&g.view, &g.physics);
            ui.message("An intervening line must not move any draft");
            ui.update(&g, Duration::from_secs(2));
            assert_eq!(ui.studio.preview, preview);
            let (after, output) = paint(&g, &ui);
            assert_eq!(boxes, after);
            assert_eq!(bytes, output);
        }
    }
    assert_eq!(a.missing.get(), None);
    assert_eq!(dropped, 0);
    Ok(())
}

#[test]
fn scaled_lane_preserves_gap_and_safe_inset() -> Result<()> {
    let a = Atlas::new(1., false)?;
    let mut dropped = 0;
    let mut data = Vec::with_capacity(LIMIT);
    let mut g = level(Mode::Surf)?;
    for size in [[1066., 600.], [1600., 900.], [2199., 920.], [3058., 1280.]] {
        for zone in [SafeZone::Wide, SafeZone::Full] {
            for watch in [false, true] {
                let mut ui = scene(&mut g, watch)?;
                ui.edit_hud();
                ui.mode_hud = ui.mode_hud.full(Mode::Surf, watch);
                ui.options.safe_zone = zone;
                let mut c = Canvas {
                    a: &a,
                    size,
                    halo: true,
                    field: None,
                    data: &mut data,
                    dropped: &mut dropped,
                };
                for pad in [60, 100, 150, 175, 200] {
                    for rail in [60, 100, 150, 175, 200] {
                        ui.mode_hud.layout.actions.percent = pad;
                        ui.mode_hud.layout.turn.percent = rail;
                        let mut frame = crate::render::hud::FrameGeometry::default();
                        c.data.clear();
                        c.layout(&g, &ui, &mut frame);
                        let b = frame.boxes;
                        let [x, y, w, h] = b[R::Actions as usize];
                        let [u, v, t, k] = b[R::Turn as usize];
                        let right = c.anchor(&ui, 1.);
                        assert!(x + w <= right + 0.001 && u + t <= right + 0.001);
                        assert!(v - y - h >= 7.99, "{size:?} {watch} {pad} {rail}");
                        assert!(
                            v + k
                                < if watch {
                                    size[1] - 96.
                                } else {
                                    b[R::Weapon as usize][1]
                                }
                        );
                    }
                }
            }
        }
    }
    assert_eq!(dropped, 0);
    Ok(())
}

#[test]
fn a_full_buffer_does_not_hide_rejected_quads() -> Result<()> {
    let a = Atlas::new(1., false)?;
    let mut data = Vec::with_capacity(LIMIT);
    let mut dropped = 0;
    let mut c = Canvas {
        a: &a,
        size: [1280., 720.],
        halo: false,
        field: None,
        data: &mut data,
        dropped: &mut dropped,
    };
    for _ in 0..LIMIT + 3 {
        c.rect([0., 0., 1., 1.], 0., PAPER);
    }
    assert_eq!(data.len(), LIMIT);
    assert_eq!(dropped, 3);
    Ok(())
}

#[test]
fn optical_speed_centering_preserves_every_glyph_interval() -> Result<()> {
    let mut game = level(Mode::Bhop)?;
    let ui = scene(&mut game, false)?;
    let a = Atlas::new(1., false)?;
    let mut data = Vec::with_capacity(LIMIT);
    let mut dropped = 0;
    let mut c = Canvas {
        a: &a,
        size: [1920., 1080.],
        halo: true,
        field: None,
        data: &mut data,
        dropped: &mut dropped,
    };
    for speed in [0, 1, 18, 123, 287, 532, 999, 1000, 1234, 1468, 1600, 12345] {
        game.motion.vh = speed;
        let r = telemetry::Readings::new(&game, &ui);
        c.data.clear();
        c.speed(&r, &game, &ui);
        let before = c.data.clone();
        c.data.clear();
        c.group(&ui, &mut Regions::default(), R::Speed, |c| {
            c.speed(&r, &game, &ui)
        });
        assert_eq!(before.len(), c.data.len());
        assert_eq!(before.len(), speed.to_string().len());
        let shift = origin(&c.data[0]) - origin(&before[0]);
        assert_eq!(shift.fract(), 0.);
        for (raw, q) in before.iter().zip(c.data.iter()) {
            assert_eq!(q.uv, raw.uv);
            assert_eq!(origin(q).fract(), 0.);
            assert!((origin(q) - origin(raw) - shift).abs() < 0.001);
            assert!((q.rect[2] / (1. + q.style[1]) - raw.rect[2]).abs() < 0.001);
        }
    }
    assert_eq!(dropped, 0);
    Ok(())
}

#[test]
fn zone_legend_clears_debug_and_preserves_contrast_without_allocating() -> Result<()> {
    use crate::render::actors::ZONE_KEY;
    fn luminance(c: Color) -> f64 {
        let [r, g, b, _] = c.map(|v| {
            let s = f64::from(v) / 255.;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }
    let g = level(Mode::Bhop)?;
    let a = Atlas::new(1., false)?;
    let mut ui = Interface::default();
    ui.debug = true;
    let mut data = Vec::with_capacity(LIMIT);
    let mut dropped = 0;
    let mut c = Canvas {
        a: &a,
        size: [960., 540.],
        halo: true,
        field: None,
        data: &mut data,
        dropped: &mut dropped,
    };
    c.performance(&g, &ui);
    let debug = c
        .data
        .iter()
        .map(|q| q.rect[1] + q.rect[3] * 0.5)
        .fold(0., f32::max);
    c.data.clear();
    assert_eq!(
        allocation_counter::measure(|| c.rule_legend(&ui)).count_total,
        0
    );
    assert!(c.halo);
    let backing = c.data[0];
    assert!(backing.rect[1] - backing.rect[3] * 0.5 >= debug + 8.);
    assert_eq!(ZONE_KEY[2], ("Stage", [166, 82, 255, 255]));
    let mut swatches = c.data[1..].iter().filter(|q| q.style[0] >= 0.);
    for (name, color) in ZONE_KEY {
        assert_eq!(swatches.next().unwrap().color, color);
        assert!(c.width(Body, name) <= backing.rect[2] - 48.);
        assert!(
            (luminance(color) + 0.05) / (luminance(backing.color) + 0.05) >= 4.5,
            "{name}"
        );
    }
    assert!(swatches.next().is_none());
    assert!((luminance(PAPER) + 0.05) / (luminance(backing.color) + 0.05) >= 4.5);
    assert_eq!(dropped, 0);
    Ok(())
}

#[test]
fn all_seven_zone_labels_fit_with_padding() -> Result<()> {
    use crate::render::actors::ZONE_KEY;
    assert_eq!(ZONE_KEY.len(), 7);
    for [w, h] in [[800, 600], [1280, 720], [1920, 1080], [3840, 2160]] {
        for scale in [0.7, 1., 1.5] {
            let px = overlay_scale(w, h, scale);
            let a = Atlas::new(px, false)?;
            let mut data = Vec::with_capacity(LIMIT);
            let mut dropped = 0;
            let mut c = Canvas {
                a: &a,
                size: [w as f32 / px, h as f32 / px],
                halo: true,
                field: None,
                data: &mut data,
                dropped: &mut dropped,
            };
            c.rule_legend(&Interface::default());
            assert_eq!(dropped, 0);
            let pill = &data[0];
            assert!((edge(pill) - (w as f32 - 22. * px)).abs() < 1.);
            assert_eq!(
                data.len(),
                1 + ZONE_KEY
                    .iter()
                    .map(|(s, _)| 1 + s.chars().count())
                    .sum::<usize>()
            );
            for q in &data[1..] {
                assert!(origin(q) > origin(pill) + 5. * px && edge(q) < edge(pill) - 5. * px);
            }
        }
    }
    Ok(())
}

#[test]
fn split_speed_columns_clear_each_other_on_small_atlases_and_disappear_in_clean() -> Result<()> {
    let mut g = level(Mode::Surf)?;
    let mut data = Vec::with_capacity(LIMIT);
    let mut dropped = 0;
    for scale in [0.35, 0.55, 0.7, 0.99, 1., 1.5, 2.25] {
        let a = Atlas::new(scale, false)?;
        for watch in [false, true] {
            let mut ui = scene(&mut g, watch)?;
            let s = &mut g.motion.cadence.hud;
            s.stages = 1;
            s.checkpoints = 0;
            s.target_delta_ms = Some(-84);
            s.target_speed_delta = Some(-126);
            let comparison = s.comparison.as_mut().unwrap();
            comparison.personal = Some(Delta {
                millis: -84,
                speed: Some(-33800),
            });
            comparison.world = Some(Delta {
                millis: 10524,
                speed: Some(1567810),
            });
            for width in [630., 960., 1920.] {
                let mut c = Canvas {
                    a: &a,
                    size: [width, 540.],
                    halo: true,
                    field: None,
                    data: &mut data,
                    dropped: &mut dropped,
                };
                for (view, count) in [
                    (HudView::Full, 3),
                    (HudView::Normal, 2),
                    (HudView::Clean, 0),
                ] {
                    ui.set_view(view);
                    let r = telemetry::Readings::new(&g, &ui);
                    c.data.clear();
                    assert_eq!(
                        allocation_counter::measure(|| c.split(&r, &ui)).count_total,
                        0
                    );
                    let mut offset = 0;
                    let mut prev = 0.;
                    for text in [
                        "Target−0.084s·−126u/s",
                        "WR+10.524s·+15678u/s",
                        "PR−0.084s·−338u/s",
                    ]
                    .into_iter()
                    .take(count)
                    {
                        let end = offset + text.chars().count();
                        let group = &c.data[offset..end];
                        let left = group.iter().map(origin).fold(f32::MAX, f32::min);
                        let right = group.iter().map(edge).fold(0., f32::max);
                        assert!(
                            left > prev && right < width * scale,
                            "{text} scale={scale} prev={prev} left={left} right={right} width={width}"
                        );
                        prev = right;
                        offset = end;
                    }
                    assert_eq!(offset, c.data.len());
                }
            }
        }
        assert!(a.missing.get().is_none());
    }
    assert_eq!(dropped, 0);
    Ok(())
}
