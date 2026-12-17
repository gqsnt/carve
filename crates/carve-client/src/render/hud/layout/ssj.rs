use super::*;
use crate::{
    config::{Cadence, DeltaColor, Palette, Ssj},
    interface::telemetry::Jump,
};
use carve_ext_abi::JumpStats;

const DECAY: [f32; 6] = [1., 0.76, 0.57, 0.42, 0.31, 0.23];

fn row_opacity(row: usize, blend: f32) -> f32 {
    let from = if row == 0 { 0.82 } else { DECAY[row - 1] };
    from + (DECAY[row] - from) * blend
}

fn band(hundredths: i32, thresholds: [f32; 3], rounded_up: bool) -> usize {
    let value = hundredths as f32 / 100.;
    thresholds.partition_point(|&edge| value > edge || (value == edge && !rounded_up))
}
fn positive(j: Jump) -> bool {
    j.delta > 0 || (j.delta == 0 && j.stats.flags & JumpStats::TINY_POSITIVE_DELTA != 0)
}
fn delta_band(j: Jump, cfg: Ssj) -> usize {
    if !positive(j) {
        0
    } else if cfg.delta_color == DeltaColor::Fixed {
        band(
            j.delta,
            cfg.delta,
            j.stats.flags & JumpStats::DELTA_ROUNDED_UP != 0,
        )
    } else {
        band(
            j.stats.gain,
            cfg.gain,
            j.stats.flags & JumpStats::GAIN_ROUNDED_UP != 0,
        )
    }
}

impl Canvas<'_> {
    pub(super) fn history(&mut self, g: &Game, ui: &Interface) {
        let cfg = ui.options.ssj;
        if !ui.studio.active && (cfg.cadence == Cadence::Off || g.view.playback.is_some()) {
            return;
        }
        let m = ui.mode_hud;
        let history = &ui.flow.ssj;
        let opacity = history.opacity();
        let x = self.anchor(ui, 0.025);
        let y = self.size[1] * 0.66;
        if opacity == 0. || history.jumps[0].n == 0 {
            if ui.studio.active {
                self.text(Body, "SSJ", x, y, SUB);
            }
            return;
        }

        let cvd = ui.options.palette == Palette::Cvd;
        let palette = if cvd { theme::CVD } else { theme::BANDS };
        let shown = usize::from(m.ssj_rows).min(6);
        let start = self.data.len();
        let gap = if cvd { 21. } else { 14. };
        // Reserve the entire row even on J1. The pivot for scaling in
        // Studio must not move when the previous-flight columns appear.
        let columns = [
            ("G", cfg.gain, true, JumpStats::GAIN_ROUNDED_UP),
            ("Sy", cfg.sync, m.show_sync, JumpStats::SYNC_ROUNDED_UP),
            (
                "Eff",
                cfg.efficiency,
                m.show_efficiency,
                JumpStats::EFF_ROUNDED_UP,
            ),
        ]
        .map(|(label, bands, show, flag)| {
            (
                label,
                bands,
                flag,
                if show {
                    self.width(Small, label) + 52.
                } else {
                    0.
                },
            )
        });
        let mut width = if m.show_jumps { 50. } else { 0. } + 61. + 67. + 49.;
        for (_, _, _, w) in columns {
            if w > 0. {
                width += w + gap;
            }
        }
        for (i, &j) in history.jumps[..shown].iter().enumerate() {
            if j.n == 0 {
                break;
            }
            let row = self.data.len();
            let y = y - i as f32 * 24.;
            let mut u = x;
            if m.show_jumps {
                self.right(Body, &label!("J{}", j.n), u + 37., y, PAPER);
                u += 50.;
            }
            self.right(
                Body,
                &label!("{:.0}", f64::from(j.speed) / 100.),
                u + 49.,
                y,
                PAPER,
            );
            u += 61.;
            if j.n > 1 {
                let sign = if positive(j) {
                    "+"
                } else if j.delta < 0 || j.stats.flags & JumpStats::DELTA_ROUNDED_UP != 0 {
                    "−"
                } else {
                    ""
                };
                let d = label!("{sign}{:.0}", f64::from(j.delta.unsigned_abs()) / 100.);
                let tone = if cvd || cfg.delta_color == DeltaColor::Fixed {
                    palette[delta_band(j, cfg)]
                } else {
                    SUB
                };
                self.right(Body, &d, u + 48., y, tone);
                u += 67.;
                if j.stats.flags & JumpStats::FLIGHT != 0 {
                    let values = [
                        j.stats.gain,
                        i32::from(j.stats.sync),
                        i32::from(j.stats.efficiency),
                    ];
                    for ((label, bands, flag, w), raw) in columns.into_iter().zip(values) {
                        if w == 0. {
                            continue;
                        }
                        let tier = band(raw, bands, j.stats.flags & flag != 0);
                        let ink = if !cvd && flag == JumpStats::EFF_ROUNDED_UP {
                            SUB
                        } else {
                            palette[tier]
                        };
                        let value = label!("{:.0}%", f64::from(raw) / 100.);
                        let end = u + w;
                        self.text(Small, label, u, y, SUB);
                        self.right(Body, &value, end, y, ink);
                        if cvd && tier == 3 {
                            self.text(Small, "◇", end + 2., y - 2., ink);
                        }
                        u = end + gap;
                    }
                    self.text(Small, "Stf", u, y, SUB);
                    let count = j.stats.strafes;
                    self.right(
                        Body,
                        &label!("{count}"),
                        u + 49.,
                        y,
                        if count > 0 { PAPER } else { SUB },
                    );
                    debug_assert!((u + 49. - x - width).abs() < 0.01);
                }
            }
            self.opacity(row, opacity * row_opacity(i, history.row_blend()));
        }
        // Keep the entire log (including padded glyphs) out of the landing
        // area even on a narrow display with all optional columns selected.
        let limit = (self.size[0] * 0.35 - x - 9.).max(1.);
        let factor = (limit / width.max(1.)).min(1.);
        if factor < 1. {
            let origin = [x * self.a.scale, y * self.a.scale];
            for q in &mut self.data[start..] {
                for (i, base) in origin.into_iter().enumerate() {
                    let center = base + (q.rect[i] - base) * factor;
                    q.rect[i + 2] *= factor;
                    let half = q.rect[i + 2] / 2.;
                    q.rect[i] = (center - half).round() + half;
                }
            }
        }
        let h = 24. * shown as f32 * factor;
        self.field = Some([x, y + 12. - h, width * factor, h]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_moves_to_each_lower_opacity_without_an_overshoot() {
        for row in 0..DECAY.len() {
            let from = row_opacity(row, 0.);
            let to = row_opacity(row, 1.);
            assert_eq!(to, DECAY[row]);
            if row > 0 {
                assert_eq!(from, DECAY[row - 1]);
            }
            let mut last = from;
            for step in 1..=64 {
                let v = row_opacity(row, step as f32 / 64.);
                assert!((v - last) * (to - from) >= 0. && v <= 1.);
                last = v;
            }
        }
    }

    #[test]
    fn four_bands_use_unrounded_measurements_and_coupled_high_speed_delta() {
        let mut cfg = Ssj::default();
        for (thresholds, edges) in [
            (cfg.gain, [5500, 7000, 8200]),
            (cfg.sync, [7000, 8500, 9400]),
            (cfg.efficiency, [5500, 7000, 8300]),
            (cfg.delta, [1000, 3000, 6000]),
        ] {
            for (i, boundary) in edges.into_iter().enumerate() {
                assert_eq!(band(boundary - 1, thresholds, false), i);
                assert_eq!(band(boundary, thresholds, true), i);
                assert_eq!(band(boundary, thresholds, false), i + 1);
            }
        }
        let mut j = Jump {
            speed: 156000,
            delta: 1,
            stats: JumpStats {
                gain: 8200,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(delta_band(j, cfg), 3);
        j.stats.flags = JumpStats::GAIN_ROUNDED_UP;
        assert_eq!(delta_band(j, cfg), 2);
        j.delta = 0;
        j.stats.flags = JumpStats::TINY_POSITIVE_DELTA;
        assert_eq!(delta_band(j, cfg), 3);
        j.stats.flags = 0;
        j.delta = 1;
        cfg.delta_color = DeltaColor::Fixed;
        assert_eq!(delta_band(j, cfg), 0);
        cfg.delta_color = DeltaColor::Gain;
        for n in [-1, 0] {
            j.delta = n;
            assert_eq!(delta_band(j, cfg), 0);
        }
        assert_eq!(band(7999, [79.99, 80., 80.01], false), 1);
        assert_eq!(band(7999, [79.99, 80., 80.01], true), 0);
        assert_eq!(
            theme::CVD,
            [
                [230, 159, 0, 255],
                [240, 228, 66, 255],
                [108, 195, 240, 255],
                [255; 4]
            ]
        );
    }
}
