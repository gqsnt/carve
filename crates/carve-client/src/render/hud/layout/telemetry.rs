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
    // Tabular advances centre the live digit count without moving the
    // pivot when a value changes within a column count.
    fn speed_field(&self, g: &Game) -> (Face, f32, f32, f32) {
        let watching = g.view.hud.watching.is_some();
        let bhop = !watching && g.mode() == Mode::Bhop;
        let face = if bhop { Label } else { Speed };
        let digits = g.motion.vh.unsigned_abs().checked_ilog10().unwrap_or(0) + 1;
        let width = self.width(face, "0") * digits as f32;
        let y = self.size[1]
            * if watching {
                0.58
            } else if bhop {
                0.914
            } else {
                0.61
            };
        (face, self.size[0] * 0.5 + width * 0.5, y, width)
    }

    pub(super) fn speed(&mut self, g: &Game, ui: &Interface) {
        let (face, right, y, w) = self.speed_field(g);
        let ink = if g.view.hud.watching.is_some() {
            PAPER
        } else if g.mode() == Mode::Bhop && g.view.hud.phase == Phase::Ready {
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
        let digits = label!("{}", g.motion.vh);
        let start = self.data.len();
        self.right(face, &digits, right, y, ink);
        let quads = &mut self.data[start..];
        // The narrow “1” has more side bearing than “0”. Align just the
        // two outer ink edges to the zero cell. An unchanged digit never
        // shifts as its neighbours change. Atlas padding is symmetric.
        let zero = self.a.glyph(face, '0');
        let center = self.size[0] * self.a.scale * 0.5;
        let half = ((quads.len() as f32 - 1.) * zero.advance + zero.size[0]) * 0.5;
        if let [only] = quads {
            only.rect[0] = (center - only.rect[2] * 0.5).round() + only.rect[2] * 0.5;
        } else if let [first, .., last] = quads {
            first.rect[0] = (center - half).round() + first.rect[2] * 0.5;
            last.rect[0] = (center + half).round() - last.rect[2] * 0.5;
        }
    }

    pub(super) fn vertical(&mut self, g: &Game, ui: &Interface) {
        let opacity = if g.view.hud.watching.is_some() {
            if !g.motion.show_vz {
                return;
            }
            1.
        } else if ui.studio.active || ui.options.preset == Preset::Telemetry {
            1.
        } else {
            ui.flow.vertical()
        };
        if opacity <= 0. {
            return;
        }
        let (face, edge, y, w) = self.speed_field(g);
        let surf = face == Speed;
        let field = self.width(
            Label,
            if g.physics.max_velocity >= 10000. {
                "↑00000"
            } else {
                "↑0000"
            },
        );
        let left = if surf {
            edge + 0.35 * 38.
        } else {
            edge - w - 0.35 * 18. - field
        };
        let y = if surf { y + 8. } else { y };
        let z = g.motion.vz;
        let color = if g.view.hud.watching.is_some() {
            SUB
        } else if g.motion.capped {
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
        self.field = Some([left, y - 12., field, 24.]);
        let text = label!("{sign}{}", z.unsigned_abs());
        let x = if surf {
            left
        } else {
            left + field - self.width(Label, &text)
        };
        self.text(Label, &text, x, y, theme::fade(color, opacity));
    }

    pub(super) fn timer(&mut self, g: &Game, ui: &Interface) {
        let s = g.view.hud;
        let paused = g.view.playback.is_some_and(|p| p.quarters == 0);
        let preview = ui.studio.active && s.phase != Phase::Running && !paused;
        if g.view.playback.is_none() && !preview && s.phase != Phase::Running {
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
        let field = self.width(Time, &value);
        let right = (self.size[0] + field) * 0.5;
        let y = if s.watching.is_some() {
            self.size[1] * 0.035 + 32.
        } else {
            self.size[1] * if bhop { 0.88 } else { 0.665 }
        };
        let split = value.find('.').unwrap_or(value.len());
        let (whole, tail) = value.split_at(split);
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
        let bhop = g.mode() == Mode::Bhop;
        let jumps = bhop && ui.mode_hud.show_jumps;
        let compact = ui.mode_hud.compact_progress || jumps;
        if !pop && !preview && !compact {
            return;
        }
        let mut progress = if s.stages > 1 {
            label!("S{}/{}", s.stage, s.stages)
        } else if s.checkpoints > 0 {
            label!("CP{}/{}", s.checkpoint, s.checkpoints)
        } else if preview {
            label!("Split")
        } else {
            label!("")
        };
        if jumps {
            if !progress.is_empty() {
                progress.push_str("   ·   ");
            }
            let _ = write!(progress, "J{}", s.jumps);
        }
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
        let right = (self.size[0] + width) * 0.5;
        let y = if s.watching.is_some() {
            self.size[1] * 0.035 + 61.
        } else {
            self.size[1] * if bhop { 0.944 } else { 0.71 }
        };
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
        } else if g.view.playback.is_some() {
            (label!("WATCHING   REPLAY"), theme::SKY)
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
        let current = g.controls.buttons() | g.last_input.buttons & (JUMP | USE);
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
        let show_trainer = ui.mode_hud.show_strafetrainer
            && !(g.view.hud.watching.is_some() && g.mode() == Mode::Surf);
        let mut trainer = false;
        for d in widgets.into_iter().flatten() {
            let [n, count, _] = g.view.widgets.get(d.slot);
            let (value, ink) = match d.slot {
                HudSlot::SSJ => continue,
                HudSlot::TRAINER if !show_trainer => continue,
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
        if !trainer && show_trainer {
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
