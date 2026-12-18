//! A fixed, language-independent inset below the observed speed.
//! All geometry is in the HUD quad buffer. No key names, glyphs or atlas lookups.
use super::*;
use carve_sim::Mode;

impl Canvas<'_> {
    fn chevron(&mut self, [x, y]: [f32; 2], [dx, dy]: [f32; 2], ink: Color) {
        let tip = [x + 3. * dx, y + 3. * dy];
        for s in [-5., 5.] {
            self.line([x - 2. * dx + s * dy, y - 2. * dy - s * dx], tip, 2.3, ink);
        }
    }

    pub(super) fn actions(&mut self, g: &Game) {
        let Some(w) = g.view.hud.watching else { return };
        let m = &g.motion.spectator;
        let surf = g.mode() == Mode::Surf;
        let cx = self.size[0] * 0.5;
        let y = self.size[1] * 0.58 + 44.;
        let pad = cx - if surf { 40. } else { 28. };
        let half = if surf { 106. } else { 78. };
        self.rect(
            [cx - half, y - 19., 2. * half, 81.],
            11.,
            theme::alpha(theme::SURFACE, 220),
        );
        // Direction pad and two distinct lift / crouch symbols. Show the
        // sampled pulse even when the wheel impulse lasted only one tick.
        for (key, x, y, dir) in [
            (FORWARD, pad, y, [0., -1.]),
            (LEFT, pad - 27., y + 26., [-1., 0.]),
            (BACK, pad, y + 26., [0., 1.]),
            (RIGHT, pad + 27., y + 26., [1., 0.]),
            (JUMP, 2. * cx - pad + 10., y, [0., -1.]),
            (DUCK, 2. * cx - pad + 10., y + 26., [0., 1.]),
        ] {
            let press = w.buttons & key != 0 || key == JUMP && m.jumping();
            let conflict = matches!(key, LEFT | RIGHT) && m.overlap();
            let hot = press || conflict;
            let fill = if conflict {
                RED
            } else if hot {
                MINT
            } else {
                theme::alpha(theme::INK_2, 36)
            };
            let ink = if hot { DARK } else { SUB };
            self.rect([x - 11.5, y - 11., 23., 22.], 5., fill);
            if key == JUMP || key == DUCK {
                self.chevron([x, y - 1.], dir, ink);
                self.rect([x - 6., y + 4.5, 12., 1.7], 0.85, ink);
            } else {
                self.chevron([x, y], dir, ink);
                // Close the arrow head so it reads differently from jump.
                let [a, b] = dir;
                self.line(
                    [x - 2. * a + 4. * b, y - 2. * b - 4. * a],
                    [x - 2. * a - 4. * b, y - 2. * b + 4. * a],
                    2.3,
                    ink,
                );
            }
        }
        if surf {
            for (key, d) in [(TURN_LEFT, -1.), (TURN_RIGHT, 1.)] {
                for offset in [0., 5.] {
                    self.chevron(
                        [pad + d * (49. + offset), y + 26.],
                        [d, 0.],
                        if w.buttons & key != 0 {
                            MINT
                        } else {
                            theme::INK_3
                        },
                    );
                }
            }
        }
        // Positive Source yaw turns left. A missing derivative has no dot.
        let y = y + 49.;
        let r = half - 23.;
        self.rect([cx - r, y - 0.75, r * 2., 1.5], 0.75, theme::INK_3);
        self.rect([cx - 0.75, y - 3., 1.5, 6.], 0.75, SUB);
        for d in [-1., 1.] {
            self.chevron([cx + d * (r + 3.), y], [d, 0.], SUB);
        }
        if let Some(rate) = m.turn {
            let x = cx - (rate / 240.).clamp(-1., 1.) * r;
            self.rect([x - 4., y - 4., 8., 8.], 4., MINT);
        }
    }
}
