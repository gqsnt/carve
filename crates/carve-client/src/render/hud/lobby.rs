macro_rules! caption {
    ($($arg:tt)*) => {{
        use std::fmt::Write as _;
        let mut s = arrayvec::ArrayString::<320>::new();
        let _ = write!(s,$($arg)*);
        s
    }};
}
mod pages;
use super::*;
use crate::{
    lobby::{Action, HOME, Hit, Lobby},
    options::Page,
};
use Face::*;
use anyhow::ensure;

use theme::{GOLD, INK as WHITE, INK_2 as DULL, MINT};
const INK: Color = [7, 28, 40, 255];

const LINE: Color = [159, 195, 217, 52];

/// Only the submitted layout may replace the click targets. Preparing a
/// second frame (including a discarded frame) never edits the live menu.
#[derive(Default)]
pub(super) struct MenuOutput {
    hits: Vec<Hit>,
    selected: usize,
    offset: usize,
    visible: usize,
}

struct Menu<'a> {
    source: &'a Lobby,
    out: &'a mut MenuOutput,
}

impl std::ops::Deref for Menu<'_> {
    type Target = Lobby;
    fn deref(&self) -> &Lobby {
        self.source
    }
}

impl MenuOutput {
    fn begin<'a>(&'a mut self, source: &'a Lobby) -> Menu<'a> {
        self.hits.clear();
        self.selected = source.selected;
        self.offset = source.offset;
        self.visible = source.visible;
        Menu { source, out: self }
    }

    fn publish(&mut self, menu: &mut Lobby) {
        std::mem::swap(&mut self.hits, &mut menu.hits);
        menu.selected = self.selected;
        menu.offset = self.offset;
        menu.visible = self.visible;
    }
}

impl Hud {
    pub(crate) fn publish_settings(&mut self, menu: &mut Lobby) {
        self.menu.publish(menu);
    }

    pub fn set_labels(&mut self, labels: [String; 6]) {
        self.labels = labels;
    }

    /// Blend settings over the current level with the play atlas. No second
    /// scene, render target, font upload or GPU pipeline is needed.
    pub fn prepare_settings(&mut self, gpu: &Gpu, menu: &Lobby) -> Result<()> {
        ensure!(menu.has_session(), "expected in-game settings");
        self.data.clear();
        let mut c = Canvas {
            data: &mut self.data,
            a: &self.atlas,
            size: self.logical,
            halo: false,
            field: None,
        };
        let [w, h] = self.logical;
        c.rect([0., 0., w, h], 0., theme::alpha(theme::BACKDROP, 239));
        let mut layout = self.menu.begin(menu);
        if !c.confirm_link(&mut layout) {
            c.pages(&mut layout);
        }
        c.confirmation(menu.live.confirmation);
        ensure!(c.data.len() < LIMIT, "settings overlay is full");
        self.upload_quads(gpu);
        Ok(())
    }

    pub fn menu_frame(
        &mut self,
        gpu: &Gpu,
        menu: &mut Lobby,
        color: &TextureView,
        depth: &TextureView,
    ) -> Result<SubmissionIndex> {
        self.prepare_menu(gpu, menu)?;
        let id = self.submit_menu(gpu, color, depth)?;
        self.publish_settings(menu);
        Ok(id)
    }

    pub(crate) fn prepare_menu(&mut self, gpu: &Gpu, menu: &Lobby) -> Result<()> {
        ensure!(self.aspect.is_some(), "menu atlas not loaded");
        self.data.clear();
        let mut c = Canvas {
            data: &mut self.data,
            a: &self.atlas,
            size: self.logical,
            halo: false,
            field: None,
        };
        let [w, h] = self.logical;
        let [x, y] = [w * self.atlas.scale, h * self.atlas.scale];
        c.add(Quad {
            rect: [0.5 * x, 0.5 * y, x, y],
            uv: [0., 0., 1., 1.],
            style: [-2., 0., 1., 0.],
            color: if menu.loading.is_some() {
                [0, 0, 0, 0]
            } else {
                theme::alpha(theme::BACKDROP, 205)
            },
        });
        let mut layout = self.menu.begin(menu);
        if !c.confirm_link(&mut layout) {
            c.landing(&mut layout);
        }
        ensure!(c.data.len() < LIMIT, "menu overlay is full");
        self.upload_quads(gpu);
        Ok(())
    }

    pub(crate) fn submit_menu(
        &self,
        gpu: &Gpu,
        color: &TextureView,
        depth: &TextureView,
    ) -> Result<SubmissionIndex> {
        let mut enc = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = crate::render::begin(&mut enc, color, depth);
            self.draw(&mut pass);
        }
        gpu.submit(enc)
    }
}

const ALERT: Color = [255, 151, 131, 255];
const PAPER: Color = [11, 24, 39, 243];

impl Canvas<'_> {
    fn confirm_link(&mut self, m: &mut Menu<'_>) -> bool {
        let Some(link) = m.question else { return false };
        let [w, h] = self.size;
        self.rect([0., 0., w, h], 0., [4, 11, 21, 155]);
        let l = (w - 20.).min(506.);
        let x = (w - l) * 0.5;
        let addr = link.address.to_string();
        let cols = ((l - 48.) / self.width(Mono, "W").max(1.)).max(1.) as usize;
        let extra = addr.len().div_ceil(cols).saturating_sub(1) as f32 * 21.;
        let y = (h - 214. - extra) * 0.5;
        self.rect([x, y, l, 214. + extra], 16., PAPER);
        self.text(Small, "CARVE    /    INVITATION", x + 24., y + 26., MINT);
        self.text(Label, link.label(), x + 24., y + 58., WHITE);
        // Endpoints are ASCII. Never truncate the suffix in the trust prompt.
        for (i, line) in addr.as_bytes().chunks(cols).enumerate() {
            self.text(
                Mono,
                std::str::from_utf8(line).unwrap_or_default(),
                x + 24.,
                y + 91. + i as f32 * 21.,
                WHITE,
            );
        }
        let y = y + extra;
        let msg = if m.has_session() {
            "Connecting will leave your current session."
        } else {
            "This address is outside your favorites. Do you trust it?"
        };
        self.text(Body, self.fit(Body, msg, l - 44.), x + 24., y + 122., DULL);
        for (i, title) in ["Esc    Cancel", "Enter    Connect"].iter().enumerate() {
            let width = (l - 60.) * 0.5;
            let bounds = [x + 24. + (width + 12.) * i as f32, y + 152., width, 40.];
            let action = Action::Confirm(i == 1);
            let fill = if m.hover == Some(action) {
                WHITE
            } else if i == 1 {
                MINT
            } else {
                LINE
            };
            self.rect(bounds, 7., fill);
            self.center(
                Body,
                title,
                bounds[0] + width * 0.5,
                y + 172.,
                if fill == LINE { WHITE } else { INK },
            );
            m.out.hits.push(Hit { bounds, action });
        }
        true
    }

    fn map_help(&mut self, m: &mut Menu<'_>) {
        let Some(problem) = &m.map_issue else { return };
        let [w, h] = self.size;
        let width = (w - 32.).min(796.);
        let col = width - 72.;
        let left = (w - width) * 0.5;
        let x = left + 36.;
        let split = self.width(Mono, &problem.expected) > col;
        let hashes = 1 + usize::from(problem.supplement.is_some());
        let hash_h = if split { 77. } else { 57. };
        let block = hash_h * hashes as f32;
        let height = 355. + block + 23. * problem.searched.len() as f32;
        let top = (h - height) * 0.5;
        self.rect([0., 0., w, h], 0., [4, 11, 21, 159]);
        self.rect([left, top, width, height], 17., PAPER);
        self.text(Small, "CARVE    /    MAP LIBRARY", x, top + 34., MINT);
        self.text(Title, problem.title(), x, top + 80., WHITE);
        let name = format!("{}.bsp", problem.map);
        self.text(Link, self.fit(Link, &name, col), x, top + 124., GOLD);
        self.text(
            Body,
            "Use the server's version of this map from your CS:S installation.",
            x,
            top + 166.,
            WHITE,
        );
        self.text(
            Body,
            "Set maps_dir in client.toml to its folder, then reconnect.",
            x,
            top + 191.,
            DULL,
        );
        let mut y = top + 237.;
        for (label, hash) in [
            ("EXPECTED MAP SHA-256", Some(&problem.expected)),
            ("EXPECTED COLLISION SHA-256", problem.supplement.as_ref()),
        ] {
            let Some(hex) = hash else { continue };
            self.text(Small, label, x, y, MINT);
            // Both strings are complete ASCII hex digests from the server manifest.
            for (i, line) in hex
                .as_bytes()
                .chunks(if split { 32 } else { 64 })
                .enumerate()
            {
                self.text(
                    Mono,
                    std::str::from_utf8(line).unwrap_or_default(),
                    x,
                    y + 24. + 20. * i as f32,
                    WHITE,
                );
            }
            y += hash_h;
        }
        self.text(Small, "CHECKED ON THIS COMPUTER", x, y + 4., MINT);
        for path in &problem.searched {
            y += 23.;
            let mut shown = path.as_str();
            if self.width(Mono, shown) > col {
                let n = self.fit(Mono, shown, col - 23.).chars().count();
                shown = &shown[shown
                    .char_indices()
                    .rev()
                    .nth(n.saturating_sub(1))
                    .map_or(0, |(i, _)| i)..];
                self.text(Mono, "…", x, y + 7., DULL);
                self.text(Mono, shown, x + 17., y + 7., DULL);
            } else {
                self.text(Mono, shown, x, y + 7., DULL);
            }
        }
        let bounds = [left + width - 198., top + height - 74., 162., 46.];
        let action = Action::Back;
        self.rect(
            bounds,
            9.,
            if m.hover == Some(action) { WHITE } else { MINT },
        );
        self.center(Body, "Esc    Back", bounds[0] + 81., bounds[1] + 23., INK);
        m.out.hits.push(Hit { bounds, action });
    }

    fn landing(&mut self, m: &mut Menu<'_>) {
        if m.map_issue.is_some() {
            self.map_help(m);
            return;
        }
        let [w, h] = self.size;
        if let Some(label) = &m.loading {
            let x = (w * 0.082).clamp(56., 210.);
            let y = h * 0.5;
            self.brand(x, y - 97., true);
            self.text(Body, "LOADING", x + 5., y - 6., MINT);
            self.text(
                Title,
                self.fit(Title, label, w * 0.47),
                x + 5.,
                y + 40.,
                WHITE,
            );
            let tx = self.cap(x, h - 45., "ESC");
            self.text(Body, "Cancel", tx, h - 45., DULL);
            return;
        }
        self.pages(m);
        if m.console.modal == crate::interface::ClientModal::Console {
            self.rect([0., 0., w, h], 0., [0, 6, 14, 177]);
            self.console(&m.console);
        }
    }

    pub(super) fn line(&mut self, a: [f32; 2], b: [f32; 2], stroke: f32, color: Color) {
        let (x, y) = (b[0] - a[0], b[1] - a[1]);
        let len = x.hypot(y) + stroke;
        self.shape(
            [
                (a[0] + b[0] - len) * 0.5,
                (a[1] + b[1] - stroke) * 0.5,
                len,
                stroke,
            ],
            stroke * 0.5,
            0.,
            y.atan2(x),
            color,
        );
    }
    fn ring(&mut self, x: f32, y: f32, r: f32, s: f32, c: Color) {
        self.shape([x - r, y - r, 2. * r, 2. * r], r, s, 0., c);
    }
    fn arrow(&mut self, x: f32, y: f32, len: f32, c: Color) {
        let a = x + len * 0.5;
        self.line([a - len, y], [a, y], 2.2, c);
        self.line([a - 6., y - 6.], [a, y], 2.2, c);
        self.line([a - 6., y + 6.], [a, y], 2.2, c);
    }

    fn star(&mut self, x: f32, y: f32, r: f32, color: Color) {
        let point = |i: usize| {
            let angle = i as f32 * std::f32::consts::TAU / 10.;
            let r = if i.is_multiple_of(2) { r } else { r * 0.51 };
            [x + angle.sin() * r, y - angle.cos() * r]
        };
        for i in 0..10 {
            self.line(point(i), point(i + 1), 2.1, color);
        }
    }

    fn symbol(&mut self, i: usize, x: f32, y: f32, c: Color) {
        match i {
            0 => {
                self.line([x - 6., y - 10.], [x - 6., y + 10.], 2.7, c);
                self.line([x - 6., y - 10.], [x + 10., y], 2.7, c);
                self.line([x - 6., y + 10.], [x + 10., y], 2.7, c);
            }
            1 => self.star(x, y, 12., c),
            2 => {
                for t in [-4.6, 4.6] {
                    self.shape(
                        [x + t - 8., y - t - 5.3, 16., 10.6],
                        5.3,
                        2.1,
                        -std::f32::consts::FRAC_PI_4,
                        c,
                    );
                }
                self.line([x - 4., y + 4.], [x + 4., y - 4.], 2.1, c);
            }
            3 => {
                for (offset, bar) in [(-7., -4.), (0., 5.), (7., -2.)] {
                    let v = y + offset;
                    self.line([x - 10., v], [x + bar - 3., v], 1.9, c);
                    self.line([x + bar + 3., v], [x + 10., v], 1.9, c);
                    self.ring(x + bar, v, 3.8, 1.9, c);
                }
            }
            4 => {
                let p = |i| {
                    let a = 0.56 + i as f32 * (std::f32::consts::TAU - 1.12) / 21.;
                    [x + 9.4 * a.sin(), y + 0.9 - 9.4 * a.cos()]
                };
                for n in 0..21 {
                    self.line(p(n), p(n + 1), 2.3, c);
                }
                self.line([x, y - 11.], [x, y - 1.], 2.4, c);
            }
            _ => (),
        }
    }
    fn hit(&mut self, m: &mut Menu<'_>, bounds: [f32; 4], action: Action) -> bool {
        m.out.hits.push(Hit { bounds, action });
        m.hover == Some(action)
    }

    fn brand(&mut self, x: f32, y: f32, large: bool) {
        let s = if large { 1. } else { 0.52 };
        let line = |c: &mut Canvas<'_>, a: f32, b: f32, angle: f32, length: f32, color| {
            c.shape(
                [x + a * s, y + b * s, length * s, 11.8 * s],
                2.4 * s,
                0.,
                angle,
                color,
            );
        };
        line(self, 0., -18., -0.64, 49., MINT);
        line(self, 0., 6., 0.64, 49., MINT);
        line(self, 30., -5., -0.64, 29., WHITE);
        let mut at = x + s * 71.;
        for ch in ["c", "a", "r", "v", "e"] {
            let f = if large { Brand } else { Title };
            self.text(f, ch, at, y - s * 6.2, WHITE);
            if let Some(g) = self.data.last_mut() {
                g.style[1] = 0.175;
            }
            at += self.width(f, ch) - s * 3.1;
        }
    }

    fn cap(&mut self, x: f32, y: f32, name: &str) -> f32 {
        let width = (self.width(Small, name) + 15.).max(26.);
        self.rect([x, y - 12., width, 24.], 5., [5, 17, 30, 190]);
        self.shape([x, y - 12., width, 24.], 5., 1., 0., [191, 211, 219, 126]);
        self.center(Small, name, x + width * 0.5, y, WHITE);
        x + width + 9.
    }
}
