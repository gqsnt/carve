use super::*;
use carve_net::{ServerInfo, Standing};
use carve_sim::Mode;

impl Canvas<'_> {
    pub(super) fn standings(&mut self, g: &Game, server: &ServerInfo) {
        let [w, h] = self.size;
        let scores = g.scores();
        let n = scores.map_or(0, |t| t.slots.iter().flatten().count());
        let cols = if n > 12 || (h < 650. && n > 8) { 2 } else { 1 };
        let count = n.max(1).div_ceil(cols);
        let width = (if cols == 2 { 1260. } else { 750.0_f32 }).min(w - 38.);
        let cw = (width - 22.) / cols as f32;
        let compact = h < 570.;
        let header = if compact { 65. } else { 84. };
        let footer = if h < 475. {
            0.
        } else if compact {
            55.
        } else {
            80.
        };
        let row = ((h - 30. - header - footer - 40.) / count as f32).clamp(15., 43.);
        let height = header + footer + 40. + row * count as f32;
        let x = (w - width) * 0.5;
        let y = (h - height) * 0.5;
        let (mode, accent) = match server.mode {
            Mode::Surf => ("SURF", MINT),
            Mode::Bhop => ("BHOP", SAND),
        };

        self.rect([0., 0., w, h], 0., [4, 10, 19, 102]);
        self.plate([x, y, width, height]);
        self.mark(x + 34., y + header * 0.5);
        let title = self.fit(Label, &server.name, width - 230.);
        self.text(Label, title, x + 58., y + header * 0.5 - 11., PAPER);
        let map = self.fit(Small, &server.map, width - 345.);
        self.text(
            Small,
            &label!("{mode}  {}T     /     {map}", server.physics.rate.label()),
            x + 59.,
            y + header * 0.5 + 14.,
            accent,
        );
        self.right(
            Label,
            &label!(
                "{} / {}",
                scores.map_or(server.players, |s| s.total),
                server.capacity
            ),
            x + width - 26.,
            y + header * 0.5 - 9.,
            PAPER,
        );
        let page = scores
            .filter(|s| s.pages() > 1)
            .map(|s| label!("PGUP / PGDN    {} / {}", s.page() + 1, s.pages()));
        self.right(
            Small,
            page.as_ref().map_or("WORLD PLAYERS", |p| p.as_str()),
            x + width - 26.,
            y + header * 0.5 + 12.,
            SUB,
        );

        let top = y + header;
        self.rect([x + 22., top, width - 44., 1.], 0., LINE);
        let mut entries = scores
            .into_iter()
            .flat_map(|t| t.slots.iter().enumerate())
            .filter_map(|(i, r)| r.as_ref().map(|r| (i, r)));
        if scores.is_none() {
            self.center(Body, "Waiting for server…", w * 0.5, top + 36., SUB);
        }
        if cols == 2 {
            self.rect(
                [x + width * 0.5, top + 14., 1., count as f32 * row + 16.],
                0.,
                LINE,
            );
        }
        let body = if row >= 24. { Body } else { Small };
        for col in 0..cols {
            let l = x + 11. + cw * col as f32;
            let right = l + cw - 20.;
            let run = right - 63.;
            let course = run - 157.;
            let style = if cw > 520. { course - 106. } else { run - 188. };
            let names = if cw > 390. {
                style - l - 37.
            } else {
                run - l - 124.
            };
            if n > 0 {
                let t = top + 20.;
                self.text(Small, "RUNNER", l + 20., t, SUB);
                if cw > 390. {
                    self.text(Small, "STYLE", style, t, SUB);
                }
                if cw > 520. {
                    self.text(Small, "COURSE", course, t, SUB);
                }
                self.right(Small, "RUN", run, t, SUB);
                self.right(Small, "PING", right, t, SUB);
            }
            for j in 0..count {
                let Some((i, p)) = entries.next() else { break };
                let mid = top + 36. + (0.5 + j as f32) * row;
                let me = scores.is_some_and(|s| s.viewer as usize == i);
                // Keep our own time and style at movement snapshot frequency.
                let current;
                let p = if me {
                    current = Standing::from_hud(
                        p.session,
                        p.name,
                        g.view.player.style,
                        g.view.hud,
                        p.ping_ms,
                    );
                    &current
                } else {
                    p
                };
                let name = if me {
                    self.rect(
                        [l + 5., mid - row * 0.5 + 1., cw - 10., row - 2.],
                        4.,
                        [accent[0], accent[1], accent[2], 28],
                    );
                    self.rect([l + 6., mid - row * 0.5 + 3., 3., row - 6.], 1.5, accent);
                    accent
                } else {
                    if j % 2 == 0 {
                        self.rect(
                            [l + 5., mid - row * 0.5 + 1., cw - 10., row - 2.],
                            4.,
                            [199, 220, 237, 8],
                        );
                    }
                    PAPER
                };
                let label = label!("#{}  {}", p.session, p.name);
                let limit = names.max(35.);
                let fitted = self.fit(body, &label, limit);
                if fitted.len() == label.len() {
                    self.text(body, &label, l + 20., mid, name);
                } else {
                    let short = self.fit(body, &label, limit - self.width(body, "…"));
                    self.text(body, &label!("{short}…"), l + 20., mid, name);
                }
                if cw > 390. {
                    self.text(body, p.style.label(), style, mid, SUB);
                }
                if cw > 520. {
                    let route = if p.track > 0 {
                        label!("B{}", p.track)
                    } else if p.single_stage || p.stage > 1 {
                        label!("S{}", p.stage)
                    } else {
                        label!("Main")
                    };
                    self.text(body, &route, course, mid, SUB);
                }
                let (status, color) = run_status(p);
                self.right(body, &status, run, mid, color);
                let ping = p.ping_ms.map_or_else(|| label!("—"), |ms| label!("{ms}"));
                self.right(body, &ping, right, mid, SUB);
            }
        }
        if footer == 0. {
            return;
        }
        let y = y + height - footer + 3.;
        self.rect([x + 22., y, width - 44., 1.], 0., LINE);
        let s = g.view.hud;
        let bottom = y + footer * 0.5;
        for (i, (tag, time)) in [("WR", s.wr_ns), ("PR", s.pr_ns)].into_iter().enumerate() {
            let left = x + 27. + i as f32 * (width * 0.24);
            self.text(Small, tag, left, bottom, if i == 0 { MINT } else { SAND });
            let value = time.map_or_else(|| label!("—"), |t| label!("{}", DurationText(t)));
            self.text(Label, &value, left + 36., bottom, PAPER);
        }
        let stats = if width >= 690. {
            label!(
                "{} jumps     {} strafes     {:.1}% sync",
                s.jumps,
                s.strafes,
                f32::from(s.sync) / 100.
            )
        } else {
            label!(
                "{} jumps     {:.1}% sync",
                s.jumps,
                f32::from(s.sync) / 100.
            )
        };
        self.right(Body, &stats, x + width - 28., bottom, SUB);
    }
}

fn run_status(row: &Standing) -> (ArrayString<256>, Color) {
    if row.spectating {
        return (label!("Watching"), SUB);
    }
    match row.phase {
        Phase::Idle => (label!("Free run"), SUB),
        Phase::Ready => (label!("Ready"), MINT),
        Phase::Invalid => (label!("Invalid"), RED),
        Phase::Practice => (label!("Practice"), SAND),
        Phase::Running | Phase::Finished => (
            label!("{}", DurationText(u64::from(row.elapsed_ms) * 1_000_000)),
            if row.phase == Phase::Finished {
                MINT
            } else {
                PAPER
            },
        ),
    }
}
