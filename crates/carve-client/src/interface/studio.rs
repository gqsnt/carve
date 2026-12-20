//! Positions are fractions of the screen relative to the stock location.
//! One transform per HUD group keeps lettering proportional when resized.
use serde::{Deserialize, Serialize};

use super::{ClientModal, HudView, Intent};
use crate::config::{ModeHud, Profile, SafeZone};
use carve_sim::Mode;
use winit::keyboard::KeyCode;

// One source for stored placement keys, drag order, labels and switches.
macro_rules! regions {
    ($( $name:ident, $caption:literal, $key:ident, $switch:ident; )+) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub(crate) enum Region { $($name,)+ }
        pub const NAMES: &[&str] = &[$($caption,)+];
        pub type Regions = [[f32; 4]; NAMES.len()];
        #[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
        #[serde(default, deny_unknown_fields)]
        pub struct Layout { $(pub $key: Placement,)+ }
        impl Layout {
            pub fn all(&self) -> [Placement; NAMES.len()] { [$(self.$key,)+] }
            fn edit(&mut self, group: usize) -> &mut Placement {
                [$(&mut self.$key,)+][group]
            }
        }
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Toggle { $($name,)+ Jumps, Tint, Progress }
        impl Toggle {
            fn region(self, watching: bool) -> Region {
                match self {
                    Self::Sync if watching => Region::Stage,
                    $(Self::$name => Region::$name,)+
                    Self::Tint => Region::Speed,
                    Self::Jumps | Self::Progress => Region::Split,
                }
            }
            pub(crate) fn label(self) -> &'static str {
                match self {
                    $(Self::$name => $caption,)+
                    Self::Jumps => "Bhop Jumps",
                    Self::Tint => "Speed Tint",
                    Self::Progress => "Keep Stage",
                }
            }
            pub(crate) fn setting(self, m:&mut ModeHud) -> &mut bool {
                match self {
                    $(Self::$name => &mut m.$switch,)+
                    Self::Jumps => &mut m.show_jumps,
                    Self::Tint => &mut m.speed_delta_color,
                    Self::Progress => &mut m.compact_progress,
                }
            }
        }
    };
}
regions! {
    Card, "Map Info", map, show_context;
    Timer, "Timer", timer, show_timer;
    Speed, "Speed", movement, show_speed;
    Chat, "Chat", chat, show_chat;
    Weapon, "Weapon", weapon, show_weapon;
    Vertical, "Vertical", vertical, show_vz;
    Split, "Splits", split, show_split;
    State, "State", state, show_state;
    Widgets, "Widgets", widgets, show_widgets;
    Sync, "Sync", sync, show_sync;
    Actions, "Keys Pad", actions, show_actions;
    Turn, "Turn Rail", turn, show_turn;
    Stage, "Stage / CP", stage, show_stage;
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Placement {
    pub x: i16,
    pub y: i16,
    pub percent: u16,
}
impl Default for Placement {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            percent: 100,
        }
    }
}

impl Placement {
    /// Apply offsets in the same logical safe-zone units that drag() stores.
    /// Both drawing and pointer input use this clamped, uniform transform.
    pub(crate) fn resolve(
        self,
        size: [f32; 2],
        safe: crate::config::SafeZone,
        bounds: [f32; 4],
    ) -> ([f32; 4], f32) {
        let factor = (self.percent as f32 / 100.)
            .min((size[0] - 16.) / bounds[2].max(1.))
            .min((size[1] - 16.) / bounds[3].max(1.));
        let mut rect = [0.; 4];
        for axis in 0..2 {
            let center = bounds[axis] + bounds[axis + 2] * 0.5;
            let half = (bounds[axis + 2] * factor * 0.5).min(size[axis] * 0.5 - 8.);
            let offset = [self.x, self.y][axis] as f32 / 1000.;
            let span = [safe.width(size), size[1]][axis];
            let mut next = (center + span * offset).clamp(half + 8., size[axis] - half - 8.);
            // Drag offsets persist as integer thousandths. Recover the exact
            // horizontal midpoint when it is the nearest representable value.
            if axis == 0 && (next - size[0] * 0.5).abs() <= span * 0.0005 + 0.001 {
                next = size[0] * 0.5;
            }
            rect[axis] = next - half;
            rect[axis + 2] = 2. * half;
        }
        (rect, factor)
    }
}

impl Layout {
    pub(crate) fn vertical_scale(&self) -> f32 {
        f32::from(self.movement.percent) * f32::from(self.vertical.percent) / 10_000.
    }
    pub fn valid(&self) -> bool {
        self.all().iter().all(|p| {
            (-1000..=1000).contains(&p.x)
                && (-1000..=1000).contains(&p.y)
                && (60..=200).contains(&p.percent)
        })
    }
}
#[derive(Clone, Copy, Debug)]
struct Drag {
    at: [f32; 2],
    size: [f32; 2],
    origin_cx: f32,
    start: Placement,
    resize: bool,
}
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub(crate) enum StudioPreview {
    #[default]
    Run,
    Practice,
    Live,
    Replay,
}
impl StudioPreview {
    fn next(self) -> Self {
        match self {
            Self::Run => Self::Practice,
            Self::Practice => Self::Run,
            Self::Live => Self::Replay,
            Self::Replay => Self::Live,
        }
    }
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Run => "Run",
            Self::Practice => "Practice",
            Self::Live => "Live Spectate",
            Self::Replay => "Replay",
        }
    }
}
#[derive(Default)]
pub struct Studio {
    pub selected: usize,
    drag: Option<Drag>,
    pub(crate) snapped: bool,
    target: Option<(Mode, bool)>,
    pub(crate) preview: StudioPreview,
    previous: HudView,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StudioButton {
    Preview,
    Reset,
    Cancel,
    Save,
}

impl StudioButton {
    pub(crate) const ALL: [Self; 4] = [Self::Preview, Self::Reset, Self::Cancel, Self::Save];
    pub(crate) fn bounds(self, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
        match self {
            Self::Preview => [x + 18., y + 61., 216., 30.],
            Self::Reset => [x + 18., y + h - 46., 120., 32.],
            Self::Cancel => [x + w - 260., y + h - 46., 118., 32.],
            Self::Save => [x + w - 134., y + h - 46., 116., 32.],
        }
    }
}

impl Studio {
    pub(crate) fn mode(&self) -> Option<Mode> {
        self.target.map(|(mode, _)| mode)
    }
    pub(crate) fn watching(&self) -> bool {
        matches!(self.target, Some((_, true)))
    }
    pub(crate) fn toggles(&self) -> impl Iterator<Item = Toggle> {
        use Toggle::*;
        let common = [Timer, Speed, Vertical, Split, State, Actions, Turn];
        let rest: &[Toggle] = if self.watching() {
            &[Stage, Sync, Card, Chat]
        } else {
            &[Jumps, Sync, Weapon, Widgets, Chat, Tint, Progress]
        };
        common.into_iter().chain(rest.iter().copied())
    }

    pub(crate) fn panel(&self, [w, h]: [f32; 2]) -> [f32; 4] {
        let width = (w - 32.).min(488.);
        [
            w - width - 18.,
            (h * 0.03).min(22.),
            width,
            if self.watching() { 250. } else { 280. },
        ]
    }
    pub(crate) fn cell(&self, size: [f32; 2], index: usize) -> [f32; 4] {
        let [x, y, w, _] = self.panel(size);
        let width = (w - 32.) / 4.;
        [
            x + 18. + width * (index % 4) as f32,
            y + 103. + 30. * (index / 4) as f32,
            width - 5.,
            25.,
        ]
    }
    fn switch(&self, size: [f32; 2], [x, y]: [f32; 2]) -> Option<Toggle> {
        self.toggles().enumerate().find_map(|(i, t)| {
            let [u, v, w, h] = self.cell(size, i);
            ((u..u + w).contains(&x) && (v..v + h).contains(&y)).then_some(t)
        })
    }
    pub fn hit(boxes: &Regions, [x, y]: [f32; 2]) -> Option<usize> {
        // A neighbour's grab margin can overlap a visible resize handle
        // (e.g. the Actions pad directly above the turn rail).
        boxes
            .iter()
            .enumerate()
            .filter_map(|(i, &[u, v, w, h])| {
                let (dx, dy) = (x - (u + w), y - (v + h));
                let handle = (-7. ..=5.).contains(&dx) && (-7. ..=5.).contains(&dy);
                let inside = x >= u && y >= v && dx <= 0. && dy <= 0.;
                (w > 0. && x >= u - 6. && y >= v - 6. && dx <= 8. && dy <= 8.)
                    .then_some((handle, inside, i))
            })
            .max()
            .map(|(_, _, i)| i)
    }
    pub fn press(&mut self, boxes: &Regions, layout: Layout, at: [f32; 2]) {
        let Some(i) = Self::hit(boxes, at) else {
            self.drag = None;
            return;
        };
        self.snapped = false;
        self.selected = i;
        let [x, y, w, h] = boxes[i];
        self.drag = Some(Drag {
            at,
            origin_cx: x + w * 0.5,
            size: [w, h],
            start: layout.all()[i],
            resize: at[0] > x + w - 15. && at[1] > y + h - 15.,
        });
    }
    pub fn release(&mut self) {
        self.drag = None;
        self.snapped = false;
    }
    pub fn drag(&mut self, layout: &mut Layout, size: [f32; 2], safe: SafeZone, [x, y]: [f32; 2]) {
        let Some(d) = self.drag else { return };
        let p = layout.edit(self.selected);
        let mut dx = x - d.at[0];
        let mut dy = y - d.at[1];
        if d.resize {
            let [u, v] = d.size;
            let ratio = 1. + (u * dx + v * dy) / (u * u + v * v).max(1.);
            p.percent = (d.start.percent as f32 * ratio).round().clamp(60., 200.) as u16;
            let grow = p.percent as f32 / d.start.percent.max(1) as f32 - 1.;
            dx = u * grow * 0.5;
            dy = v * grow * 0.5;
        }
        let center_delta = size[0] * 0.5 - d.origin_cx;
        self.snapped = !d.resize && (dx - center_delta).abs() <= 10.;
        if self.snapped {
            dx = center_delta;
        }
        let offset = |d: i16, delta: f32, size: f32| {
            (d as f32 + delta * 1000. / size.max(1.))
                .round()
                .clamp(-1000., 1000.) as i16
        };
        p.x = offset(d.start.x, dx, safe.width(size));
        p.y = offset(d.start.y, dy, size[1]);
    }
    pub fn scale(&mut self, layout: &mut Layout, delta: f64) {
        if delta != 0. && self.drag.is_none() {
            let p = layout.edit(self.selected);
            p.percent = p
                .percent
                .saturating_add_signed(if delta > 0. { 5 } else { -5 })
                .clamp(60, 200);
        }
    }
}

impl super::Interface {
    /// The caller resolves the current hudstudio chord through Bindings.
    /// No other gameplay binding (including hudview) runs during editing.
    pub fn studio_key(
        &mut self,
        key: KeyCode,
        rebound: bool,
        repeat: bool,
        profile: &mut Profile,
    ) -> Intent {
        use KeyCode::*;
        if !self.in_studio() || repeat {
            return Intent::None;
        }
        let button = match key {
            Escape => StudioButton::Cancel,
            _ if rebound => StudioButton::Cancel,
            Home => StudioButton::Reset,
            Enter | NumpadEnter => StudioButton::Save,
            _ => return Intent::None,
        };
        self.studio_action(button, profile)
    }

    fn studio_action(&mut self, button: StudioButton, profile: &mut Profile) -> Intent {
        let Some((mode, watch)) = self.studio.target else {
            return Intent::None;
        };
        self.studio.release();
        match button {
            StudioButton::Preview => self.studio.preview = self.studio.preview.next(),
            StudioButton::Reset => {
                self.mode_hud = ModeHud::normal(mode, watch);
                self.studio.selected = Region::Speed as usize;
            }
            StudioButton::Cancel => self.close_studio(false),
            StudioButton::Save => match self.save_studio(profile) {
                Ok(()) => {
                    profile.flush();
                    self.message("HUD layout saved");
                }
                Err(e) => self.message(&e.to_string()),
            },
        }
        if self.in_studio() {
            Intent::None
        } else {
            Intent::Resume
        }
    }

    pub(crate) fn edit_hud(&mut self) {
        if self.in_studio() {
            return;
        }
        self.modal = ClientModal::Studio;
        self.studio = Studio {
            target: Some((self.mode, self.watching)),
            previous: self.hud_view,
            preview: if self.watching {
                StudioPreview::Live
            } else {
                StudioPreview::Run
            },
            selected: Region::Speed as usize,
            ..Default::default()
        };
        self.set_view(HudView::Normal);
    }

    pub fn studio_press(
        &mut self,
        size: [f32; 2],
        boxes: &Regions,
        at: [f32; 2],
        profile: &mut Profile,
    ) -> Intent {
        if !self.in_studio() {
            return Intent::None;
        }
        let contains =
            |[x, y, w, h]: [f32; 4]| (x..x + w).contains(&at[0]) && (y..y + h).contains(&at[1]);
        let panel = self.studio.panel(size);
        if !contains(panel) {
            self.studio.press(boxes, self.mode_hud.layout, at);
        } else if let Some(toggle) = self.studio.switch(size, at) {
            self.studio_toggle(toggle);
        } else if let Some(button) = StudioButton::ALL
            .into_iter()
            .find(|b| contains(b.bounds(panel)))
        {
            return self.studio_action(button, profile);
        }
        Intent::None
    }

    pub fn studio_drag(&mut self, size: [f32; 2], at: [f32; 2]) {
        self.studio
            .drag(&mut self.mode_hud.layout, size, self.options.safe_zone, at);
    }

    pub fn studio_toggle(&mut self, toggle: Toggle) {
        if self.in_studio() {
            self.studio.selected = toggle.region(self.studio.watching()) as usize;
            let option = toggle.setting(&mut self.mode_hud);
            *option = !*option;
        }
    }

    fn save_studio(&mut self, profile: &mut Profile) -> anyhow::Result<()> {
        let Some(target) = self.studio.target else {
            return Ok(());
        };
        profile.update(|cfg| {
            let dest = match target {
                (Mode::Surf, false) => &mut cfg.hud.surf,
                (Mode::Bhop, false) => &mut cfg.hud.bhop,
                (Mode::Surf, true) => &mut cfg.hud.spectate_surf,
                (Mode::Bhop, true) => &mut cfg.hud.spectate_bhop,
            };
            *dest = self.mode_hud;
            Ok(())
        })?;
        self.close_studio(true);
        Ok(())
    }

    pub(crate) fn close_studio(&mut self, save: bool) {
        if let Some((_, watching)) = self.studio.target {
            if save {
                if watching {
                    self.watch_hud = self.mode_hud;
                } else {
                    self.play_hud = self.mode_hud;
                }
            }
            self.hud_view = if save {
                HudView::Normal
            } else {
                self.studio.previous
            };
            self.studio = Default::default();
            self.modal = ClientModal::Play;
            self.resolve_hud();
        }
    }
}

#[cfg(test)]
mod tests;
