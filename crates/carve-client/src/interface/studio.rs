//! Positions are fractions of the screen relative to the stock location.
//! One transform per HUD group keeps lettering proportional when resized.
use serde::{Deserialize, Serialize};

use super::{Intent, Panel, WatchView};
use crate::config::{ModeHud, Profile};
use carve_sim::Mode;
use winit::keyboard::KeyCode;

// One source for stored placement keys, drag order, labels and switches.
// Keep the original five placement keys readable by existing profiles.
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
        pub enum Toggle { $($name,)+ Efficiency, Tint, Progress }
        impl Toggle {
            pub const ALL: &[Self] = &[$(Self::$name,)+ Self::Efficiency, Self::Tint, Self::Progress];
            pub(crate) fn label(self) -> &'static str {
                match self {
                    $(Self::$name => $caption,)+
                    Self::Efficiency => "Efficiency",
                    Self::Tint => "Speed tint",
                    Self::Progress => "Progress",
                }
            }
            pub(crate) fn setting(self, m:&mut ModeHud) -> &mut bool {
                match self {
                    $(Self::$name => &mut m.$switch,)+
                    Self::Efficiency => &mut m.show_efficiency,
                    Self::Tint => &mut m.speed_delta_color,
                    Self::Progress => &mut m.compact_progress,
                }
            }
        }
    };
}
regions! {
    Card, "Context", map, show_context;
    Timer, "Timer", timer, show_timer;
    Speed, "Speed", movement, show_speed;
    Chat, "Chat", chat, show_chat;
    Weapon, "Weapon", weapon, show_weapon;
    Vertical, "Vertical", vertical, show_vz;
    Split, "Splits", split, show_split;
    State, "State", state, show_state;
    Finish, "Finish", finish, show_finish;
    Ssj, "SSJ", ssj, show_ssj;
    Keys, "Keys", keys, show_keypresses;
    Trainer, "Trainer", trainer, show_strafetrainer;
    Stats, "Jumps", stats, show_jumps;
    Standings, "Standings", standings, show_standings;
    Group, "Group", group, show_group;
    Saves, "Saves", saves, show_saves;
    Crosshair, "Crosshair", crosshair, show_crosshair;
    Sync, "Sync", sync, show_sync;
    Actions, "Actions", actions, show_actions;
    Turn, "Turn dot", turn, show_turn;
    Stage, "Progress", stage, show_stage;
    Scrub, "Scrub", scrub, show_scrub;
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
            let next = (center + span * offset).clamp(half + 8., size[axis] - half - 8.);
            rect[axis] = next - half;
            rect[axis + 2] = 2. * half;
        }
        (rect, factor)
    }
}

impl Layout {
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
    start: Placement,
    resize: bool,
}
#[derive(Default)]
pub struct Studio {
    pub active: bool,
    pub selected: usize,
    drag: Option<Drag>,
    target: Option<(Mode, bool)>,
    previous: WatchView,
    hud_was_on: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresetButton {
    Broadcast,
    Full,
    Clear,
}

impl PresetButton {
    pub(crate) const ALL: [Self; 3] = [Self::Broadcast, Self::Full, Self::Clear];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Broadcast => "Reset Broadcast",
            Self::Full => "Copy Full",
            Self::Clear => "Clear All",
        }
    }
    pub(crate) fn bounds(self, [x, y, w, _]: [f32; 4]) -> [f32; 4] {
        let width = (w - 32.) / 3.;
        [
            x + 18. + width * self as usize as f32,
            y + 197.,
            width - 5.,
            30.,
        ]
    }
}

impl Studio {
    pub(crate) fn watching(&self) -> bool {
        matches!(self.target, Some((_, true)))
    }
    pub(crate) fn toggles(&self) -> impl Iterator<Item = Toggle> {
        use Toggle::*;
        Toggle::ALL
            .iter()
            .copied()
            .filter(|item| match self.target {
                Some((_, true)) => matches!(
                    item,
                    Timer
                        | Speed
                        | State
                        | Split
                        | Chat
                        | Vertical
                        | Trainer
                        | Standings
                        | Crosshair
                        | Sync
                        | Actions
                        | Turn
                        | Stage
                        | Scrub
                        | Card
                ),
                _ => !matches!(item, Actions | Turn | Stage | Scrub),
            })
    }

    pub(crate) fn panel(&self, [w, h]: [f32; 2]) -> [f32; 4] {
        let width = (w - 32.).min(488.);
        // Leave the compact live standings and the entire score bug reachable.
        let top = if self.watching() && h >= 580. {
            0.035 * h + 94.
        } else {
            h * 0.05
        };
        [w - width - (w * 0.025).min(55.), top, width, 278.]
    }
    pub(crate) fn cell(&self, size: [f32; 2], index: usize) -> [f32; 4] {
        let [x, y, w, _] = self.panel(size);
        let width = (w - 32.) / 4.;
        [
            x + 18. + width * (index % 4) as f32,
            y + 64. + 30. * (index / 4) as f32,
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
        self.selected = i;
        let [x, y, w, h] = boxes[i];
        self.drag = Some(Drag {
            at,
            size: [w, h],
            start: layout.all()[i],
            resize: at[0] > x + w - 15. && at[1] > y + h - 15.,
        });
    }
    pub fn release(&mut self) {
        self.drag = None;
    }
    pub fn drag(&self, layout: &mut Layout, [w, h]: [f32; 2], [x, y]: [f32; 2]) {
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
        let offset = |d: i16, delta: f32, size: f32| {
            (d as f32 + delta * 1000. / size.max(1.))
                .round()
                .clamp(-1000., 1000.) as i16
        };
        p.x = offset(d.start.x, dx, w);
        p.y = offset(d.start.y, dy, h);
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
    /// Called only on focused key presses. Studio exclusively owns input
    /// until cancellation or a successful profile update.
    pub fn studio_key(
        &mut self,
        key: KeyCode,
        ctrl: bool,
        repeat: bool,
        profile: &mut Profile,
    ) -> Option<Intent> {
        use KeyCode::*;
        if !self.studio.active {
            return (self.panel == Panel::Play && ctrl && !repeat && key == F7)
                .then_some(Intent::Studio);
        }
        if !repeat {
            match key {
                F7 | Enter | NumpadEnter => match self.save_studio(profile) {
                    Ok(()) => self.message("HUD layout saved"),
                    Err(e) => self.message(&e.to_string()),
                },
                Home => self.mode_hud.layout = Default::default(),
                Escape => self.close_studio(false),
                _ => {}
            }
        }
        Some(if self.studio.active {
            Intent::None
        } else {
            profile.flush();
            Intent::Resume
        })
    }

    pub fn edit_hud(&mut self) {
        if self.studio.active {
            return;
        }
        self.studio = Studio {
            active: true,
            target: Some((self.mode, self.watching)),
            previous: self.watch_view,
            selected: Region::Speed as usize,
            hud_was_on: self.hud,
            ..Default::default()
        };
        if self.watching {
            self.watch_view = WatchView::Normal;
            self.mode_hud = self.watch_hud;
        }
        self.hud = true;
    }

    pub fn studio_press(&mut self, size: [f32; 2], boxes: &Regions, at: [f32; 2]) {
        if !self.studio.active {
            return;
        }
        let contains =
            |[x, y, w, h]: [f32; 4]| (x..x + w).contains(&at[0]) && (y..y + h).contains(&at[1]);
        let panel = self.studio.panel(size);
        if !contains(panel) {
            self.studio.press(boxes, self.mode_hud.layout, at);
        } else if let Some(toggle) = self.studio.switch(size, at) {
            self.studio_toggle(toggle);
        } else if let Some((mode, true)) = self.studio.target
            && let Some(preset) = PresetButton::ALL
                .into_iter()
                .find(|b| contains(b.bounds(panel)))
        {
            self.mode_hud = match preset {
                PresetButton::Broadcast => ModeHud::broadcast(mode),
                PresetButton::Full => ModeHud::watch_full(mode),
                PresetButton::Clear => ModeHud::blank(mode),
            };
            self.studio.selected = Region::Speed as usize;
        }
    }

    pub fn studio_drag(&mut self, size: [f32; 2], at: [f32; 2]) {
        let span = [self.options.safe_zone.width(size), size[1]];
        self.studio.drag(&mut self.mode_hud.layout, span, at);
    }

    pub fn studio_toggle(&mut self, toggle: Toggle) {
        if self.studio.active {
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

    pub fn close_studio(&mut self, save: bool) {
        if let Some((_, watching)) = self.studio.target {
            if save {
                if watching {
                    self.watch_hud = self.mode_hud;
                } else {
                    self.play_hud = self.mode_hud;
                }
            } else if self.watching == watching {
                self.watch_view = self.studio.previous;
            }
            self.hud = self.studio.hud_was_on;
            self.studio = Default::default();
            self.resolve_hud();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Profile;
    #[test]
    fn cinema_entry_cycle_and_isolated_studio_targets() -> anyhow::Result<()> {
        use super::super::Interface;
        let size = [1600., 900.];
        let mut profile = Profile::load(None, false)?;
        profile.data.hud.surf.layout.movement.x = 105;
        profile.data.hud.bhop.show_sync = false;
        let play = profile.data.hud;
        for mode in [Mode::Surf, Mode::Bhop] {
            let normal = ModeHud::broadcast(mode);
            let mut ui = Interface {
                mode,
                play_hud: play.mode(mode),
                mode_hud: play.mode(mode),
                watch_hud: normal,
                zones: true,
                debug: true,
                ..Default::default()
            };
            ui.cycle_watch(false);
            assert_eq!(ui.mode_hud, play.mode(mode));
            ui.observe_stance(true);
            assert!(!ui.zones_visible());
            assert_eq!(ui.mode_hud, normal);
            ui.cycle_watch(false);
            assert_eq!(ui.mode_hud, ModeHud::watch_full(mode));
            ui.observe_stance(true);
            assert_eq!(ui.watch_view, WatchView::Full);
            ui.cycle_watch(false);
            assert!(ui.cinema());
            ui.cycle_watch(false);
            assert_eq!(ui.watch_view, WatchView::Normal);
            ui.cycle_watch(true);
            assert!(ui.cinema());
            assert_eq!(
                ui.studio_key(KeyCode::F7, true, false, &mut profile),
                Some(Intent::Studio)
            );
            ui.edit_hud();
            assert!(!ui.cinema() && ui.studio.watching());
            assert_eq!(ui.mode_hud, normal);
            assert!(ui.studio.toggles().any(|t| t == Toggle::Stage));
            assert!(
                !ui.studio
                    .toggles()
                    .any(|t| matches!(t, Toggle::Keys | Toggle::Ssj | Toggle::Weapon))
            );
            let preset = |ui: &mut Interface, b: PresetButton| {
                let [x, y, w, h] = b.bounds(ui.studio.panel(size));
                ui.studio_press(size, &Regions::default(), [x + w / 2., y + h / 2.]);
            };
            preset(&mut ui, PresetButton::Clear);
            assert_eq!(ui.mode_hud, ModeHud::blank(mode));
            assert_eq!(
                ui.studio_key(KeyCode::Escape, false, false, &mut profile),
                Some(Intent::Resume)
            );
            assert!(ui.cinema() && ui.debug);
            ui.edit_hud();
            assert_eq!(ui.mode_hud, normal);
            preset(&mut ui, PresetButton::Full);
            assert_eq!(ui.mode_hud, ModeHud::watch_full(mode));
            ui.mode_hud.layout.actions.y = 45;
            preset(&mut ui, PresetButton::Broadcast);
            assert_eq!(ui.mode_hud, normal);
            for item in [Toggle::Vertical, Toggle::Scrub] {
                let i = ui.studio.toggles().position(|k| k == item).unwrap();
                let [x, y, ..] = ui.studio.cell(size, i);
                ui.studio_press(size, &Regions::default(), [x + 4., y + 4.]);
            }
            ui.mode_hud.layout.scrub.x = 63;
            let draft = ui.mode_hud;
            assert!(draft.show_scrub && draft.show_vz);
            assert_eq!(
                ui.studio_key(KeyCode::Enter, false, false, &mut profile),
                Some(Intent::Resume)
            );
            assert_eq!(ui.watch_view, WatchView::Normal);
            assert_eq!(profile.data.hud.watch(mode), draft);
            ui.cycle_watch(false);
            assert_eq!(ui.mode_hud, ModeHud::watch_full(mode));
            ui.cycle_watch(true);
            assert_eq!(ui.mode_hud, draft);
            // Even a target loss before Enter must never write the Play slot.
            ui.edit_hud();
            ui.mode_hud.layout.turn.percent = 150;
            ui.observe_stance(false);
            assert_eq!(
                ui.studio_key(KeyCode::F7, false, false, &mut profile),
                Some(Intent::Resume)
            );
            assert_eq!(profile.data.hud.watch(mode).layout.turn.percent, 150);
            assert!(ui.zones_visible() && ui.debug);
            assert_eq!(ui.mode_hud, play.mode(mode));
            assert_eq!(profile.data.hud.surf, play.surf);
            assert_eq!(profile.data.hud.bhop, play.bhop);
            ui.observe_stance(true);
            assert_eq!(ui.watch_view, WatchView::Normal);
            assert_eq!(ui.mode_hud, profile.data.hud.watch(mode));
        }
        Ok(())
    }

    #[test]
    fn drag_resize_zoom_and_persist_only_active_mode() -> anyhow::Result<()> {
        let mut layout = Layout::default();
        let mut s = Studio::default();
        let mut b = Regions::default();
        b[2] = [350., 520., 300., 60.];
        s.press(&b, layout, [420., 550.]);
        s.drag(&mut layout, [1000., 600.], [320., 490.]);
        s.release();
        assert_eq!((layout.movement.x, layout.movement.y), (-100, -100));
        s.press(&b, layout, [650., 580.]);
        s.drag(&mut layout, [1000., 600.], [800., 610.]);
        s.release();
        assert_eq!(layout.movement.percent, 150);
        s.scale(&mut layout, -1.);
        assert_eq!(layout.movement.percent, 145);
        b[4] = [490., 380., 90., 32.];
        s.press(&b, layout, [500., 390.]);
        s.drag(&mut layout, [1000., 600.], [620., 360.]);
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
        let mut ui = super::super::Interface::default();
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
        for toggle in [Toggle::Ssj, Toggle::Weapon] {
            ui.studio_toggle(toggle);
        }
        assert!(ui.mode_hud.show_ssj && !ui.mode_hud.show_weapon);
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
}
