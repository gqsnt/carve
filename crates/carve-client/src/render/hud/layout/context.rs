use super::telemetry::{clock, delta, delta_color};
use super::*;
use carve_sim::{Mode, game::TimerTone};

impl Canvas<'_> {
    pub(super) fn card(&mut self, g: &Game, ui: &Interface) {
        let opacity = if ui.studio.active {
            1.
        } else {
            ui.flow.context()
        };
        if opacity <= 0. {
            return;
        }
        let Some(card) = g.context() else { return };
        let start = self.data.len();
        let x = self.anchor(ui, 0.025);
        let mut y = self.size[1] * 0.05;
        let width = (ui.options.safe_zone.width(self.size) * 0.43).min(360.);
        let stage = card.stage > 0 && (card.stage_wr_ns.is_some() || card.stage_pb_ns.is_some());
        let optional = [
            card.wr_ns.is_some(),
            card.pb_ns.is_some(),
            stage,
            card.spectators > 0,
        ];
        let rows = 2 + optional.into_iter().filter(|b| *b).count();
        self.scrim([x - 21., y - 24., width, 24. * (rows + 1) as f32]);

        let tier = card.tier.map_or_else(|| label!(""), |t| label!("T{t}"));
        let name = self.fit(Label, &card.map, width - 45. - self.width(Small, &tier));
        self.text(Label, name, x, y, PAPER);
        self.text(Small, &tier, x + self.width(Label, name) + 11., y, SUB);

        let course = if g.view.hud.single_stage {
            label!("STAGE {}", card.stage)
        } else if card.track == 0 {
            label!("MAIN")
        } else {
            label!("BONUS {}", card.track)
        };
        let mut style = label!("{}", card.style.label());
        style.make_ascii_uppercase();
        let rate = 1_000_000_000. / f64::from(card.interval_ns);
        let tick = if rate.fract() == 0. {
            label!("{rate:.0}")
        } else {
            label!("{rate:.1}")
        };
        let rules = label!(
            "{course}  ·  {style}  ·  {tick}t  ·  {:.0} max",
            card.max_velocity
        );
        y += 24.;
        self.text(Small, self.fit(Small, &rules, width - 30.), x, y, SUB);
        let at = x + 36. + self.width(Body, "00:00.000");
        if let Some(wr) = card.wr_ns {
            y += 24.;
            self.text(Small, "WR", x, y, theme::GOLD);
            self.right(Body, &clock(wr, None), at, y, PAPER);
            if let Some(holder) = card.holder {
                self.text(
                    Body,
                    self.fit(Body, &holder, (x + width - at - 45.).min(161.)),
                    at + 16.,
                    y,
                    theme::SKY,
                );
            }
        }
        if let Some(pb) = card.pb_ns {
            y += 24.;
            self.text(Small, "PB", x, y, MINT);
            self.right(Body, &clock(pb, None), at, y, PAPER);
            if let Some((pos, total)) = card.rank {
                let rank = label!("#{pos}/{total}");
                if pos <= 10 {
                    self.badge(&rank, at + 16., y, usize::from(pos > 1));
                } else {
                    self.text(Small, &rank, at + 16., y, SUB);
                }
            }
        }
        if stage {
            y += 24.;
            self.text(Small, &label!("S{}", card.stage), x, y, SUB);
            let mut u = x + 37.;
            for (name, time, ink) in [
                ("WRCP", card.stage_wr_ns, theme::GOLD),
                ("PB", card.stage_pb_ns, MINT),
            ] {
                if let Some(ns) = time {
                    self.text(Small, name, u, y, ink);
                    u += self.width(Small, name) + 7. + self.width(Small, "00:00.000");
                    self.right(Small, &clock(ns, None), u, y, PAPER);
                    u += 14.;
                }
            }
        }
        if card.spectators > 0 {
            self.text(
                Small,
                &label!("{} watching", card.spectators),
                x,
                y + 24.,
                SUB,
            );
        }
        self.opacity(start, opacity);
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

    pub(super) fn finish(&mut self, g: &Game, ui: &Interface) {
        let s = g.view.hud;
        let x = self.size[0] * 0.5;
        let mut y = self.size[1] * 0.31;
        if s.phase != Phase::Finished {
            if ui.studio.active {
                self.center(Label, "Finish", x, y, SUB);
            }
            return;
        }
        self.center(Time, &clock(s.elapsed_ns, None), x, y, PAPER);
        let card = g.context().unwrap_or_default();
        let comparison = s.comparison.filter(|c| c.gate == Gate::Finish);
        let pb = matches!(
            card.finish,
            Some(TimerTone::PersonalBest | TimerTone::GroupUp | TimerTone::WorldRecord)
        );
        let wr = card.finish == Some(TimerTone::WorldRecord);
        let mut rows = [None; 2];
        for (i, (tag, new, base, fresh)) in [
            (
                "PB",
                "NEW PB",
                comparison.and_then(|c| c.personal),
                pb && !wr,
            ),
            ("WR", "NEW WR", comparison.and_then(|c| c.world), wr),
        ]
        .into_iter()
        .enumerate()
        {
            if base.is_none() && !fresh {
                continue;
            }
            let role = if fresh { new } else { tag };
            let text = base.map_or_else(|| label!(""), |d| delta(d.millis, true));
            let ink = if i == 1 { theme::GOLD } else { MINT };
            let color = base.map_or(SUB, |d| delta_color(d.millis, false));
            let width = self.width(Body, role)
                + if text.is_empty() {
                    0.
                } else {
                    7. + self.width(Body, &text)
                };
            rows[i] = Some((role, ink, text, color, width));
        }
        let gap = if rows.iter().all(Option::is_some) {
            26.
        } else {
            0.
        };
        let width = rows.iter().flatten().map(|r| r.4).sum::<f32>() + gap;
        if width > 0. {
            y += 28.;
            let mut u = x - width * 0.5;
            for (i, (role, ink, text, color, w)) in rows.into_iter().flatten().enumerate() {
                if i != 0 {
                    self.center(Body, "·", u - gap * 0.5, y, SUB);
                }
                self.text(Body, role, u, y, ink);
                self.right(Body, &text, u + w, y, color);
                u += w + gap;
            }
        }
        if let Some((pos, total)) = card.rank {
            y += 24.;
            let rank = label!("#{pos}/{total}");
            let gain = card.rank_gain.unwrap_or_default();
            let change = if gain > 0 {
                label!("↑{gain}")
            } else {
                label!("")
            };
            let left = x - (self.width(Body, &rank) + self.width(Body, &change)) / 2.;
            self.text(Body, &rank, left, y, PAPER);
            self.text(Body, &change, left + self.width(Body, &rank) + 8., y, MINT);
        }
        match g.mode() {
            Mode::Bhop => {
                let stats = label!(
                    "{} jumps  ·  {:.1}% sync  ·  {} strafes",
                    s.jumps,
                    f32::from(s.sync) * 0.01,
                    s.strafes
                );
                self.center(Small, &stats, x, y + 23., SUB);
            }
            Mode::Surf => {
                if let Some(c) = comparison {
                    self.center(
                        Small,
                        &label!("{:.0} at finish", f64::from(c.speed) * 0.01),
                        x,
                        y + 23.,
                        SUB,
                    );
                }
            }
        }
    }
}
