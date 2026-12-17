use super::*;
use crate::interface::studio::{NAMES, Regions};

impl Canvas<'_> {
    pub(super) fn group(
        &mut self,
        ui: &Interface,
        boxes: &mut Regions,
        i: usize,
        draw: impl FnOnce(&mut Self),
    ) {
        let start = self.data.len();
        draw(self);
        let placement = ui.mode_hud.layout.all()[i];
        if self.data.len() == start || (!ui.studio.active && placement == Default::default()) {
            return;
        }
        let scale = self.a.scale;
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for q in &self.data[start..] {
            for axis in 0..2 {
                let center = q.rect[axis] / scale;
                let half = q.rect[axis + 2] * 0.5 / scale;
                lo[axis] = lo[axis].min(center - half);
                hi[axis] = hi[axis].max(center + half);
            }
        }
        let factor = (placement.percent as f32 / 100.)
            .min((self.size[0] - 16.) / (hi[0] - lo[0]).max(1.))
            .min((self.size[1] - 16.) / (hi[1] - lo[1]).max(1.));
        let mut rect = [0.; 4];
        for axis in 0..2 {
            let pivot = (lo[axis] + hi[axis]) * 0.5;
            let size = self.size[axis];
            let half = ((hi[axis] - lo[axis]) * factor * 0.5).min(size * 0.5 - 8.);
            let offset = [placement.x, placement.y][axis] as f32 / 1000.;
            let next = (pivot + size * offset).clamp(half + 8., size - half - 8.);
            rect[axis] = next - half;
            rect[axis + 2] = 2. * half;
            for q in &mut self.data[start..] {
                q.rect[axis] = next * scale + (q.rect[axis] - pivot * scale) * factor;
                q.rect[axis + 2] *= factor;
                if q.style[0] >= 0. {
                    q.style[axis] *= factor;
                }
            }
        }
        boxes[i] = rect;
    }

    pub(super) fn studio(&mut self, ui: &Interface, boxes: &Regions) {
        let s = &ui.studio;
        for (i, &[x, y, w, h]) in boxes.iter().enumerate() {
            if w == 0. {
                continue;
            }
            let color = if s.selected == i {
                MINT
            } else {
                [175, 201, 224, 205]
            };
            self.shape([x - 4., y - 4., w + 8., h + 8.], 10., 1.5, 0., color);
            self.rect([x + w - 7., y + h - 7., 12., 12.], 3., color);
        }
        let panel = crate::interface::studio::Studio::panel(self.size);
        let [x, y, width, _] = panel;
        self.plate(panel);
        self.text(Label, "HUD Studio", x + 19., y + 24., PAPER);
        let placement = ui.mode_hud.layout.all()[s.selected];
        self.right(
            Body,
            &label!("{}    {}%", NAMES[s.selected], placement.percent),
            x + width - 19.,
            y + 24.,
            MINT,
        );
        self.text(
            Small,
            "Drag to move    /    Corner to resize    /    Wheel to scale",
            x + 19.,
            y + 50.,
            SUB,
        );
        let m = &ui.mode_hud;
        for (i, (caption, on)) in [
            ("1  Sync", m.show_sync),
            ("2  Jumps", m.show_jumps),
            ("3  SSJ", m.show_ssj),
            ("4  Keys", m.show_keypresses),
            ("5  Weapon", m.show_weapon),
            ("6  Tint", m.speed_delta_color),
        ]
        .into_iter()
        .enumerate()
        {
            let item = (width - 32.) / 6.;
            let u = x + 16. + item * i as f32;
            self.rect(
                [u, y + 66., item - 5., 25.],
                5.,
                if on {
                    [23, 65, 68, 255]
                } else {
                    [30, 39, 52, 255]
                },
            );
            self.center(
                Small,
                caption,
                u + item * 0.5 - 2.5,
                y + 78.5,
                if on { MINT } else { SUB },
            );
        }
        self.text(
            Small,
            "Enter   Save          Esc   Cancel          Home   Reset positions",
            x + 19.,
            y + 110.,
            PAPER,
        );
    }
}
