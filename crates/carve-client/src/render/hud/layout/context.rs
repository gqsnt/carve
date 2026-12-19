use super::telemetry::{clock, delta, delta_color};
use super::*;
use crate::interface::{ContextSurface as Surface, ResultKind};
use carve_sim::{Mode, Style};

fn rules(mode: Mode, style: Style, auto: bool, interval: u32, limit: f32) -> ArrayString<256> {
    let rate = 1_000_000_000. / f64::from(interval.max(1));
    let tick = if rate.fract() == 0. {
        label!("{rate:.0}")
    } else {
        label!("{rate:.1}")
    };
    match mode {
        Mode::Surf => label!("{tick}t  ·  {limit:.0} max"),
        Mode::Bhop => label!(
            "{tick}t  ·  {}",
            if auto && style != Style::Scroll {
                "Auto"
            } else {
                "Scroll"
            }
        ),
    }
}

impl Canvas<'_> {
    pub(super) fn card(&mut self, g: &Game, ui: &Interface) {
        let surface = ui.flow.surface();
        let peek = surface == Surface::Peek;
        if !ui.in_studio() && matches!(surface, Surface::Hidden | Surface::Finish) {
            return;
        }
        let start = self.data.len();
        let x = if peek {
            self.size[0] * 0.025
        } else {
            self.anchor(ui, 0.025)
        };
        let mut y = self.size[1] * 0.05;
        let width = (if peek {
            self.size[0] * 0.275 - 24.
        } else {
            ui.options.safe_zone.width(self.size) * 0.45
        })
        .min(430.);
        let h = g.motion.cadence.hud;
        if surface == Surface::EndSummary {
            self.summary(g, ui, x, y, width);
            return;
        }
        let card = g
            .context()
            .filter(|c| c.track == h.track && c.style == g.view.player.style);
        let stage = peek && h.stages > 1;
        let practicing = g.stance() == carve_plugins::Stance::Practice;
        let rows = if peek {
            6 + usize::from(stage)
        } else if practicing {
            3
        } else {
            4
        };
        self.scrim([x - 18., y - 22., width + 34., rows as f32 * 25. + 19.]);
        let mut detail = label!("");
        if let Some(t) = card.and_then(|c| c.tier) {
            let _ = write!(detail, "T{t}   ·   ");
        }
        if h.single_stage {
            let _ = write!(detail, "Stage {}", h.stage);
        } else if h.track == 0 {
            detail.push_str("Main");
        } else {
            let _ = write!(detail, "Bonus {}", h.track);
        }
        if g.view.player.style != Style::Normal || peek {
            let _ = write!(detail, "   ·   {}", g.view.player.style.label());
        }
        let name = card
            .as_ref()
            .map_or(g.arena.name.as_str(), |v| v.map.as_str());
        let title = self.fit(
            Label,
            name,
            (width - self.width(Small, &detail) - 18.).max(width * 0.4),
        );
        self.text(Label, title, x, y, PAPER);
        let dx = self.width(Label, title) + 14.;
        self.text(Small, self.fit(Small, &detail, width - dx), x + dx, y, SUB);
        y += 25.;
        let text = rules(
            g.mode(),
            g.view.player.style,
            g.physics.autobhop,
            g.physics.rate.interval().subsec_nanos(),
            g.physics.max_velocity,
        );
        self.text(Body, &text, x, y, SUB);
        if practicing {
            y += 25.;
            self.text(Small, "PRACTICE  ·  UNRANKED", x, y, theme::AMBER);
        }
        if !practicing || peek {
            let at = x + 40. + self.width(Body, "00:00.000");
            y += 27.;
            self.text(Small, "WR", x, y, theme::GOLD);
            if let Some(ns) = h.wr_ns.or_else(|| card.and_then(|c| c.wr_ns)) {
                self.right(Body, &clock(ns, None), at, y, theme::GOLD);
                if let Some(record) = card.filter(|c| c.wr_ns == Some(ns)) {
                    let mut holder = label!("");
                    if record.historical {
                        holder.push_str("[historical] ");
                    }
                    if let Some(name) = record.holder {
                        holder.push_str(&name);
                    }
                    self.text(
                        Body,
                        self.fit(Body, &holder, x + width - at - 18.),
                        at + 16.,
                        y,
                        PAPER,
                    );
                }
            } else {
                self.text(Body, "No record yet", x + 40., y, SUB);
            }
            y += 25.;
            self.text(Small, "PR", x, y, MINT);
            if let Some(ns) = h.pr_ns.or_else(|| card.and_then(|c| c.pb_ns)) {
                self.right(Body, &clock(ns, None), at, y, MINT);
                if let Some((pos, total)) =
                    card.filter(|c| c.pb_ns == Some(ns)).and_then(|c| c.rank)
                {
                    let rank = label!("#{pos} / {total}");
                    if pos <= 10 {
                        self.badge(&rank, at + 22., y, usize::from(pos > 1));
                    } else {
                        self.text(Small, &rank, at + 16., y, SUB);
                    }
                }
            } else {
                self.text(Body, "First completion", x + 40., y, SUB);
            }
        }
        if peek {
            if stage {
                y += 31.;
                self.text(Small, &label!("S{}", h.stage), x, y, SUB);
                let mut u = x + 40.;
                let c = card.filter(|c| c.stage == h.stage);
                for (name, time, ink) in [
                    ("WRCP", c.and_then(|c| c.stage_wr_ns), theme::GOLD),
                    ("PR", c.and_then(|c| c.stage_pb_ns), MINT),
                ] {
                    let value = time.map_or_else(|| label!("—"), |ns| clock(ns, None));
                    let row = label!("{name}  {value}");
                    self.text(Small, &row, u, y, ink);
                    u += self.width(Small, &row) + 18.;
                }
            }
            // A zero count also represents a withheld count. It must not be
            // reconstructed by counting public spectator rows.
            if let Some(n) = card.map(|v| v.spectators).filter(|n| *n > 0) {
                y += 26.;
                self.text(Small, &label!("{n} watching"), x, y, SUB);
            }
            if h.phase == Phase::Running || h.phase == Phase::Finished {
                y += 30.;
                self.text(Label, &telemetry::elapsed(g), x, y, PAPER);
            }
        }
        if !ui.in_studio() {
            self.opacity(
                start,
                if peek {
                    ui.flow.peek()
                } else {
                    ui.flow.context()
                },
            );
        }
    }

    fn badge(&mut self, text: &str, x: f32, y: f32, ordinal: usize) {
        self.rect(
            [x - 5., y - 9., self.width(Small, text) + 10., 18.],
            4.,
            theme::BADGES[ordinal],
        );
        let halo = self.halo;
        self.halo = false;
        self.text(Small, text, x, y, DARK);
        self.halo = halo;
    }

    fn summary(&mut self, g: &Game, ui: &Interface, x: f32, y: f32, width: f32) {
        let s = g.motion.cadence.hud;
        self.scrim([x - 18., y - 22., width + 34., 103.]);
        let at = x + 52. + self.width(Body, "00:00.000");
        self.text(Body, "Last", x, y, SUB);
        self.right(Body, &clock(s.elapsed_ns, None), at, y, PAPER);
        self.text(Body, "Best", x, y + 26., SUB);
        let best = s.pr_ns.map_or_else(|| label!("—"), |t| clock(t, None));
        self.right(Body, &best, at, y + 26., MINT);
        let mut left = x;
        for (hint, label) in ui.hints.iter().zip(["Restart", "Watch", "Practice"]) {
            let label = label!("{hint}  {label}");
            self.text(Small, &label, left, y + 58., PAPER);
            left += self.width(Small, &label) + 21.;
        }
    }

    pub(super) fn finish(&mut self, g: &Game, ui: &Interface) {
        let x = self.size[0] * 0.5;
        let mut y = self.size[1] * 0.254;
        if ui.flow.surface() != Surface::Finish {
            if ui.in_studio() {
                self.center(Label, "Finish", x, y, SUB);
            }
            return;
        }
        let s = g.motion.cadence.hud;
        let (heading, ink) = match ui.flow.result() {
            ResultKind::Practice => {
                self.center(Body, "PRACTICE  ·  UNRANKED", x, y + 27., theme::AMBER);
                return;
            }
            ResultKind::World => ("WORLD RECORD", theme::GOLD),
            ResultKind::Personal => (crate::render::hud::PR_HEADING, MINT),
            ResultKind::First => ("FIRST COMPLETION", MINT),
            ResultKind::Finish => ("FINISH", PAPER),
        };
        self.center(Label, heading, x, y, ink);
        y += 39.;
        self.center(Speed, &clock(s.elapsed_ns, None), x, y, PAPER);
        let comparison = s.comparison.filter(|c| c.gate == Gate::Finish);
        if let Some(c) = comparison {
            let mut deltas = [None; 2];
            for (i, (tag, base)) in [("PR", c.personal), ("WR", c.world)]
                .into_iter()
                .enumerate()
            {
                if let Some(d) = base {
                    let text = label!("{tag}  {}", delta(d.millis, true));
                    let width = self.width(Body, &text);
                    deltas[i] = Some((text, delta_color(d.millis, i == 1), width));
                }
            }
            let gap = if deltas.iter().all(Option::is_some) {
                26.
            } else {
                0.
            };
            let width = deltas.iter().flatten().map(|r| r.2).sum::<f32>() + gap;
            if width > 0. {
                y += 34.;
                let mut u = x - width * 0.5;
                for (text, ink, w) in deltas.into_iter().flatten() {
                    self.text(Body, &text, u, y, ink);
                    u += w + gap;
                }
            }
            if let Some(card) = g.context().filter(|c| {
                c.track == s.track
                    && c.style == g.view.player.style
                    && c.finish.is_some()
                    && c.pb_ns == s.pr_ns
                    && c.wr_ns == s.wr_ns
            }) && let Some((pos, total)) = card.rank
            {
                y += 26.;
                let mut rank = label!("#{pos} / {total}");
                if let Some(up) = card.rank_gain.filter(|n| *n > 0) {
                    let _ = write!(rank, "    ↑{up}");
                }
                self.center(Body, &rank, x, y, MINT);
            }
        }
        let stats = match g.mode() {
            Mode::Bhop => label!(
                "{} jumps  ·  {:.1}% sync  ·  {} strafes",
                s.jumps,
                f32::from(s.sync) * 0.01,
                s.strafes
            ),
            Mode::Surf => comparison.map_or_else(
                || label!(""),
                |c| label!("{:.0} u/s at finish", f64::from(c.speed) * 0.01),
            ),
        };
        self.center(Small, &stats, x, y + 25., SUB);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rules_are_mode_and_style_specific() {
        for style in Style::ALL {
            let r = rules(Mode::Bhop, style, true, 10_000_000, 999999.);
            assert_eq!(
                r.as_str(),
                if style == Style::Scroll {
                    "100t  ·  Scroll"
                } else {
                    "100t  ·  Auto"
                }
            );
        }
        assert_eq!(
            rules(Mode::Surf, Style::Normal, true, 15_000_000, 3500.).as_str(),
            "66.7t  ·  3500 max"
        );
    }
}
