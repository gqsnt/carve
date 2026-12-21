//! Render identical specimens over four backgrounds. Classify pixels from
//! geometry and atlas coverage only, independently of the observed RGB.
use super::*;
use crate::interface::Scrub;
use carve_sim::buttons::*;

#[derive(Default)]
struct Contrast {
    bright: Option<f64>,
    dark: f64,
    ink: usize,
    rim: usize,
}

impl Contrast {
    fn sample(&mut self, foreground: bool, rgb: &[u8]) {
        let y = luminance(rgb);
        if foreground {
            self.ink += 1;
            self.bright = Some(self.bright.unwrap_or(1.).min(y));
        } else {
            self.rim += 1;
            self.dark = self.dark.max(y);
        }
    }

    fn check(&self, name: &str, bg: &str, w: usize, h: usize) -> Result<()> {
        let fg = self
            .bright
            .with_context(|| format!("missing solid foreground on {name} at {w}x{h} {bg}"))?;
        let ratio = (fg + 0.05) / (self.dark + 0.05);
        println!(
            "MARK {w}x{h} {bg} {name} ink={} halo={} fg={fg:.6} dark={:.6} ratio={ratio:.5}",
            self.ink, self.rim, self.dark
        );
        ensure!(self.rim > 0 && ratio >= 4.5, "{bg} {name} ratio={ratio}");
        Ok(())
    }
}

// Signed distance to the rotated roundrect or ring, in physical pixels.
// Ignore partially covered samples, including where a later edge overlaps.
fn distance(q: &Quad, x: f32, y: f32) -> f32 {
    let [cx, cy, w, h] = q.rect;
    let [r, b, c, s] = q.style;
    let u = ((x - cx) * c + (y - cy) * s).abs() - w * 0.5 + r;
    let v = ((y - cy) * c - (x - cx) * s).abs() - h * 0.5 + r;
    let d = u.max(0.).hypot(v.max(0.)) + u.max(v).min(0.) - r;
    if b > 0. {
        (d + b * 0.5).abs() - b * 0.5
    } else {
        d
    }
}

impl Hud {
    pub(crate) fn check_play_vertical(&mut self, gpu: &Gpu, g: &mut Game) {
        use crate::config::{HudSettings, Preset};
        use carve_sim::game::Phase;
        let old = g.view.hud.phase;
        g.motion.vz = -516;
        g.motion.show_vz = true;
        for preset in [Preset::Flow, Preset::Standard, Preset::Telemetry] {
            for phase in [Phase::Running, Phase::Practice] {
                g.view.hud.phase = phase;
                let mut ui = Interface::default();
                ui.set_profiles(g, HudSettings::preset(preset));
                ui.update(g, std::time::Duration::from_millis(300));
                let arrow = self.atlas.glyph(Face::Label, '↓').uv;
                self.prepare(gpu, g, &ui);
                let stock = self.data.len();
                assert!(!self.data.iter().any(|q| q.uv == arrow));
                ui.mode_hud.show_vz = true;
                self.prepare(gpu, g, &ui);
                assert_eq!(self.data.len(), stock + 4);
                let i = self.data.iter().position(|q| q.uv == arrow).unwrap();
                assert!(
                    self.data[i..i + 4]
                        .iter()
                        .map(|q| q.uv)
                        .eq("↓516".chars().map(|c| self.atlas.glyph(Face::Label, c).uv))
                );
                let y = self.data[i].rect[1];
                ui.mode_hud.layout.vertical.y = -100;
                self.prepare(gpu, g, &ui);
                assert!(
                    (y - self.data[i].rect[1] - self.logical[1] * 0.1 * self.atlas.scale).abs()
                        <= 1.
                );
                println!(
                    "VERTICAL {:?} {phase:?} {preset:?} default=off opt_in=ok placement=ok",
                    g.mode()
                );
            }
        }
        g.view.hud.phase = old;
    }

    pub(crate) fn specimens(&mut self, gpu: &Gpu, g: &Game, ui: &Interface, bg: &str) {
        self.data.clear();
        let [w, h] = self.logical;
        let mut c = Canvas {
            dropped: &mut self.dropped,
            halo: true,
            field: None,
            a: &self.atlas,
            data: &mut self.data,
            size: self.logical,
        };
        match bg {
            "white" => c.rect([0., 0., w, h], 0., [255; 4]),
            "night" => c.rect([0., 0., w, h], 0., theme::HALO),
            _ => {}
        }
        // Include both Surf chevrons even in the Bhop sky stress case.
        let r = layout::telemetry::Readings::new(g, ui);
        let (pad, rail) = c.lane(ui, r.watch);
        c.pad(true, FORWARD | LEFT | RIGHT | DUCK | TURN_LEFT, pad);
        c.turn(true, r.turn, rail);
        c.split(&r, ui);
        c.state(&r, g, ui);
        let mut practice = r;
        practice.hud.phase = carve_sim::game::Phase::Practice;
        practice.hud.saved = 4;
        practice.hud.selection = 3;
        practice.preview = Some(crate::interface::studio::StudioPreview::Practice);
        practice.watch = false;
        let start = c.data.len();
        c.state(&practice, g, ui);
        for q in &mut c.data[start..] {
            q.rect[1] += (39. * c.a.scale).round();
        }
        self.upload_quads(gpu);
    }

    pub(crate) fn contrast(&self, pixels: &[u8], bg: &str) -> Result<()> {
        let scale = self.atlas.scale;
        let [w, h] = self.logical.map(|x| (x * scale).round() as usize);
        let at = |x: usize, y: usize| &pixels[4 * (y * w + x)..4 * (y * w + x) + 3];
        match bg {
            "white" => assert_eq!(at(4, 4), [255; 3]),
            "night" => assert_eq!(at(4, 4), &theme::HALO[..3]),
            _ => {}
        }
        // Regions are centred on the sampled controls. Use the last
        // covering primitive, so internal dark symbols are tested too.
        let shapes: Vec<_> = self
            .data
            .iter()
            .filter(|q| q.style[0] >= 0. && q.rect[2] < w as f32)
            .collect();
        let dot = shapes
            .iter()
            .find(|q| q.rect[2] == 8. * scale && q.rect[3] == 8. * scale)
            .context("dot")?;
        let safe_w = (w as f32).min(h as f32 * 16. / 9.);
        let lane = w as f32 * 0.5 + 0.385 * safe_w;
        let offset = (dot.rect[0] - lane) / scale;
        for (name, dx, dy, a, b, ink, pressed) in [
            ("released", -16., 11.5, 7., 7., theme::INK, false),
            ("keyline", -16., 11.5, 12.5, 11., theme::INK_2, false),
            ("pressed", -16., -11.5, 12.5, 11., theme::MINT, true),
            ("conflict-left", -42., 11.5, 12.5, 11., theme::CORAL, true),
            ("conflict-right", 10., 11.5, 12.5, 11., theme::CORAL, true),
            ("jump", 42., -11.5, 7., 7., theme::INK, false),
            ("duck", 42., 11.5, 12.5, 11., theme::MINT, true),
            ("turn-active", -68., 11.5, 9., 8., theme::MINT, false),
            ("turn-idle", 68., 11.5, 9., 8., theme::INK_2, false),
            ("dot", offset, 0., 5., 5., theme::MINT, false),
            ("rail", 0., 0., 20., 5., theme::INK_2, false),
        ] {
            let mut rim = Contrast::default();
            let mut symbol = Contrast::default();
            let cx = lane + dx * scale;
            let cy = h as f32 * if dy == 0. { 0.825 } else { 0.768 } + dy * scale;
            for x in (cx - a * scale).ceil() as usize..(cx + a * scale) as usize {
                for y in (cy - b * scale).ceil() as usize..(cy + b * scale) as usize {
                    for q in shapes.iter().rev() {
                        let d = distance(q, x as f32 + 0.5, y as f32 + 0.5);
                        if d > 0.51 {
                            continue;
                        }
                        if d < -0.51 {
                            let fg = q.color == ink;
                            if fg || q.color == theme::HALO {
                                rim.sample(fg, at(x, y));
                            }
                            if pressed && (fg || q.color == theme::BADGE_INK) {
                                symbol.sample(fg, at(x, y));
                            }
                        }
                        break;
                    }
                }
            }
            rim.check(name, bg, w, h)?;
            if pressed {
                symbol.check(&format!("{name}-symbol"), bg, w, h)?;
            }
        }
        let source = Atlas::new(scale, false)?;
        let pills: Vec<_> = shapes
            .iter()
            .filter(|q| q.color == theme::alpha(theme::BADGE_INK, 252))
            .collect();
        ensure!(pills.len() == 2, "missing Watch or Practice plate");
        for (pill, name) in pills.into_iter().zip(["Watch-state", "Practice-state"]) {
            let mut result = Contrast::default();
            let [x, y, a, b] = pill.rect;
            let left = x - a * 0.5;
            // Flat side padding on the actual composited plate, excluding
            // the 1px contour, the corner radius and any text.
            for d in -2..=2 {
                result.sample(
                    false,
                    at((left + 6. * scale) as usize, (y + d as f32) as usize),
                );
            }
            for q in self
                .data
                .iter()
                .filter(|q| q.style[0] < 0. && (q.rect[1] - y).abs() < b * 0.5)
            {
                ensure!(
                    q.style[0] == -1. && q.color[3] == 255,
                    "state glyphs require direct opaque ink"
                );
                let [cx, cy, w, h] = q.rect;
                let origin = [
                    (cx - w * 0.5).round() as usize,
                    (cy - h * 0.5).round() as usize,
                ];
                let u = (q.uv[0] * source.width as f32).round() as usize;
                let v = (q.uv[1] * source.height as f32).round() as usize;
                for i in 0..w as usize {
                    for j in 0..h as usize {
                        if source.pixels[2 * ((v + j) * source.width + u + i)] == 255 {
                            result.sample(true, at(origin[0] + i, origin[1] + j));
                        }
                    }
                }
            }
            result.check(name, bg, w, h)?;
        }
        for (name, ink) in [
            ("PR", theme::INK_2),
            ("gain", theme::MINT),
            ("WR", theme::GOLD),
            ("loss", theme::CORAL),
        ] {
            let mut result = Contrast::default();
            for q in self
                .data
                .iter()
                .filter(|q| q.style[0] == -3. && q.color == ink)
            {
                let [x, y, a, b] = q.rect;
                let left = (x - a * 0.5).round() as usize;
                let top = (y - b * 0.5).round() as usize;
                let u = (q.uv[0] * source.width as f32).round() as usize;
                let v = (q.uv[1] * source.height as f32).round() as usize;
                for i in 0..a as usize {
                    for j in 0..b as usize {
                        let k = 2 * ((v + j) * source.width + u + i);
                        let rgb = at(left + i, top + j);
                        match source.pixels[k..k + 2] {
                            [255, _] => result.sample(true, rgb),
                            [0, 240] => result.sample(false, rgb),
                            _ => (),
                        }
                    }
                }
            }
            result.check(name, bg, w, h)?;
        }
        Ok(())
    }
}

impl Hud {
    /// Exercise the actual layout path with zero or one enabled group, so
    /// incidental text elsewhere cannot satisfy a telemetry assertion.
    pub(crate) fn watch_interactions(&mut self, gpu: &Gpu, g: &mut Game, ui: &mut Interface) {
        use crate::input::{InputOwner, Key};
        use crate::{
            config::ModeHud,
            interface::{ClientModal, studio::Region},
        };
        use winit::keyboard::KeyCode;
        let mode = g.mode();
        let size = self.logical;
        let replay = g.view.playback.is_some();
        let original = g.view;
        let glyphs = |h: &Hud, face: Face, text: &str| {
            assert!(
                h.data
                    .iter()
                    .filter(|q| q.style[0] < 0.)
                    .map(|q| q.uv)
                    .eq(text
                        .chars()
                        .filter(|&c| c != ' ')
                        .map(|ch| h.atlas.glyph(face, ch).uv)),
                "{text}"
            );
        };
        let cycle = |g: &mut Game, ui: &mut Interface, reverse: bool| {
            let k = Key::code(KeyCode::KeyV);
            let e = g
                .controls
                .play_press(k.chord(if reverse { 3 } else { 1 }), g.stance())
                .unwrap();
            ui.event(g, e);
            g.controls.key(k, false);
        };
        g.controls.route(InputOwner::Watch);
        assert_eq!(
            Scrub::visible(g, ui),
            g.view.playback.is_some_and(|p| p.quarters == 0)
        );
        cycle(g, ui, false);
        assert!(ui.cinema());
        if let Some(mut t) = g.view.playback {
            assert_eq!(
                Scrub::hit(g, ui, size, [size[0] * 0.5, size[1] - 76.]),
                None
            );
            t.tick = 0;
            g.view.playback = Some(t);
        } else {
            g.view.focus = Some(carve_net::SessionId(7));
        }
        ui.update(g, std::time::Duration::ZERO);
        assert!(ui.cinema());
        for panel in [ClientModal::Chat, ClientModal::Console] {
            ui.open(g, panel);
            self.prepare(gpu, g, ui);
            assert!(self.visible());
            ui.open(g, ClientModal::Play);
            g.controls.route(InputOwner::Watch);
            self.prepare(gpu, g, ui);
            assert!(ui.cinema() && !self.visible());
        }
        g.view = original;
        cycle(g, ui, false);
        assert_eq!(ui.mode_hud, ModeHud::normal(mode, true).full(mode, true));
        assert_eq!(
            Scrub::visible(g, ui),
            replay && g.view.playback.is_some_and(|p| p.quarters == 0)
        );
        cycle(g, ui, false);
        assert_eq!(ui.mode_hud, ModeHud::normal(mode, true));
        ui.mode_hud = ModeHud {
            show_timer: false,
            show_speed: false,
            show_state: false,
            show_context: false,
            show_split: false,
            show_sync: false,
            show_stage: false,
            show_chat: false,
            ..ModeHud::normal(mode, true)
        };
        self.prepare(gpu, g, ui);
        assert_eq!(self.visible(), Scrub::visible(g, ui));
        if let Some(t) = g.view.playback.as_mut() {
            t.quarters = 4;
        }
        let playing = g.view;
        g.motion.snap(&g.view);
        self.prepare(gpu, g, ui);
        assert!(!self.visible());
        if replay {
            ui.mode_hud.show_state = true;
            use carve_net::watch::{Selector, WatchMeta};
            let old = g.test_meta.take();
            g.view.playback.as_mut().unwrap().quarters = 4;
            g.view.hud.watching.as_mut().unwrap().world = false;
            g.motion.snap(&g.view);
            for selector in [
                Selector::Pr,
                Selector::Rank(1_000_000),
                Selector::Group(3),
                Selector::Next,
                Selector::Archive,
            ] {
                g.test_meta = Some(Box::new(WatchMeta {
                    selector,
                    holder_name: "kuro".try_into().unwrap(),
                    ..Default::default()
                }));
                self.prepare(gpu, g, ui);
                glyphs(self, Face::Small, &format!("REPLAY · {selector} · kuro"));
            }
            g.test_meta = old;
            g.view = playing;
            g.motion.snap(&g.view);
            ui.mode_hud.show_state = false;
        } else {
            ui.mode_hud.show_state = true;
            if mode == carve_sim::Mode::Bhop {
                self.prepare(gpu, g, ui);
                assert_eq!(
                    self.data.last().unwrap().uv,
                    self.atlas.glyph(Face::Small, '…').uv
                );
                let center = size[0] * self.atlas.scale * 0.5;
                assert!(
                    self.data
                        .iter()
                        .all(|q| (q.rect[0] - center).abs() < 185. * self.atlas.scale)
                );
            }
            for (index, name) in ["Runner", "Étoile", "Mika", "Zoë"].into_iter().enumerate() {
                let id = g.focus_target(index).unwrap();
                let board = g.test_scores.as_mut().unwrap();
                let row = board
                    .slots
                    .iter_mut()
                    .flatten()
                    .find(|r| r.session == id)
                    .unwrap();
                row.name = name.try_into().unwrap();
                g.view.focus = Some(id);
                self.prepare(gpu, g, ui);
                glyphs(self, Face::Small, &format!("WATCHING · {name}"));
            }
            g.view.focus = Some(carve_net::SessionId(312785164));
            self.prepare(gpu, g, ui);
            glyphs(self, Face::Small, "WATCHING · #312785164");
            g.view = playing;
            ui.mode_hud.show_state = false;
        }
        ui.mode_hud.show_stage = true;
        for (stage, cp, value, caption) in [
            (1, 4, "4/10", "CP"),
            (1, 5, "5/10", "CP"),
            (3, 0, "S3/7", "STAGE"),
            (4, 0, "S4/7", "STAGE"),
        ] {
            g.view.hud.stages = if cp == 0 { 7 } else { 1 };
            g.view.hud.stage = stage;
            g.view.hud.checkpoints = if cp == 0 { 0 } else { 10 };
            g.view.hud.checkpoint = cp;
            g.motion.snap(&g.view);
            self.prepare(gpu, g, ui);
            assert!(
                self.data.iter().map(|q| q.uv).eq(caption
                    .chars()
                    .map(|c| self.atlas.glyph(Face::Small, c).uv)
                    .chain(value.chars().map(|c| self.atlas.glyph(Face::Label, c).uv)))
            );
        }
        g.view = playing;
        println!(
            "WATCH mode={mode:?} replay={replay} progress=CP4/10,CP5/10,S3/7,S4/7 names={}",
            !replay
        );
        ui.mode_hud.show_stage = false;
        ui.mode_hud.show_sync = true;
        for (sync, jumps, expected) in [(9840, 20, "98.4%"), (0, 1, "0.0%"), (0, 0, "0.0%")] {
            let h = &mut g.view.hud;
            h.sync = sync;
            h.jumps = jumps;
            h.strafes = 0;
            g.motion.snap(&g.view);
            self.prepare(gpu, g, ui);
            let cap = if replay { "RUNSYNC" } else { "SYNC" };
            let values = expected
                .chars()
                .map(|ch| self.atlas.glyph(Face::Label, ch).uv);
            let caption = cap.chars().map(|ch| self.atlas.glyph(Face::Small, ch).uv);
            assert!(self.data.iter().map(|q| q.uv).eq(caption.chain(values)));
        }
        if let Some(t) = g.view.playback.as_mut() {
            t.cin = false;
            g.view.hud.jumps = 90;
            g.view.hud.strafes = 300;
            g.view.hud.sync = 9600;
            g.motion.snap(&g.view);
            self.prepare(gpu, g, ui);
            assert_eq!(
                self.data.last().unwrap().uv,
                self.atlas.glyph(Face::Label, '—').uv
            );
            assert!(
                !self
                    .data
                    .iter()
                    .any(|q| q.uv == self.atlas.glyph(Face::Label, '%').uv)
            );
        }
        g.view = playing;
        g.motion.snap(&g.view);
        ui.mode_hud = ModeHud {
            show_timer: false,
            show_speed: false,
            show_state: false,
            show_context: false,
            show_split: false,
            show_sync: false,
            show_stage: false,
            show_chat: false,
            ..ModeHud::normal(mode, true)
        };
        ui.mode_hud.show_vz = true;
        self.prepare(gpu, g, ui);
        glyphs(self, Face::Label, "↓516");
        let x = self.data[0].rect[0];
        ui.mode_hud.layout.vertical.x = 100;
        self.prepare(gpu, g, ui);
        assert!(
            (self.data[0].rect[0] - x - ui.options.safe_zone.width(size) * 0.1 * self.atlas.scale)
                .abs()
                <= 1.
        );
        ui.edit_hud();
        ui.mode_hud = ModeHud::normal(mode, true).full(mode, true);
        self.prepare(gpu, g, ui);
        ui.submitted(self.geometry(), g, self.viewport);
        for r in [
            Region::Timer,
            Region::State,
            Region::Split,
            Region::Actions,
            Region::Turn,
            Region::Speed,
            Region::Vertical,
            Region::Chat,
            Region::Card,
        ] {
            assert!(ui.frame.boxes[r as usize][2] > 0., "{r:?}");
        }
        assert!(!crate::interface::studio::NAMES.contains(&"Standings"));
        let mut profile = crate::config::Profile::load(None, false).unwrap();
        let boxes = ui.frame.boxes;
        for r in [Region::Actions, Region::Turn, Region::Timer, Region::Split] {
            let [x, y, w, h] = ui.frame.boxes[r as usize];
            ui.studio_press(size, &boxes, [x + w, y + h], &mut profile);
            assert_eq!(ui.studio.selected, r as usize, "corner of {r:?}");
            ui.studio.release();
        }
        let [x, y, w, h] = ui.frame.boxes[Region::Speed as usize];
        let at = [x + w * 0.5, y + h * 0.5];
        ui.studio_press(size, &boxes, at, &mut profile);
        ui.studio_drag(size, [at[0] - size[1] * 0.08, at[1] - size[1] * 0.1]);
        ui.studio.release();
        let visible = ui.frame.boxes;
        // Discard the first layout after the drag. Only a submitted frame
        // may move the hit regions used by pointer events.
        self.prepare(gpu, g, ui);
        assert_eq!(ui.frame.boxes, visible);
        assert_ne!(self.geometry().boxes, visible);
        self.prepare(gpu, g, ui);
        ui.submitted(self.geometry(), g, self.viewport);
        let [u, v, ..] = ui.frame.boxes[Region::Speed as usize];
        assert!((x - u - size[1] * 0.08).abs() < 1. && (y - v - size[1] * 0.1).abs() < 1.);
        ui.close_studio(false);
        g.view = original;
        g.motion.snap(&g.view);
        println!(
            "INTERACTION mode={mode:?} replay={replay} sync=ok clean_modals=ok studio=ok vertical=ok"
        );
    }
}
