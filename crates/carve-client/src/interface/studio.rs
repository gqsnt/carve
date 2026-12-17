//! Positions are fractions of the screen relative to the stock location.
//! One transform per HUD group keeps lettering proportional when resized.
use serde::{Deserialize, Serialize};

pub const NAMES: [&str; 5] = ["Map", "Timer", "Movement", "Chat", "Weapon"];
pub type Regions = [[f32; 4]; NAMES.len()];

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

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Layout {
    pub map: Placement,
    pub timer: Placement,
    pub movement: Placement,
    pub chat: Placement,
    pub weapon: Placement,
}
impl Layout {
    pub fn all(&self) -> [Placement; NAMES.len()] {
        [self.map, self.timer, self.movement, self.chat, self.weapon]
    }
    pub fn valid(&self) -> bool {
        self.all().iter().all(|p| {
            (-1000..=1000).contains(&p.x)
                && (-1000..=1000).contains(&p.y)
                && (60..=200).contains(&p.percent)
        })
    }
    fn edit(&mut self, group: usize) -> &mut Placement {
        match group {
            0 => &mut self.map,
            1 => &mut self.timer,
            2 => &mut self.movement,
            3 => &mut self.chat,
            _ => &mut self.weapon,
        }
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
    saved: crate::config::ModeHud,
    hud_was_on: bool,
}
impl Studio {
    pub fn panel([w, h]: [f32; 2]) -> [f32; 4] {
        let width = (w - 32.).min(568.);
        [(w - width) * 0.5, (h * 0.46 - 64.).max(94.), width, 130.]
    }
    pub fn switch(size: [f32; 2], [x, y]: [f32; 2]) -> Option<winit::keyboard::KeyCode> {
        use winit::keyboard::KeyCode::*;
        let [left, top, width, _] = Self::panel(size);
        let x = x - left - 16.;
        let item = (width - 32.) / 6.;
        if x < 0. || x % item >= item - 5. || !(66. ..91.).contains(&(y - top)) {
            return None;
        }
        [Digit1, Digit2, Digit3, Digit4, Digit5, Digit6]
            .get((x / item) as usize)
            .copied()
    }
    pub fn hit(boxes: &Regions, [x, y]: [f32; 2]) -> Option<usize> {
        boxes.iter().rposition(|&[u, v, w, h]| {
            w > 0. && x >= u - 6. && y >= v - 6. && x <= u + w + 8. && y <= v + h + 8.
        })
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
    pub fn edit_hud(&mut self) {
        self.studio = Studio {
            active: true,
            saved: self.mode_hud,
            hud_was_on: self.hud,
            ..Default::default()
        };
        self.hud = true;
    }
    pub fn studio_toggle(&mut self, key: winit::keyboard::KeyCode) {
        use winit::keyboard::KeyCode::*;
        if !self.studio.active {
            return;
        }
        let m = &mut self.mode_hud;
        let option = match key {
            Digit1 => &mut m.show_sync,
            Digit2 => &mut m.show_jumps,
            Digit3 => &mut m.show_ssj,
            Digit4 => &mut m.show_keypresses,
            Digit5 => &mut m.show_weapon,
            Digit6 => &mut m.speed_delta_color,
            _ => return,
        };
        *option = !*option;
    }
    pub fn close_studio(&mut self, save: bool) {
        if self.studio.active {
            if !save {
                self.mode_hud = self.studio.saved;
            }
            self.hud = self.studio.hud_was_on;
            self.studio = Default::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Profile;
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
        let [x, y, w, _] = Studio::panel(size);
        assert_eq!(
            Studio::switch(size, [x + 16. + (w - 32.) * 0.75, y + 78.]),
            Some(winit::keyboard::KeyCode::Digit5)
        );
        assert_eq!(Studio::switch(size, [x - 3., y + 78.]), None);
        ui.mode_hud.layout = layout;
        for key in [
            winit::keyboard::KeyCode::Digit3,
            winit::keyboard::KeyCode::Digit5,
        ] {
            ui.studio_toggle(key);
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
