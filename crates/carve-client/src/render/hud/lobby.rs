macro_rules! caption {
    ($($arg:tt)*) => {{
        use std::fmt::Write as _;
        let mut s = arrayvec::ArrayString::<320>::new();
        let _ = write!(s,$($arg)*);
        s
    }};
}
mod dialog;
mod pages;
use super::*;
use crate::{
    lobby::{Action, Directory, Hit, Lobby},
    options::Page,
};
use Face::*;
use anyhow::ensure;

use theme::{GOLD, INK as WHITE, INK_2 as DULL, MINT};
const INK: Color = [7, 28, 40, 255];

pub(super) const GLASS: Color = [8, 23, 40, 237];
const LINE: Color = [159, 195, 217, 52];

/// Only the submitted layout may replace the click targets. Preparing a
/// second frame (including a discarded frame) never edits the live menu.
#[derive(Default)]
pub struct MenuOutput {
    pub(crate) hits: Vec<Hit>,
    pub(crate) selected: usize,
    pub(crate) offset: usize,
    pub(crate) visible: usize,
    pub(crate) max_scroll: usize,
    stamp: MenuStamp,
}

#[derive(Default, PartialEq, Eq)]
struct MenuStamp {
    viewport: [u32; 2],
    revision: u64,
    scene: Option<(u32, u32, u64)>,
    selection: (usize, usize),
    page: Option<Page>,
}

impl MenuStamp {
    fn new(menu: &Lobby, viewport: [u32; 2], game: Option<&Game>) -> Self {
        Self {
            viewport,
            revision: menu.geometry_revision,
            scene: game.map(|g| {
                (
                    g.view.world_epoch,
                    g.view.view_epoch,
                    g.controls.generation(),
                )
            }),
            selection: (menu.selected, menu.offset),
            page: Some(menu.page),
        }
    }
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
    pub(super) fn new() -> Self {
        Self {
            hits: Vec::with_capacity(crate::lobby::MENU_HITS),
            ..Default::default()
        }
    }

    fn begin<'a>(
        &'a mut self,
        source: &'a Lobby,
        viewport: [u32; 2],
        game: Option<&Game>,
    ) -> Menu<'a> {
        self.stamp = MenuStamp::new(source, viewport, game);
        self.hits.clear();
        self.max_scroll = 0;
        self.selected = source.selected;
        self.offset = source.offset;
        self.visible = source.visible;
        Menu { source, out: self }
    }

    pub(crate) fn current(&self, menu: &Lobby, viewport: [u32; 2], game: Option<&Game>) -> bool {
        self.stamp == MenuStamp::new(menu, viewport, game)
    }
}

impl Hud {
    pub(crate) fn menu_geometry(&self) -> &MenuOutput {
        &self.menu
    }

    /// Blend settings over the current level with the play atlas. No second
    /// scene, render target, font upload or GPU pipeline is needed.
    pub fn prepare_settings(
        &mut self,
        gpu: &Gpu,
        menu: &Lobby,
        g: &crate::game::Game,
        ui: &crate::interface::Interface,
    ) -> Result<()> {
        ensure!(menu.has_session(), "expected in-game settings");
        self.data.clear();
        let mut c = Canvas {
            dropped: &mut self.dropped,
            data: &mut self.data,
            a: &self.atlas,
            size: self.logical,
            halo: false,
            field: None,
        };
        let [w, h] = self.logical;
        c.rect([0., 0., w, h], 0., theme::alpha(theme::BACKDROP, 18));
        if menu.tool() == Some(crate::lobby::Tool::Ssj) && menu.dialog.is_none() {
            c.halo = true;
            c.message(g, ui);
        }
        let mut layout = self.menu.begin(menu, self.viewport, Some(g));
        c.pages(&mut layout);
        if menu.dialog.is_none() {
            c.confirmation(menu.live.confirmation);
        }
        ensure!(c.data.len() < LIMIT, "settings overlay is full");
        self.upload_quads(gpu);
        Ok(())
    }

    pub fn menu_frame(
        &mut self,
        gpu: &Gpu,
        menu: &Lobby,
        color: &TextureView,
        depth: &TextureView,
    ) -> Result<(SubmissionIndex, &MenuOutput)> {
        self.prepare_menu(gpu, menu)?;
        let id = self.submit_menu(gpu, color, depth)?;
        Ok((id, self.menu_geometry()))
    }

    pub(crate) fn prepare_menu(&mut self, gpu: &Gpu, menu: &Lobby) -> Result<()> {
        ensure!(self.aspect.is_some(), "menu atlas not loaded");
        self.data.clear();
        let mut c = Canvas {
            dropped: &mut self.dropped,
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
            color: if menu.dialog.is_some() {
                [0, 0, 0, 0]
            } else {
                theme::alpha(theme::BACKDROP, 78)
            },
        });
        let mut layout = self.menu.begin(menu, self.viewport, None);
        c.pages(&mut layout);
        if menu.dialog.is_none()
            && let Some(pane) = menu.console()
        {
            c.rect([0., 0., w, h], 0., [0, 6, 14, 177]);
            c.console(
                pane,
                menu.options.profile.data.hud.options.console_height,
                None,
            );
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

    fn hit(&mut self, m: &mut Menu<'_>, bounds: [f32; 4], action: Action) -> bool {
        m.out.hits.push(Hit { bounds, action });
        m.hover == Some(action)
    }

    fn cap(&mut self, x: f32, y: f32, name: &str) -> f32 {
        let width = (self.width(Small, name) + 15.).max(26.);
        self.rect([x, y - 12., width, 24.], 5., [5, 17, 30, 190]);
        self.shape([x, y - 12., width, 24.], 5., 1., 0., [191, 211, 219, 126]);
        self.center(Small, name, x + width * 0.5, y, WHITE);
        x + width + 9.
    }
}
