use super::telemetry::{clock, delta, delta_color};
use super::*;
use crate::interface::{LastFinish, ResultKind};
use carve_net::{
    browse::{cutoffs, group},
    results::Completion,
};
use carve_sim::{Mode, Style};

fn badge(d: Completion) -> ArrayString<256> {
    let mut tag = label!("");
    if d.track != 0 {
        let _ = write!(tag, "Bonus {}", d.track);
    }
    if d.stage != 0 {
        if !tag.is_empty() {
            tag.push_str(" · ");
        }
        let _ = write!(tag, "Stage {}", d.stage);
    }
    if d.style != Style::Normal {
        if !tag.is_empty() {
            tag.push_str(" · ");
        }
        tag.push_str(d.style.label());
    }
    tag
}

fn rank_line(f: LastFinish) -> Option<ArrayString<256>> {
    if matches!(f.kind(), ResultKind::Practice | ResultKind::Finish) {
        return None;
    }
    let d = f.data;
    let (pos, total) = d.rank?;
    let old = d.launch_rank.map(|(p, n)| group(cutoffs(n), p));
    let g = group(cutoffs(total), pos);
    let mut text = label!("#{pos} / {total}");
    if let Some(gain) = d.rank_gain.filter(|&n| n > 0) {
        let _ = write!(text, "   ↑{gain}");
    }
    let wr = f.kind() == ResultKind::World;
    text.push_str("   ");
    if let Some(from) = old.filter(|&from| from > g || wr) {
        let _ = write!(text, "G{from} → ");
    }
    if wr {
        text.push_str("WR");
    } else {
        let _ = write!(text, "G{g}");
    }
    Some(text)
}

fn comparison(t: u64, base: u64) -> i32 {
    ((i128::from(t) - i128::from(base)) / 1_000_000)
        .clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32
}

fn centered_rect([w, h]: [f32; 2], scale: f32, height: f32, quiet: bool) -> [f32; 4] {
    let width = (w * 0.90).min(if quiet { 380. } else { 450. });
    let top = (h * 0.18).min(h * 0.5 - 26. / scale - height);
    [(w - width) * 0.5, top, width, height]
}

impl LastFinish {
    fn title(self) -> (&'static str, Color) {
        match self.kind() {
            ResultKind::Practice => ("PRACTICE · UNRANKED", theme::AMBER),
            ResultKind::World => ("WORLD RECORD", theme::GOLD),
            ResultKind::Personal => (crate::render::hud::PR_HEADING, MINT),
            ResultKind::First => ("FIRST COMPLETION", MINT),
            ResultKind::Finish => ("FINISH", PAPER),
        }
    }

    fn stats(self, mode: Mode) -> ArrayString<256> {
        let d = self.data;
        match mode {
            Mode::Bhop => label!(
                "{} jumps  ·  {:.1}% sync  ·  {} strafes",
                d.jumps,
                f32::from(d.sync) * 0.01,
                d.strafes
            ),
            Mode::Surf => label!("{:.0} u/s at finish", f64::from(d.speed) * 0.01),
        }
    }

    pub(super) fn height(self, side: bool) -> f32 {
        if self.data.elapsed_ns.is_none() {
            return if side { 65. } else { 92. };
        }
        let detailed = self.kind() != ResultKind::Finish;
        let mut h = match (side, detailed) {
            (true, _) => 69.,
            (false, false) => 87.,
            (false, true) => 99.,
        };
        if self.data.pr_ns.is_some() || self.data.wr_ns.is_some() {
            h += if side { 26. } else { 33. };
        }
        if rank_line(self).is_some() {
            h += if side { 24. } else { 33. };
        }
        if detailed {
            h += if side { 22. } else { 27. };
        }
        h
    }
}

impl Canvas<'_> {
    pub(super) fn finish(&mut self, g: &Game, f: LastFinish) {
        let height = f.height(false);
        let factor = ((self.size[1] * 0.48 - 26. / self.a.scale) / height).clamp(0.1, 1.);
        let mut rect = centered_rect(
            self.size,
            self.a.scale,
            height * factor,
            f.kind() == ResultKind::Finish,
        );
        rect[3] = height;
        let start = self.data.len();
        self.finish_card(g.mode(), f, rect, false);
        if factor < 1. {
            self.shrink_panel(start, [self.size[0] * 0.5, rect[1]], factor);
        }
    }

    pub(super) fn finish_card(&mut self, mode: Mode, f: LastFinish, rect: [f32; 4], side: bool) {
        let [x, y, w, h] = rect;
        let (heading, ink) = f.title();
        let detailed = f.kind() != ResultKind::Finish;
        let halo = self.halo;
        self.halo = false;
        let (cx, left) = (x + w * 0.5, x + 15.);
        self.modal(rect);
        let edge = if detailed { ink } else { theme::INK_3 };
        self.shape(rect, 10., 1., 0., theme::alpha(edge, 88));
        if side {
            self.rect([x, y + 7., 3., h - 14.], 1.5, edge);
        } else {
            self.rect([cx - 23., y + 13., 46., 3.], 1.5, edge);
        }
        let d = f.data;
        let tag = badge(d);
        let title_y = y + if side { 19. } else { 34. };
        let font = if side { Small } else { Body };
        let tw = self.width(font, heading);
        let rest = (w - tw - 47.).max(0.);
        let tag = if tag.is_empty() && side {
            "Last finish"
        } else {
            tag.as_str()
        };
        let tag = self.fit(Small, tag, rest);
        let tag_w = if tag.is_empty() {
            0.
        } else {
            self.width(Small, tag) + 18.
        };
        let tx = if side { left } else { cx - (tw + tag_w) * 0.5 };
        self.text(font, heading, tx, title_y, ink);
        if !tag.is_empty() {
            let at = if side {
                x + w - tag_w - 3.
            } else {
                tx + tw + 15.
            };
            if tag != "Last finish" {
                self.rect([at - 4., title_y - 9., tag_w - 10., 18.], 4., KEY);
            }
            self.text(Small, tag, at, title_y, SUB);
        }
        let Some(time) = d.elapsed_ns else {
            let note = if side {
                "No comparable time"
            } else {
                "Clock disabled · no comparable time"
            };
            if side {
                self.text(Body, note, left, y + 44., SUB);
            } else {
                self.center(Body, note, cx, y + 62., SUB);
            }
            self.halo = halo;
            return;
        };
        let face = if side || !detailed { Time } else { Speed };
        let time_y = y + if side {
            46.
        } else if detailed {
            70.
        } else {
            62.
        };
        let text = clock(time, None);
        let face = if self.width(face, &text) > w - 24. {
            Label
        } else {
            face
        };
        if side {
            self.text(face, &text, left, time_y, PAPER);
        } else {
            self.center(face, &text, cx, time_y, PAPER);
        }
        let mut cy = y + if side {
            76.
        } else if detailed {
            108.
        } else {
            95.
        };
        if d.pr_ns.is_some() || d.wr_ns.is_some() {
            let font = if side { Small } else { Mono };
            let entries = [("PR", d.pr_ns), ("WR", d.wr_ns)].map(|(tag, base)| {
                base.map(|base| {
                    let ms = comparison(time, base);
                    let text = label!("{tag}  {}", delta(ms, true));
                    let color = if tag == "WR" && ms > 0 {
                        SUB
                    } else {
                        delta_color(ms, tag == "WR")
                    };
                    let width = self.width(font, &text) + 18.;
                    (text, color, width)
                })
            });
            let width = entries.iter().flatten().map(|e| e.2).sum::<f32>()
                + if entries.iter().all(Option::is_some) {
                    10.
                } else {
                    0.
                };
            let mut dx = if side { left } else { cx - width * 0.5 };
            let height = if side { 21. } else { 26. };
            for (text, color, width) in entries.into_iter().flatten() {
                self.rect([dx, cy - height * 0.5, width, height], 5., DARK);
                self.shape([dx, cy - height * 0.5, width, height], 5., 1., 0., LINE);
                self.text(font, &text, dx + 9., cy, color);
                dx += width + 10.;
            }
            cy += if side { 26. } else { 33. };
        }
        if let Some(rank) = rank_line(f) {
            let font = if side { Small } else { Body };
            let text = self.fit(font, &rank, w - 46.);
            let width = self.width(font, text) + 22.;
            let dx = if side { left } else { cx - width * 0.5 };
            let height = if side { 21. } else { 26. };
            self.rect([dx, cy - height * 0.5, width, height], 5., KEY);
            self.text(font, text, dx + 11., cy, ink);
        }
        if detailed {
            let stats = f.stats(mode);
            let text = self.fit(Small, &stats, w - 30.);
            if side {
                self.text(Small, text, left, y + h - 15., SUB);
            } else {
                self.center(Small, text, cx, y + h - 19., SUB);
            }
        }
        self.halo = halo;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_net::TimerTone;
    fn record() -> LastFinish {
        LastFinish {
            data: Completion {
                outcome: Some(TimerTone::PersonalBest),
                launch_rank: Some((61, 200)),
                rank: Some((11, 250)),
                rank_gain: Some(50),
                elapsed_ns: Some(40_000_000_000),
                pr_ns: Some(41_000_000_000),
                wr_ns: Some(39_400_000_000),
                ..Default::default()
            },
        }
    }
    #[test]
    fn both_populations_drive_the_group_label_and_regular_finish_is_compact() {
        let mut f = record();
        assert_eq!(rank_line(f).unwrap().as_str(), "#11 / 250   ↑50   G5 → G2");
        f.data.outcome = Some(TimerTone::WorldRecord);
        assert!(rank_line(f).unwrap().ends_with("G5 → WR"));
        f.data.outcome = Some(TimerTone::Finish);
        assert!(rank_line(f).is_none());
        assert!(f.height(false) < record().height(false) - 50.);
        f.data.track = 1;
        f.data.stage = 3;
        f.data.style = Style::Scroll;
        assert_eq!(badge(f.data).as_str(), "Bonus 1 · Stage 3 · Scroll");
        assert_eq!(comparison(40_123_456_789, 40_500_000_000), -376);
    }
    #[test]
    fn finish_keeps_crosshair_clear_on_short_and_four_by_three_viewports() {
        let h = record().height(false);
        for [w, height] in [
            [1280., 720.],
            [1024., 768.],
            [1366., 768.],
            [1920., 1080.],
            [3440., 1440.],
        ] {
            for scale in [0.8, 1., 1.4, 1.5] {
                let rect = centered_rect([w / scale, height / scale], scale, h, false);
                assert!(rect[1] >= 0. && (rect[1] + h) * scale + 2. <= height * 0.5 - 24.);
                assert!(((rect[0] + rect[2] * 0.5) * scale - w * 0.5).abs() < 0.001);
                if height >= 1080. {
                    assert!((rect[1] * scale - height * 0.18).abs() < 0.001);
                }
            }
        }
    }
}
