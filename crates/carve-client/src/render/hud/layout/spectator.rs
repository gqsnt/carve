//! Shared Play and Watch auxiliary lane. Every key and rail mark owns
//! its contrast, leaving open space between them for the world.
use super::*;
use carve_sim::Mode;
use telemetry::Readings;
const RIM: Color = theme::HALO;

impl Canvas<'_> {
    /// Stock anchors are independent of whether the other mark is enabled.
    /// Reserve scaled half-heights plus a visible gap at larger zoom levels.
    pub(in crate::render::hud) fn lane(&self, ui: &Interface, watch: bool) -> ([f32; 2], [f32; 2]) {
        let m = &ui.mode_hud;
        let p = f32::from(m.layout.actions.percent) * 0.01;
        let t = f32::from(m.layout.turn.percent) * 0.01;
        let x = self
            .anchor(ui, 0.885)
            .min(self.anchor(ui, 0.995) - 77. * p.max(t));
        let h = self.size[1];
        let (mut pad, mut rail) = if watch {
            (h * 0.768, h * 0.825)
        } else {
            (h * 0.835, h * 0.89)
        };
        let gap = 22.5 * p + 6. * t + 8.;
        let limit = if watch {
            h - 98.
        } else {
            h * 0.952 - 0.1 * f32::from(m.layout.weapon.percent) - 6.
        };
        if m.show_actions && m.show_turn {
            rail = rail.max(pad + gap).min(limit - 6. * t);
            pad = pad.min(rail - gap);
        } else {
            rail = rail.min(limit - 6. * t);
            pad = pad.min(limit - 22.5 * p);
        }
        ([x, pad], [x, rail])
    }

    fn chevron(&mut self, [x, y]: [f32; 2], [dx, dy]: [f32; 2], stroke: f32, ink: Color) {
        let tip = [x + 2.5 * dx, y + 2.5 * dy];
        for s in [-4., 4.] {
            self.line(
                [x - 2. * dx + s * dy, y - 2. * dy - s * dx],
                tip,
                stroke,
                ink,
            );
        }
    }

    pub(in crate::render::hud) fn pad(&mut self, surf: bool, buttons: u32, [cx, cy]: [f32; 2]) {
        let y = cy - 11.5;
        let pad = cx - 16.;
        // The pulse preserves single-tick wheel jumps and brief A+D overlaps.
        for (key, x, y, dir) in [
            (FORWARD, pad, y, [0., -1.]),
            (LEFT, pad - 26., y + 23., [-1., 0.]),
            (BACK, pad, y + 23., [0., 1.]),
            (RIGHT, pad + 26., y + 23., [1., 0.]),
            (JUMP, cx + 42., y, [0., -1.]),
            (DUCK, cx + 42., y + 23., [0., 1.]),
        ] {
            let press = buttons & key != 0;
            let conflict = matches!(key, LEFT | RIGHT) && buttons & (LEFT | RIGHT) == LEFT | RIGHT;
            let hot = press || conflict;
            let cap = [x - 11., y - 9.5, 22., 19.];
            let outer = [x - 12.5, y - 11., 25., 22.];
            if hot {
                self.rect(outer, 6., RIM);
                self.rect(cap, 4.5, if conflict { RED } else { MINT });
            } else {
                self.shape(outer, 6., 4.5, 0., RIM);
                self.shape(cap, 4.5, 1.5, 0., SUB);
            }
            for (stroke, ink) in [(5., RIM), (2., if hot { DARK } else { PAPER })] {
                if hot && ink == RIM {
                    continue;
                }
                if key == JUMP || key == DUCK {
                    self.chevron([x, y - 1.], dir, stroke, ink);
                    self.line([x - 4.5, y + 4.5], [x + 4.5, y + 4.5], stroke, ink);
                } else {
                    self.chevron([x, y], dir, stroke, ink);
                    let [a, b] = dir;
                    self.line(
                        [x - 2. * a + 4. * b, y - 2. * b - 4. * a],
                        [x - 2. * a - 4. * b, y - 2. * b + 4. * a],
                        stroke,
                        ink,
                    );
                }
            }
        }
        let half = if surf { 77. } else { 55. };
        self.field = Some([cx - half, y - 11., half * 2., 45.]);
        if surf {
            for (key, d) in [(TURN_LEFT, -1.), (TURN_RIGHT, 1.)] {
                let color = if buttons & key != 0 { MINT } else { SUB };
                for (stroke, ink) in [(5., RIM), (2., color)] {
                    for offset in [0., 6.] {
                        self.chevron([cx + d * (65. + offset), y + 23.], [d, 0.], stroke, ink);
                    }
                }
            }
        }
    }

    pub(in crate::render::hud) fn turn(&mut self, surf: bool, turn: Option<f32>, [x, y]: [f32; 2]) {
        let r = if surf { 67. } else { 55. };
        self.field = Some([x - r - 9., y - 6., 2. * r + 18., 12.]);
        // An odd-width stroke astride a pixel edge can have no fully
        // covered foreground at 720p. Snap the line to a pixel center
        // and leave a solid halo row on each side.
        let line_y = ((y * self.a.scale).floor() + 0.5) / self.a.scale;
        for (stroke, ink) in [(4.75_f32.max(5.2 / self.a.scale), RIM), (1.75, SUB)] {
            self.line([x - r, line_y], [x + r, line_y], stroke, ink);
            self.line([x, y - 3.], [x, y + 3.], stroke, ink);
            for d in [-1., 1.] {
                self.chevron([x + d * (r + 3.), y], [d, 0.], stroke, ink);
            }
        }
        // Positive Source yaw turns left. A missing derivative has no dot.
        if let Some(rate) = turn {
            let dot = x - (rate / 240.).clamp(-1., 1.) * (r - 5.);
            self.rect([dot - 5.5, y - 5.5, 11., 11.], 5.5, RIM);
            self.rect([dot - 4., y - 4., 8., 8.], 4., MINT);
        }
    }

    pub(super) fn stage_sync(&mut self, r: &Readings, ui: &Interface) {
        let s = r.hud;
        let stage = r.watch && ui.mode_hud.show_stage;
        let sync = ui.mode_hud.show_sync;
        let cx = self.size[0] * 0.5;
        let y = self.size[1]
            * if r.watch {
                0.765
            } else if r.mode == Mode::Bhop {
                0.908
            } else {
                0.762
            };
        // Reserve digits for the entire course. Center the two cells as
        // a unit without moving their captions at S9 → S10 or 99 → 100%.
        let progress = stage.then(|| {
            if s.stages > 1 {
                (
                    "STAGE",
                    label!("S{}/{}", s.stage.max(1), s.stages),
                    label!("S{0}/{0}", s.stages),
                )
            } else if s.checkpoints > 0 {
                (
                    "CP",
                    label!("{}/{}", s.checkpoint, s.checkpoints),
                    label!("{0}/{0}", s.checkpoints),
                )
            } else {
                ("STAGE", label!("S1/1"), label!("S1/1"))
            }
        });
        let cap = if r.replay { "RUN SYNC" } else { "SYNC" };
        let sw = progress.as_ref().map_or(0., |(name, _, max)| {
            self.width(Small, name) + 8. + self.width(Label, max)
        });
        let tw = if sync {
            self.width(Small, cap) + 6. + self.width(Label, "100.0%")
        } else {
            0.
        };
        let gap = if stage && sync { 26. } else { 0. };
        let width = sw + gap + tw;
        let x = cx - width * 0.5;
        self.field = Some([x - 5., y - 13., width + 10., 26.]);
        if let Some((name, value, _)) = progress {
            self.text(Small, name, x, y, SUB);
            self.right(Label, &value, x + sw, y, PAPER);
        }
        if stage && sync {
            self.center(Body, "·", x + sw + gap * 0.5, y, SUB);
        }
        if sync {
            let value = r
                .sync
                .map_or_else(|| label!("—"), |v| label!("{:.1}%", f32::from(v) / 100.));
            self.text(Small, cap, x + sw + gap, y, SUB);
            self.right(Label, &value, x + width, y, PAPER);
        }
    }

    pub(super) fn watch_context(&mut self, g: &Game, ui: &Interface) {
        let x = self.anchor(ui, 0.025);
        let y = self.size[1] * 0.038;
        let title = match ui.studio.mode() {
            Some(Mode::Surf) => label!("surf_4am   ·   66.7t"),
            Some(Mode::Bhop) => label!("bhop_arcane   ·   100t"),
            None => label!("{}   ·   {}t", g.arena.name, g.physics.rate.label()),
        };
        self.text(
            Body,
            self.fit(Body, &title, ui.options.safe_zone.width(self.size) * 0.3),
            x,
            y,
            PAPER,
        );
    }
}
