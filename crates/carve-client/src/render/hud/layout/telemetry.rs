use super::super::Face;
use super::*;
use crate::interface::telemetry::Prespeed;
use carve_sim::{Mode, Weapon};
mod readings;
pub(in crate::render::hud) use readings::Readings;

use readings::split_targets;

fn split_time(ms: i32) -> ArrayString<256> {
    let mut number = delta(ms, true);
    if ms.unsigned_abs() < 60_000 {
        let _ = number.try_push('s');
    }
    number
}

fn split_speed(speed: i64) -> ArrayString<256> {
    let sign = if speed < 0 {
        "−"
    } else if speed > 0 {
        "+"
    } else {
        ""
    };
    label!("· {sign}{} u/s", speed.unsigned_abs())
}

pub(super) fn watch_heading(g: &Game) -> ArrayString<256> {
    let meta = g.watch_meta();
    let holder = meta
        .map(|m| m.holder_name.as_str())
        .filter(|s| !s.is_empty());
    if let Some(id) = g.view.focus {
        return holder.or_else(|| g.session_name(id)).map_or_else(
            || label!("WATCHING · #{id}"),
            |name| label!("WATCHING · {name}"),
        );
    }
    let Some(t) = g.view.playback else {
        return label!("WATCHING");
    };
    let mut heading = label!("REPLAY");
    if let Some(m) = meta {
        let _ = write!(heading, " · {}", m.selector);
    } else if g.view.hud.watching.is_some_and(|w| w.world) {
        let _ = heading.try_push_str(" · WR");
    }
    let cue = match t.quarters {
        0 => " · PAUSED",
        1 => " · 0.25×",
        2 => " · 0.5×",
        8 => " · 2×",
        _ => "",
    };
    let _ = heading.try_push_str(cue);
    if let Some(name) = holder {
        let _ = write!(heading, " · {name}");
    }
    heading
}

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

/// The sampler owns time quantization. This only chooses the number of
/// decimal places, preserving exact finish and paused-replay milliseconds.
pub(super) fn elapsed(g: &Game) -> ArrayString<256> {
    let sample = &g.motion.cadence;
    let live = matches!(sample.hud.phase, Phase::Running | Phase::Practice)
        && !sample.paused
        && sample.playback.is_none_or(|t| t.quarters != 0);
    clock(sample.hud.elapsed_ns, live.then_some(10))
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
    /// The field, right edge and resize pivot depend only on the mode and
    /// configured velocity cap. No measured digit can change the next field.
    fn speed_field(&self, r: &Readings) -> (Face, [f32; 4]) {
        let (face, fraction, height) = if r.watch {
            (Speed, 0.695, 42.)
        } else if r.mode == Mode::Bhop {
            (Time, 0.805, 30.)
        } else {
            (Speed, 0.605, 42.)
        };
        let width = self.width(face, "0") * if r.wide { 5. } else { 4. };
        (
            face,
            [
                (self.size[0] - width) * 0.5,
                self.size[1] * fraction - height * 0.5,
                width,
                height,
            ],
        )
    }

    pub(super) fn speed(&mut self, r: &Readings, g: &Game, ui: &Interface) {
        let (face, [x, y, w, h]) = self.speed_field(r);
        let ink = if r.watch {
            PAPER
        } else if r.preview.is_some() {
            theme::tint(if ui.mode_hud.speed_delta_color {
                0.45
            } else {
                0.
            })
        } else if r.mode == Mode::Bhop && r.hud.phase == Phase::Ready {
            match g.motion.prespeed {
                Prespeed::Warning => theme::AMBER,
                Prespeed::Over => RED,
                Prespeed::Normal => theme::tint(ui.speed_tint()),
            }
        } else {
            theme::tint(ui.speed_tint())
        };
        self.field = Some([x, y, w, h]);
        self.center(face, &label!("{}", r.speed), x + w * 0.5, y + h * 0.5, ink);
    }

    pub(super) fn vertical(&mut self, r: &Readings, g: &Game, ui: &Interface) {
        let layout = ui.mode_hud.layout;
        let (_, speed) = self.speed_field(r);
        let ([x, y, w, h], scale) = layout
            .movement
            .resolve(self.size, ui.options.safe_zone, speed);
        let width = self.width(Label, if r.wide { "↑00000" } else { "↑0000" });
        // The second placement is relative to the resolved Speed box. The
        // group transform applies both scales to the vertical digits.
        let factor = layout.vertical_scale();
        let cx = x + w + 11. * scale + width * factor * 0.5;
        let cy = y + h * 0.5 + 2. * scale;
        self.field = Some([cx - width * 0.5, cy - 12., width, 24.]);
        let Some(z) = r.vertical else {
            self.center(Label, "—", cx, cy, SUB);
            return;
        };
        let ink = if r.watch {
            SUB
        } else if r.preview.is_none() && g.motion.capped {
            RED
        } else if ui.options.vz_dir_color && z != 0 {
            if z > 0 { theme::UP } else { theme::DOWN }
        } else {
            // Keep the value readable on the ground. Airborne emphasis
            // affects the ink only and never gates an explicitly enabled lane.
            let emphasis = if r.preview.is_some() {
                1.
            } else {
                ui.flow.vertical()
            };
            std::array::from_fn(|i| {
                (f32::from(SUB[i]) + f32::from(PAPER[i] - SUB[i]) * emphasis * 0.5).round() as u8
            })
        };
        let sign = if z > 0 {
            "↑"
        } else if z < 0 {
            "↓"
        } else {
            ""
        };
        self.right(
            Label,
            &label!("{sign}{}", z.unsigned_abs()),
            cx + width * 0.5,
            cy,
            ink,
        );
    }

    pub(super) fn timer(&mut self, r: &Readings, g: &Game) {
        let paused = r.preview.is_none() && g.view.playback.is_some_and(|p| p.quarters == 0);
        if r.preview.is_none()
            && !r.watch
            && r.hud.phase != Phase::Running
            && (r.hud.phase != Phase::Practice
                || g.view.player.mode == MoveMode::Noclip
                || !g
                    .run_status()
                    .is_some_and(|v| v.practice_clocked && !v.in_start))
        {
            return;
        }
        let value = if r.preview.is_some() {
            clock(r.hud.elapsed_ns, Some(10))
        } else if paused {
            clock(g.view.hud.elapsed_ns, None)
        } else {
            elapsed(g)
        };
        let y = self.size[1]
            * if r.watch {
                0.082
            } else if r.mode == Mode::Bhop {
                0.745
            } else {
                0.668
            };
        let cx = self.size[0] * 0.5;
        let width = self.width(Time, "00:00:00.000");
        let (whole, tail) = value.split_at(value.find('.').unwrap_or(value.len()));
        // A rolling minute or an extra millisecond must not move the point.
        let point = cx + (self.width(Time, "0:00") - self.width(Time, ".00")) * 0.5;
        self.field = Some([cx - width * 0.5, y - 15., width, 30.]);
        self.right(Time, whole, point, y, PAPER);
        self.text(Time, tail, point, y, if paused { PAPER } else { SUB });
    }

    pub(in crate::render::hud) fn split(&mut self, r: &Readings, ui: &Interface) {
        let s = r.hud;
        let preview = r.preview.is_some();
        if ui.cinema() || (!r.watch && !matches!(s.phase, Phase::Running | Phase::Practice)) {
            return;
        }
        let opacity = if preview {
            1.
        } else {
            (ui.split_time.as_secs_f32() / if r.watch { 0.12 } else { 0.3 }).min(1.)
        };
        let keep = !r.watch && (ui.mode_hud.compact_progress || preview);
        let jumps = !r.watch && r.mode == Mode::Bhop && ui.mode_hud.show_jumps;
        let progress = !r.watch && (keep || opacity > 0.) && (s.stages > 1 || s.checkpoints > 0);
        let mut targets = if opacity > 0. {
            split_targets(&s)
        } else {
            Default::default()
        };
        // Keep Normal's two transient comparisons. Full can also show
        // a distinct PR while racing a separate Target and WR.
        if ui.hud_view != crate::interface::HudView::Full {
            targets.truncate(2);
        }
        let count = targets.len();
        if !progress && !jumps && count == 0 {
            return;
        }
        let bhop = r.mode == Mode::Bhop;
        let y = self.size[1]
            * if r.watch {
                0.126
            } else if bhop {
                0.86
            } else {
                0.718
            };
        let face = if r.watch { Label } else { Body };
        let tag = if r.watch { Body } else { Small };
        // At small scales adjacent halo cells can paint over one another's
        // ink. Allow two extra device pixels of tracking on the split row.
        let tracking = if self.a.scale < 1. { 2. } else { 1. };
        // Reserve stable digit columns and expand for unusually long
        // times, speeds or tags. Include the tracking applied below.
        let span = |f, text: &str| {
            let gaps = text
                .chars()
                .filter(|c| !c.is_whitespace())
                .count()
                .saturating_sub(1);
            self.width(f, text) + tracking * gaps as f32 / self.a.scale
        };
        let mut time_w = span(face, "−00.000s");
        let mut role_w = span(tag, "WR");
        let mut speed_w: f32 = 0.;
        let numbers = targets
            .iter()
            .map(|d| {
                let time = split_time(d.ms);
                let speed = d.speed().map(split_speed);
                let time_span = span(face, &time);
                time_w = time_w.max(time_span);
                role_w = role_w.max(span(tag, d.role));
                let speed_span = speed.as_deref().map_or(0., |v| span(tag, v));
                if speed.is_some() {
                    speed_w = speed_w.max(span(tag, "· −0000 u/s").max(speed_span) + 6.);
                }
                (time, time_span, speed, speed_span)
            })
            .collect::<arrayvec::ArrayVec<_, 3>>();
        let cell = role_w + time_w + speed_w + 24.;
        let prefix = if progress {
            self.width(
                Small,
                if s.stages > 1 {
                    "S000/000"
                } else {
                    "CP 000/000"
                },
            ) + 6.
        } else {
            0.
        };
        let jump_w = if jumps {
            self.width(Small, "J0000") + 12.
        } else {
            0.
        };
        let width = prefix + jump_w + count as f32 * cell;
        let mut x = (self.size[0] - width) * 0.5;
        let first = self.data.len();
        self.field = Some([x, y - 11., width, 22.]);
        if progress {
            let text = if s.stages > 1 {
                label!("S{}/{}", s.stage.max(1), s.stages)
            } else {
                label!("CP {}/{}", s.checkpoint, s.checkpoints)
            };
            x += prefix;
            self.right(
                Small,
                &text,
                x - 6.,
                y,
                theme::fade(SUB, if keep { 1. } else { opacity }),
            );
        }
        if jumps {
            x += jump_w;
            self.right(Small, &label!("J{}", s.jumps), x - 6., y, SUB);
        }
        for (d, (number, time_span, speed, speed_span)) in targets.iter().zip(&numbers) {
            x += cell;
            let right = x - 8.;
            let time_edge = right - speed_w;
            let label_edge = time_edge - time_span - 7.;
            let world = d.role == "WR";
            for (f, word, edge, tone) in [
                (
                    tag,
                    d.role,
                    label_edge,
                    if world { theme::GOLD } else { SUB },
                ),
                (face, number.as_str(), time_edge, delta_color(d.ms, world)),
                (
                    tag,
                    speed.as_deref().unwrap_or(""),
                    time_edge + 6. + speed_span,
                    match d.speed() {
                        Some(v) if v > 0 => MINT,
                        Some(v) if v < 0 => RED,
                        _ => SUB,
                    },
                ),
            ] {
                let start = self.data.len();
                self.right(f, word, edge, y, theme::fade(tone, opacity));
                for (i, q) in self.data[start..].iter_mut().rev().enumerate() {
                    q.rect[0] -= i as f32 * tracking;
                }
            }
        }
        if width > self.size[0] - 16. {
            let available = (self.size[0] - 16.).max(1.);
            let scale = available / width;
            self.shrink_panel(first, [self.size[0] * 0.5, y], scale);
            self.field = Some([8., y - 11. * scale, available, 22. * scale]);
        }
    }

    pub(in crate::render::hud) fn state(&mut self, r: &Readings, g: &Game, ui: &Interface) {
        use crate::interface::studio::StudioPreview::*;
        let mut suffix = label!("");
        let (mut text, color) = match r.preview {
            Some(Live) => (label!("WATCHING · kuro"), theme::SKY),
            Some(Replay) => (label!("REPLAY · WR · sora"), theme::SKY),
            Some(Run) => (label!("STATE"), SUB),
            _ if r.watch => (watch_heading(g), theme::SKY),
            None if g.view.player.mode == MoveMode::Noclip => (label!("NOCLIP"), SAND),
            None if r.hud.phase == Phase::Invalid => {
                if g.context().is_some_and(|c| c.invalid_prespeed) {
                    (label!("INVALID · PRESPEED"), RED)
                } else {
                    (label!("INVALID"), RED)
                }
            }
            _ if r.hud.phase == Phase::Practice => {
                if r.hud.saved > 0 {
                    suffix = label!("    CP #{}/15", r.hud.selection.max(1));
                }
                (label!("◆ PRACTICE"), MINT)
            }
            _ => return,
        };
        let limit = (ui.options.safe_zone.width(self.size) * 0.30).min(360.);
        if self.width(Small, &text) > limit {
            text.truncate(self.fit(Small, &text, limit - self.width(Small, "…")).len());
            let _ = text.try_push('…');
        }
        let width = self.width(Small, &text);
        let full = width + self.width(Small, &suffix);
        let x = (self.size[0] - full) * 0.5;
        let y = self.size[1] * if r.watch { 0.036 } else { 0.038 };
        let rect = [x - 13., y - 13., full + 26., 26.];
        self.field = Some(rect);
        let halo = self.halo;
        self.halo = false;
        self.rect(rect, 13., theme::alpha(DARK, 252));
        self.shape(rect, 13., 1., 0., theme::alpha(color, 78));
        self.text(Small, &text, x, y, color);
        self.text(Small, &suffix, x + width, y, SUB);
        self.halo = halo;
    }

    pub(super) fn weapon(&mut self, g: &Game, ui: &Interface) {
        let (name, opacity) = if ui.in_studio() {
            ("USP", 1.)
        } else {
            let active = g.view.player.equipment.active;
            let opacity = ui.flow.weapon();
            if opacity == 0. || active == Weapon::Empty {
                return;
            }
            (active.label(), opacity)
        };
        self.right(
            Small,
            name,
            self.anchor(ui, 0.945),
            self.size[1] * 0.952,
            theme::fade(SUB, opacity),
        );
    }

    pub(super) fn widgets(&mut self, g: &Game, ui: &Interface) {
        use carve_net::hud::ModeHint;
        let right = self.anchor(ui, 0.975);
        if ui.in_studio() {
            self.right(
                Body,
                "Server widgets",
                right,
                self.size[1] * 0.64 - 11.,
                SUB,
            );
            return;
        }
        let mut widgets = g.widgets().0;
        widgets.sort_unstable_by_key(|item| item.map(|d| (d.order, d.slot.get())));
        let mut y = self.size[1] * 0.64 - 11.;
        for d in widgets.into_iter().rev().flatten() {
            if matches!(
                (d.hints.mode, g.mode()),
                (ModeHint::Bhop, Mode::Surf) | (ModeHint::Surf, Mode::Bhop)
            ) {
                continue;
            }
            let palette = if ui.options.palette == crate::config::Palette::Cvd {
                theme::CVD
            } else {
                theme::BANDS
            };
            let accent = [PAPER, MINT, theme::SKY, theme::SAND][usize::from(d.accent.min(3))];
            let mut x = right;
            for (value, bands) in g
                .motion
                .cadence
                .widgets
                .get(d.slot)
                .into_iter()
                .zip(d.hints.bands)
                .rev()
            {
                let ink = if bands == [0; 3] {
                    accent
                } else {
                    palette[bands.partition_point(|&threshold| i32::from(threshold) <= value)]
                };
                let text = label!("{value}");
                self.right(Body, &text, x, y, ink);
                x -= self.width(Body, &text).max(38.) + 10.;
            }
            self.right(Small, self.fit(Small, &d.caption, 120.), x, y, SUB);
            y -= 22.;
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
        assert_eq!(&*split_time(-84), "−0.084s");
        assert_eq!(&*split_speed(-126), "· −126 u/s");
        assert_eq!(&*split_speed(0), "· 0 u/s");
        assert_eq!(&*split_speed(42), "· +42 u/s");
    }
}
