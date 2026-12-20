use super::super::Interface;
use super::*;
use KeyCode::*;
use StudioButton::*;
use StudioPreview::*;

fn click(ui: &mut Interface, b: StudioButton, profile: &mut Profile) -> Intent {
    let size = [1600., 900.];
    let [x, y, w, h] = b.bounds(ui.studio.panel(size));
    ui.studio_press(size, &Regions::default(), [x + w / 2., y + h / 2.], profile)
}

#[test]
fn studio_snapshot_chords_preview_and_save_are_bound_to_entry_stance() -> anyhow::Result<()> {
    for mode in [Mode::Surf, Mode::Bhop] {
        let mut profile = Profile::load(None, false)?;
        let play = ModeHud {
            show_jumps: true,
            ..ModeHud::normal(mode, false)
        };
        let watch = ModeHud {
            show_vz: true,
            ..ModeHud::normal(mode, true)
        };
        let mut ui = Interface {
            mode,
            play_hud: play,
            mode_hud: play,
            watch_hud: watch,
            zones: true,
            debug: true,
            ..Default::default()
        };
        let backup = profile.data.hud;
        ui.cycle_watch(false);
        assert!(ui.cinema() && !ui.zones_visible());
        ui.cycle_watch(true);
        assert_eq!(ui.mode_hud, play);
        ui.observe_stance(true);
        assert!(!ui.zones_visible());
        assert_eq!(ui.mode_hud, watch);
        ui.cycle_watch(true);
        assert_eq!(ui.mode_hud, watch.full(mode, true));
        ui.observe_stance(true);
        assert_eq!(ui.hud_view, HudView::Full);
        ui.cycle_watch(true);
        assert!(ui.cinema());
        ui.cycle_watch(true);
        assert_eq!(ui.hud_view, HudView::Normal);
        ui.cycle_watch(false);

        for (key, rebound) in [(Escape, false), (F7, true), (KeyX, true)] {
            ui.edit_hud();
            assert!(!ui.cinema() && ui.studio.watching());
            assert_eq!(ui.mode_hud, watch);
            assert_eq!(ui.studio.preview, Live);
            assert_eq!(click(&mut ui, Preview, &mut profile), Intent::None);
            assert_eq!(ui.studio.preview, Replay);
            assert_eq!(
                ui.studio.toggles().map(Toggle::label).collect::<Vec<_>>(),
                [
                    "Timer",
                    "Speed",
                    "Vertical",
                    "Splits",
                    "State",
                    "Keys Pad",
                    "Turn Rail",
                    "Stage / CP",
                    "Sync",
                    "Map Info",
                    "Chat"
                ]
            );
            for k in [F7, KeyV] {
                assert_eq!(ui.studio_key(k, false, false, &mut profile), Intent::None);
                assert!(ui.in_studio());
                assert_eq!(ui.hud_view, HudView::Normal);
            }
            ui.studio_toggle(Toggle::Sync);
            assert_eq!(ui.studio.selected, Region::Stage as usize);
            ui.mode_hud.layout.actions.y = 45;
            assert_eq!(
                ui.studio_key(Home, false, false, &mut profile),
                Intent::None
            );
            assert_eq!(ui.mode_hud, ModeHud::normal(mode, true));
            assert_eq!(
                ui.studio_key(key, rebound, false, &mut profile),
                Intent::Resume
            );
            assert!(ui.cinema() && ui.debug);
            assert_eq!(ui.watch_hud, watch);
            assert_eq!(profile.data.hud, backup);
        }
        ui.edit_hud();
        click(&mut ui, Reset, &mut profile);
        let size = [1600., 900.];
        for item in [Toggle::Vertical, Toggle::Stage] {
            let i = ui.studio.toggles().position(|k| k == item).unwrap();
            let [x, y, ..] = ui.studio.cell(size, i);
            ui.studio_press(size, &Regions::default(), [x + 4., y + 4.], &mut profile);
        }
        ui.mode_hud.layout.stage.x = 63;
        let draft = ui.mode_hud;
        assert!(!draft.show_stage && draft.show_vz);
        assert_eq!(
            ui.studio_key(Enter, false, false, &mut profile),
            Intent::Resume
        );
        assert_eq!(ui.hud_view, HudView::Normal);
        assert_eq!(ui.mode_hud, draft);
        assert_eq!(profile.data.hud.watch(mode), draft);
        ui.cycle_watch(true);
        assert_eq!(ui.mode_hud, draft.full(mode, true));
        ui.cycle_watch(false);
        assert_eq!(ui.mode_hud, draft);
        // Losing a live target cannot redirect a pending save to Play.
        ui.edit_hud();
        ui.mode_hud.layout.turn.percent = 150;
        ui.observe_stance(false);
        assert!(ui.studio.watching());
        assert_eq!(ui.studio.preview, Live);
        assert_eq!(click(&mut ui, Save, &mut profile), Intent::Resume);
        assert_eq!(profile.data.hud.watch(mode).layout.turn.percent, 150);
        assert!(ui.zones_visible() && ui.debug);
        assert_eq!(ui.mode_hud, play);
        assert_eq!(profile.data.hud.surf, backup.surf);
        assert_eq!(profile.data.hud.bhop, backup.bhop);

        ui.set_view(HudView::Full);
        ui.edit_hud();
        assert_eq!(ui.studio.preview, Run);
        assert_eq!(
            ui.studio.toggles().map(Toggle::label).collect::<Vec<_>>(),
            [
                "Timer",
                "Speed",
                "Vertical",
                "Splits",
                "State",
                "Keys Pad",
                "Turn Rail",
                "Bhop Jumps",
                "Sync",
                "Weapon",
                "Widgets",
                "Chat",
                "Speed Tint",
                "Keep Stage"
            ]
        );
        click(&mut ui, Preview, &mut profile);
        assert_eq!(ui.studio.preview, Practice);
        click(&mut ui, Reset, &mut profile);
        assert_eq!(ui.mode_hud, ModeHud::normal(mode, false));
        assert_eq!(click(&mut ui, Cancel, &mut profile), Intent::Resume);
        assert_eq!(ui.hud_view, HudView::Full);
        assert_eq!(ui.mode_hud, play.full(mode, false));
        ui.set_view(HudView::Normal);
        ui.observe_stance(true);
        assert_eq!(ui.mode_hud, profile.data.hud.watch(mode));
    }
    Ok(())
}

#[test]
fn magnet_uses_resolved_center_safe_width_and_only_the_horizontal_axis() {
    for size in [[1280., 720.], [1920., 1080.], [3440., 1440.]] {
        for safe in [SafeZone::Wide, SafeZone::Full] {
            let mut layout = Layout::default();
            let mut s = Studio::default();
            let mut boxes = Regions::default();
            let stock = [size[0] * 0.7231, size[1] * 0.6, 90., 44.];
            layout.movement = Placement {
                x: -67,
                y: 0,
                percent: 143,
            };
            let b = &mut boxes[Region::Speed as usize];
            *b = layout.movement.resolve(size, safe, stock).0;
            let [x, y, w, h] = *b;
            let origin = [x + w * 0.5 + 13., y + 0.5 * h];
            s.press(&boxes, layout, origin);
            for diff in [-11., -10., -4., 0., 8., 10., 11.] {
                s.drag(
                    &mut layout,
                    size,
                    safe,
                    [size[0] * 0.5 + 13. + diff, size[1] * 0.5 + 7.],
                );
                let ([u, v, a, b], _) = layout.movement.resolve(size, safe, stock);
                let dx = u + a * 0.5 - size[0] * 0.5;
                let dy = v + b * 0.5 - size[1] * 0.5;
                assert!((dy - 7.).abs() < 1.);
                assert_eq!(s.snapped, diff.abs() <= 10.);
                if s.snapped {
                    assert_eq!(dx, 0.);
                } else {
                    assert!((dx - diff).abs() <= safe.width(size) / 2000. + 0.001);
                }
            }
            s.release();
            assert!(!s.snapped);
        }
    }
}

#[test]
fn drag_resize_zoom_and_persist_only_active_mode() -> anyhow::Result<()> {
    let mut layout = Layout::default();
    let mut s = Studio::default();
    let mut b = Regions::default();
    b[2] = [350., 520., 300., 60.];
    s.press(&b, layout, [420., 550.]);
    s.drag(&mut layout, [1000., 600.], SafeZone::Wide, [320., 490.]);
    s.release();
    assert_eq!((layout.movement.x, layout.movement.y), (-100, -100));
    s.press(&b, layout, [650., 580.]);
    s.drag(&mut layout, [1000., 600.], SafeZone::Wide, [800., 610.]);
    s.release();
    assert_eq!(layout.movement.percent, 150);
    s.scale(&mut layout, -1.);
    assert_eq!(layout.movement.percent, 145);
    b[4] = [490., 380., 90., 32.];
    s.press(&b, layout, [500., 390.]);
    s.drag(&mut layout, [1000., 600.], SafeZone::Wide, [620., 360.]);
    s.release();
    s.scale(&mut layout, 1.);
    assert_eq!(
        layout.weapon,
        Placement {
            x: 120,
            y: -50,
            percent: 105
        }
    );
    let mut ui = Interface::default();
    let initial = ui.mode_hud;
    ui.edit_hud();
    let size = [1600., 900.];
    for (i, item) in s.toggles().enumerate() {
        let [x, y, w, h] = s.cell(size, i);
        assert_eq!(s.switch(size, [x + w / 2., y + h / 2.]), Some(item));
        assert_eq!(s.switch(size, [x - 3., y + h / 2.]), None);
        ui.studio_toggle(item);
        assert_ne!(ui.mode_hud, initial);
        ui.studio_toggle(item);
        assert_eq!(ui.mode_hud, initial);
    }
    ui.mode_hud.layout = layout;
    for toggle in [Toggle::Widgets, Toggle::Weapon] {
        ui.studio_toggle(toggle);
    }
    assert!(!ui.mode_hud.show_widgets && !ui.mode_hud.show_weapon);
    ui.close_studio(false);
    assert_eq!(ui.mode_hud, initial);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!("studio-{}.toml", std::process::id()));
    Profile::load(Some(path.clone()), false)?.update(|cfg| {
        cfg.hud.surf.layout = layout;
        Ok(())
    })?;
    let read = Profile::load(Some(path.clone()), true)?;
    assert_eq!(read.data.hud.surf.layout, layout);
    assert_eq!(read.data.hud.bhop.layout, Layout::default());
    std::fs::remove_file(path)?;
    Ok(())
}
