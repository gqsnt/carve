//! Floating marks in the bottom 64 logical pixels above the transport lane.
//! Each symbol owns its contrast. The open space between keys shows the world.
use super::*;
use carve_sim::Mode;

pub(super) const WING: f32 = 156.;
pub(super) const SHELF: f32 = 128.;
const RIM: Color = theme::HALO;

pub(super) fn progress(g: &Game, ui: &Interface) -> bool {
    let h = g.motion.cadence.hud;
    ui.mode_hud.show_stage && (h.stages > 1 || h.checkpoints > 0)
}

pub(super) fn shift(g: &Game, ui: &Interface) -> f32 {
    if progress(g, ui) || ui.mode_hud.show_sync {
        0.
    } else {
        WING * 0.5
    }
}

impl Canvas<'_> {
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

    pub(super) fn actions(&mut self, g: &Game, shift: f32) {
        let Some(w) = g.view.hud.watching else { return };
        let m = &g.motion.spectator;
        let buttons = w.buttons
            | if m.jumping() { JUMP } else { 0 }
            | if m.overlap() { LEFT | RIGHT } else { 0 };
        self.pad(g.mode() == Mode::Surf, buttons, shift);
    }

    pub(in crate::render::hud) fn pad(&mut self, surf: bool, buttons: u32, shift: f32) {
        let cx = self.size[0] * 0.5 + shift;
        let y = self.size[1] - 148.;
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

    pub(in crate::render::hud) fn turn(&mut self, g: &Game, shift: f32) {
        let x = self.size[0] * 0.5 + shift;
        let y = self.size[1] - 106.;
        let r = if g.mode() == Mode::Surf { 67. } else { 55. };
        self.field = Some([x - r - 9., y - 6., 2. * r + 18., 12.]);
        for (stroke, ink) in [(4.75, RIM), (1.75, SUB)] {
            self.line([x - r, y], [x + r, y], stroke, ink);
            self.line([x, y - 3.], [x, y + 3.], stroke, ink);
            for d in [-1., 1.] {
                self.chevron([x + d * (r + 3.), y], [d, 0.], stroke, ink);
            }
        }
        // Positive Source yaw turns left. A missing derivative has no dot.
        if let Some(rate) = g.motion.spectator.turn {
            let dot = x - (rate / 240.).clamp(-1., 1.) * (r - 5.);
            self.rect([dot - 5.5, y - 5.5, 11., 11.], 5.5, RIM);
            self.rect([dot - 4., y - 4., 8., 8.], 4., MINT);
        }
    }

    pub(super) fn sync(&mut self, g: &Game, with_stage: bool) {
        let h = g.motion.cadence.hud;
        let x = self.size[0] * 0.5 + WING + if with_stage { 108. } else { 0. };
        let y = self.size[1] - SHELF;
        let replay = g.view.focus.is_none();
        // Incident reviews have no input table and no recorded statistics.
        // A genuine zero with recorded activity must still read 0.0%.
        let value = if g.view.playback.is_some_and(|p| !p.cin)
            && (h.jumps, h.strafes, h.sync) == (0, 0, 0)
        {
            label!("—")
        } else {
            label!("{:.1}%", f32::from(h.sync) / 100.)
        };
        self.field = Some([x - 50., y - 23., 100., 48.]);
        self.center(
            if value.as_str() == "—" { Label } else { Time },
            &value,
            x,
            y - 6.,
            PAPER,
        );
        self.center(
            Small,
            if replay { "RUN SYNC" } else { "SYNC" },
            x,
            y + 16.,
            SUB,
        );
    }

    pub(super) fn stage(&mut self, g: &Game) {
        let h = g.motion.cadence.hud;
        let x = self.size[0] * 0.5 + WING;
        let y = self.size[1] - SHELF;
        let (value, caption) = if h.stages > 1 {
            (label!("S{}/{}", h.stage.max(1), h.stages), "STAGE")
        } else {
            (label!("{}/{}", h.checkpoint, h.checkpoints), "CHECKPOINT")
        };
        self.field = Some([x - 50., y - 23., 100., 48.]);
        self.center(Time, &value, x, y - 6., PAPER);
        self.center(Small, caption, x, y + 16., SUB);
    }

    pub(super) fn watch_context(&mut self, g: &Game, ui: &Interface) {
        let x = self.anchor(ui, 0.025);
        let y = self.size[1] * 0.035;
        let title = label!("{}   ·   {}t", g.arena.name, g.physics.rate.label());
        self.text(
            Body,
            self.fit(Body, &title, ui.options.safe_zone.width(self.size) * 0.3),
            x,
            y,
            PAPER,
        );
    }

    pub(super) fn watch_standings(&mut self, g: &Game, ui: &Interface) {
        let right = self.anchor(ui, 0.975)
            - if ui.debug && self.size[0] >= 940. {
                320.
            } else {
                0.
            };
        let top = self.size[1] * 0.035;
        let width = (right - self.size[0] * 0.5 - 130.).min(280.);
        if width < 130. {
            return;
        }
        let mut rows = 0;
        if let Some(scores) = g.scores() {
            for p in scores.slots.iter().flatten().take(3) {
                let y = top + rows as f32 * 23.;
                let name = label!("#{}   {}", p.session, p.name);
                let (status, color) = super::scoreboard::run_status(p);
                self.text(
                    Body,
                    self.fit(Body, &name, width - 98.),
                    right - width,
                    y,
                    if Some(p.session) == g.view.focus {
                        MINT
                    } else {
                        PAPER
                    },
                );
                self.right(Small, &status, right, y, color);
                rows += 1;
            }
        }
        if rows == 0 && ui.in_studio() {
            self.right(Small, "Standings", right, top, SUB);
        }
    }
}
