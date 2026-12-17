use super::super::Face;
use super::*;
use crate::{config::Preset, interface::telemetry::Prespeed};
use carve_net::HudSlot;
use carve_sim::{Mode, Weapon};

pub(super) fn clock(ns: u64, step_ms: Option<u16>) -> ArrayString<256> {
    let ms = ns / 1_000_000;
    let ms = match step_ms {
        Some(step) => ms / u64::from(step) * u64::from(step),
        None => ms,
    };
    let seconds = ms / 1000;
    let minutes = seconds / 60;
    let mut time = if minutes >= 60 {
        label!("{}:{:02}:{:02}", minutes / 60, minutes % 60, seconds % 60)
    } else {
        label!("{minutes}:{:02}", seconds % 60)
    };
    if step_ms.is_some() {
        let _ = write!(time, ".{:02}", ms % 1000 / 10);
    } else {
        let _ = write!(time, ".{:03}", ms % 1000);
    }
    time
}

pub(super) fn delta(ms: i32, exact: bool) -> ArrayString<256> {
    let sign = match ms.cmp(&0) {
        std::cmp::Ordering::Less => "−",
        std::cmp::Ordering::Equal => "",
        std::cmp::Ordering::Greater => "+",
    };
    let ms = ms.unsigned_abs();
    if ms >= 60_000 {
        label!("{sign}{}:{:02}", ms / 60_000, ms / 1000 % 60)
    } else if exact || (1..10).contains(&ms) {
        label!("{sign}{}.{:03}", ms / 1000, ms % 1000)
    } else {
        let cs = (ms + 5) / 10;
        label!("{sign}{}.{:02}", cs / 100, cs % 100)
    }
}
pub(super) fn delta_color(ms: i32, world: bool) -> Color {
    match ms.cmp(&0) {
        std::cmp::Ordering::Less if world => theme::GOLD,
        std::cmp::Ordering::Less => MINT,
        std::cmp::Ordering::Equal => SUB,
        std::cmp::Ordering::Greater => RED,
    }
}

impl Canvas<'_> {
    // All suffixes share the same right edge across digit changes. Studio
    // uses this logical field for scaling, independent of glyph ink bounds.
    fn speed_field(&self, g: &Game, ui: &Interface) -> (Face, f32, f32, f32) {
        let bhop = g.mode() == Mode::Bhop;
        let f = if bhop { Label } else { Speed };
        let digits = if g.physics.max_velocity >= 10000. {
            5.
        } else {
            4.
        };
        let width = self.width(f, "0") * digits;
        let h = self.size[1];
        if bhop {
            (f, self.anchor(ui, 0.975), h * 0.905, width)
        } else {
            (f, self.size[0] * 0.5 + width * 0.5, h * 0.61, width)
        }
    }

    pub(super) fn speed(&mut self, g: &Game, ui: &Interface) {
        let (face, right, y, w) = self.speed_field(g, ui);
        let ink = if g.mode() == Mode::Bhop && g.view.hud.phase == Phase::Ready {
            match g.motion.prespeed {
                Prespeed::Warning => theme::AMBER,
                Prespeed::Over => RED,
                Prespeed::Normal => theme::tint(ui.speed_tint()),
            }
        } else {
            theme::tint(ui.speed_tint())
        };
        let height = if face == Speed { 42. } else { 24. };
        self.field = Some([right - w, y - height / 2., w, height]);
        self.right(face, &label!("{}", g.motion.vh), right, y, ink);
    }

    pub(super) fn vertical(&mut self, g: &Game, ui: &Interface) {
        let opacity = if ui.studio.active || ui.options.preset == Preset::Telemetry {
            1.
        } else {
            ui.flow.vertical()
        };
        if opacity <= 0. || g.view.hud.watching.is_some() {
            return;
        }
        let (face, edge, y, w) = self.speed_field(g, ui);
        let surf = face == Speed;
        let field = self.width(
            Label,
            if g.physics.max_velocity >= 10000. {
                "↑00000"
            } else {
                "↑0000"
            },
        );
        let right = if surf {
            edge + 0.35 * 38. + field
        } else {
            edge - w - 0.35 * 18.
        };
        let y = if surf { y + 8. } else { y };
        let z = g.motion.vz;
        let color = if g.motion.capped {
            RED
        } else if !ui.options.vz_dir_color || z == 0 {
            SUB
        } else if z > 0 {
            theme::UP
        } else {
            theme::DOWN
        };
        let sign = if z > 0 {
            "↑"
        } else if z < 0 {
            "↓"
        } else {
            ""
        };
        self.field = Some([right - field, y - 12., field, 24.]);
        self.right(
            Label,
            &label!("{sign}{}", z.unsigned_abs()),
            right,
            y,
            theme::fade(color, opacity),
        );
    }

    pub(super) fn timer(&mut self, g: &Game, ui: &Interface) {
        let s = g.view.hud;
        let paused = g.view.playback.is_some_and(|p| p.quarters == 0);
        let preview = ui.studio.active && s.phase != Phase::Running && !paused;
        if !paused && !preview && s.phase != Phase::Running {
            return;
        }
        if s.phase == Phase::Finished && ui.mode_hud.show_finish && !preview {
            return;
        }
        let value = clock(
            if preview { 0 } else { s.elapsed_ns },
            (!paused).then_some(ui.options.timer_step_ms),
        );
        let bhop = g.mode() == Mode::Bhop;
        let right = if bhop {
            self.anchor(ui, 0.975)
        } else {
            self.size[0] * 0.5 + self.width(Time, "0:00.00") * 0.5
        };
        let y = self.size[1] * if bhop { 0.865 } else { 0.665 };
        let split = value.find('.').unwrap_or(value.len());
        let (whole, tail) = value.split_at(split);
        let field = self.width(Time, "0:00.00");
        self.field = Some([right - field, y - 15., field, 30.]);
        self.right(Time, whole, right - self.width(Time, tail), y, PAPER);
        self.right(Time, tail, right, y, if paused { PAPER } else { SUB });
    }

    pub(super) fn split(&mut self, g: &Game, ui: &Interface) {
        let s = g.view.hud;
        let preview = ui.studio.active;
        if s.phase != Phase::Running && !preview {
            return;
        }
        let opacity = (ui.split_time.as_secs_f32() / 0.3).min(1.);
        let pop = opacity > 0.;
        let compact = ui.mode_hud.compact_progress;
        if !pop && !preview && !compact {
            return;
        }
        let progress = if s.stages > 1 {
            label!("S{}/{}", s.stage, s.stages)
        } else if s.checkpoints > 0 {
            label!("CP{}/{}", s.checkpoint, s.checkpoints)
        } else if preview {
            label!("Split")
        } else {
            label!("")
        };
        let mut targets = [None; 2];
        if pop
            && let Some(c) = s.comparison
            && c.gate != Gate::Finish
        {
            let pb = c.personal.map(|v| v.millis);
            let wr = c.world.map(|v| v.millis);
            if let Some(v) = s.target_delta_ms {
                targets[0] = Some(("Target", v));
            }
            for (name, ms) in [("WR", wr), ("PB", pb)] {
                if let Some(n) = ms
                    && !targets.iter().flatten().any(|&(_, v)| v == n)
                    && let Some(cell) = targets.iter_mut().find(|c| c.is_none())
                {
                    *cell = Some((name, n));
                }
            }
            if targets[1].is_some() && s.target_delta_ms.is_none() {
                targets.swap(0, 1);
            }
        }
        let count = targets.iter().flatten().count();
        let bhop = g.mode() == Mode::Bhop;
        let gap = if count == 0 { 0. } else { 18. };
        let prefix = self.width(Small, &progress);
        // Keep tag and value together. Each complete cell has a fixed
        // right edge, even when a sub-centisecond split gains a digit.
        let cell = self.width(Body, "−00.00")
            + self.width(
                Small,
                if s.target_delta_ms.is_some() {
                    "Target"
                } else {
                    "WR"
                },
            )
            + gap
            + 7.;
        let width = prefix + count as f32 * cell;
        let right = if bhop {
            self.anchor(ui, 0.975)
        } else {
            self.size[0] * 0.5 + width * 0.5
        };
        let y = self.size[1] * if bhop { 0.825 } else { 0.71 };
        let mut x = right - width + prefix;
        self.field = Some([right - width, y - 10., width, 20.]);
        let start = self.data.len();
        self.right(Small, &progress, x, y, SUB);
        let values = self.data.len();
        for (role, ms) in targets.into_iter().flatten() {
            x += cell;
            let number = delta(ms, false);
            self.right(
                Small,
                role,
                x - self.width(Body, &number) - 7.,
                y,
                if role == "WR" { theme::GOLD } else { SUB },
            );
            self.right(Body, &number, x, y, delta_color(ms, role == "WR"));
        }
        if !preview {
            self.opacity(if compact { values } else { start }, opacity);
        }
    }

    pub(super) fn state(&mut self, g: &Game, ui: &Interface) {
        let s = g.view.hud;
        let (tag, color) = if let Some(id) = g.view.focus {
            (label!("WATCHING   #{id}"), theme::SKY)
        } else if let Some(w) = s.watching {
            (
                label!("WATCHING   {}", if w.world { "WR" } else { "PB" }),
                theme::SKY,
            )
        } else if g.view.player.mode == MoveMode::Noclip {
            (label!("NOCLIP"), SAND)
        } else if s.rewind.flags & carve_sim::game::Rewind::REWINDING != 0 {
            (label!("◀ REWIND"), SAND)
        } else if s.phase == Phase::Invalid {
            if g.context().is_some_and(|c| c.invalid_prespeed) {
                (label!("INVALID · PRESPEED"), RED)
            } else {
                (label!("INVALID"), RED)
            }
        } else if s.phase == Phase::Practice {
            (label!("◆ PRACTICE"), SAND)
        } else if ui.studio.active {
            (label!("STATE"), SUB)
        } else {
            return;
        };
        let tracking = 12. * 0.08;
        let width =
            self.width(Small, &tag) + tracking * tag.chars().count().saturating_sub(1) as f32;
        let mut x = (self.size[0] - width) * 0.5;
        for ch in tag.chars() {
            let mut buf = [0; 4];
            let s = ch.encode_utf8(&mut buf);
            self.text(Small, s, x, self.size[1] * 0.035, color);
            x += self.width(Small, s) + tracking;
        }
    }

    pub(super) fn weapon(&mut self, g: &Game, ui: &Interface) {
        let active = g
            .view
            .hud
            .watching
            .map_or(g.view.player.equipment.active, |w| w.weapon);
        let opacity = if ui.studio.active {
            1.
        } else {
            ui.flow.weapon()
        };
        if opacity == 0. {
            return;
        }
        let name = match active {
            Weapon::Empty if ui.studio.active => "WEAPON",
            Weapon::Empty => return,
            w => w.label(),
        };
        self.right(
            Small,
            name,
            self.anchor(ui, 0.975),
            self.size[1] * 0.96,
            theme::fade(SUB, opacity),
        );
    }

    pub(super) fn saves(&mut self, g: &Game, ui: &Interface) {
        let s = g.view.hud;
        if s.saved > 0 || ui.studio.active {
            let text = if s.saved > 0 {
                label!("SAVE  {} / {}", s.selection, s.saved)
            } else {
                label!("SAVE")
            };
            self.text(
                Small,
                &text,
                self.anchor(ui, 0.025),
                self.size[1] * 0.96,
                SAND,
            );
        }
    }

    pub(super) fn keys(&mut self, g: &Game, ui: &Interface, keys: &[String; 6]) {
        let current = g.view.hud.watching.map_or_else(
            || g.controls.buttons() | g.last_input.buttons & (JUMP | USE),
            |w| w.buttons,
        );
        let x = self.anchor(ui, 0.975) - 94.;
        let y = self.size[1] * 0.63;
        for (i, key) in [FORWARD, LEFT, BACK, RIGHT, JUMP, DUCK]
            .into_iter()
            .enumerate()
        {
            let (col, row) = match i {
                0 => (1, 0),
                4 => (2, 0),
                5 => (0, 0),
                n => (n - 1, 1),
            };
            let name = match keys[i].as_str() {
                "SPACE" => "SPC",
                "CTRL" => "CTL",
                "SHIFT" => "SHF",
                s => s,
            };
            let face = if name.len() > 1 { Small } else { Body };
            self.center(
                face,
                self.fit(face, name, 30.),
                x + col as f32 * 38.,
                y + 24. * row as f32,
                if current & key != 0 {
                    MINT
                } else {
                    theme::INK_3
                },
            );
        }
    }

    pub(super) fn stats(&mut self, g: &Game, ui: &Interface) {
        let s = g.view.hud;
        let x = self.anchor(ui, 0.025);
        let y = self.size[1] * 0.66;
        if ui.mode_hud.show_jumps {
            self.text(Small, "Jumps", x, y, SUB);
            self.right(Body, &label!("{}", s.jumps), x + 91., y, PAPER);
        }
        if ui.mode_hud.show_sync {
            let u = x + if ui.mode_hud.show_jumps { 108. } else { 0. };
            self.text(Small, "Sync", u, y, SUB);
            self.right(
                Body,
                &label!("{:.1}%", f32::from(s.sync) / 100.),
                u + 95.,
                y,
                PAPER,
            );
        }
    }

    pub(super) fn widgets(&mut self, g: &Game, ui: &Interface) {
        let right = self.anchor(ui, 0.975);
        let mut y = self.size[1] * 0.72;
        let mut widgets = g.widgets().0;
        widgets.sort_unstable_by_key(|item| item.map(|d| d.order));
        let mut trainer = false;
        for d in widgets.into_iter().flatten() {
            let [n, count, _] = g.view.widgets.get(d.slot);
            let (value, ink) = match d.slot {
                HudSlot::SSJ => continue,
                HudSlot::TRAINER if !ui.mode_hud.show_strafetrainer => continue,
                HudSlot::TRAINER => {
                    trainer = true;
                    let value = g.view.playback.map_or(n, |t| i32::from(t.trainer));
                    let color = if (90..=110).contains(&value) {
                        MINT
                    } else if value < 0 {
                        RED
                    } else {
                        PAPER
                    };
                    if count > 0 || g.view.playback.is_some() {
                        (label!("{value}%"), color)
                    } else {
                        (label!("—"), SUB)
                    }
                }
                _ => (label!("{n}"), PAPER),
            };
            self.right(
                Small,
                self.fit(Small, &d.caption, 106.),
                right - 61.,
                y,
                SUB,
            );
            self.right(Body, &value, right, y, ink);
            y += 22.;
        }
        if !trainer && ui.mode_hud.show_strafetrainer {
            if let Some(t) = g.view.playback {
                self.right(Body, &label!("Strafe    {}%", t.trainer), right, y, SUB);
            } else if ui.studio.active {
                self.right(Body, "Strafe trainer", right, y, SUB);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quantized_clock_exact_finish_and_signed_splits() {
        let ns = 52_712_330_000;
        assert_eq!(&*clock(ns, Some(50)), "0:52.70");
        assert_eq!(&*clock(ns, Some(10)), "0:52.71");
        assert_eq!(&*clock(ns, Some(100)), "0:52.70");
        assert_eq!(&*clock(ns, None), "0:52.712");
        assert_eq!(&*clock(3_661_999_999_999, Some(50)), "1:01:01.95");
        assert_eq!(&*clock(3_661_999_999_999, None), "1:01:01.999");
        for (v, want) in [
            (0, "0.00"),
            (-9, "−0.009"),
            (1, "+0.001"),
            (-374, "−0.37"),
            (60_000, "+1:00"),
            (-126_001, "−2:06"),
        ] {
            assert_eq!(delta(v, false).as_str(), want);
        }
        assert_eq!(&*delta(-374, true), "−0.374");
    }
}
