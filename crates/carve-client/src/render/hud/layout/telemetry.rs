use super::*;
use carve_sim::{Mode, Weapon};

pub(super) fn speed_color(delta: f32) -> Color {
    let toward = if delta < 0. { RED } else { MINT };
    std::array::from_fn(|i| {
        let base = f32::from(PAPER[i]);
        (base + (f32::from(toward[i]) - base) * delta.abs()).round() as u8
    })
}
impl Canvas<'_> {
    pub(super) fn movement_y(&self, g: &Game) -> f32 {
        let h = self.size[1];
        if g.mode() == Mode::Surf && g.view.playback.is_none() && h >= 460. {
            h - (h * 0.21).clamp(120., 188.)
        } else {
            h - 65.
        }
    }

    pub(super) fn weapon(&mut self, g: &Game, ui: &Interface) {
        if !ui.mode_hud.show_weapon {
            return;
        }
        let active = g
            .view
            .hud
            .watching
            .map_or(g.view.player.equipment.active, |w| w.weapon);
        let name = match active {
            Weapon::Empty if ui.studio.active => "WEAPON",
            Weapon::Empty => return,
            w => w.label(),
        };
        let mid = self.size[0] * 0.5;
        let cy = self.movement_y(g);
        let y = if cy + 88. < self.size[1] {
            cy + 61.
        } else {
            cy - 61.
        };
        let w = self.width(Small, name) + 48.;
        let left = mid - w * 0.5;
        self.plate([left, y - 14., w, 28.]);
        let tint = if active == Weapon::Empty { SUB } else { SAND };
        self.shape([left + 12., y - 4., 5., 8.], 1., 0., 0.35, tint);
        self.shape([left + 19., y - 4., 5., 8.], 1., 0., 0.35, tint);
        self.text(Small, name, left + 32., y, tint);
    }

    /// Keep the last measured split visible after the detailed readout
    /// expires. Neither a ghost trajectory nor a predicted finish is implied.
    pub(super) fn split_strip(&mut self, c: Comparison) {
        let rows = [("WR", c.world), ("PB", c.personal)];
        let cells = rows.iter().filter(|(_, r)| r.is_some()).count();
        if cells == 0 {
            return;
        }
        let unit = 155.;
        let width = unit * cells as f32;
        let mut x = (self.size[0] - width) * 0.5;
        self.plate([x, 79., width, 34.]);
        for (i, (name, d)) in rows
            .into_iter()
            .filter_map(|(k, r)| Some((k, r?)))
            .enumerate()
        {
            if i > 0 {
                self.rect([x, 88., 1., 16.], 0., LINE);
            }
            let color = match d.millis.cmp(&0) {
                std::cmp::Ordering::Less => MINT,
                std::cmp::Ordering::Equal => SUB,
                std::cmp::Ordering::Greater => RED,
            };
            let seconds = f64::from(d.millis) * 0.001;
            let value = if seconds.abs() < 1000. {
                label!("{seconds:+.3} s")
            } else {
                label!("{seconds:+.0} s")
            };
            self.text(Small, name, x + 14., 96., SUB);
            self.right(Mono, &value, x + unit - 14., 96., color);
            x += unit;
        }
    }

    pub(super) fn jump_row(&mut self, g: &Game, x: f32, y: f32, w: f32) {
        let [jump, speed, change] = g.view.widgets.get(carve_net::HudSlot::SSJ);
        let stats = g.view.widgets.1;
        let title = if jump == 0 {
            label!("SSJ")
        } else {
            label!("SSJ  #{jump}")
        };
        self.text(Small, &title, x + 16., y - 13., MINT);
        if jump > 0 {
            let now = label!("{:.1} u/s", f64::from(speed) * 0.01);
            self.center(Body, &now, x + w * 0.5, y - 13., PAPER);
            if jump > 1 {
                let delta = label!("{:+.1}", f64::from(change) * 0.01);
                self.right(
                    Body,
                    &delta,
                    x + w - 16.,
                    y - 13.,
                    if change < 0 {
                        RED
                    } else if change > 0 {
                        MINT
                    } else {
                        SUB
                    },
                );
            }
        }
        let cell = (w - 20.) / 3.;
        for (i, (label, value)) in [
            ("Gain", stats.gain),
            ("Sync", i32::from(stats.sync)),
            ("Eff", i32::from(stats.efficiency)),
        ]
        .into_iter()
        .enumerate()
        {
            let at = x + 10. + cell * i as f32;
            let value = if jump > 1 {
                label!("{:.0}%", f64::from(value) * 0.01)
            } else {
                label!("—")
            };
            self.text(Small, label, at + 6., y + 13., SUB);
            self.right(
                Small,
                self.fit(Small, &value, cell - 43.),
                at + cell - 6.,
                y + 13.,
                PAPER,
            );
        }
    }
}
