use super::*;
use carve_net::Standing;

impl Canvas<'_> {
    pub(super) fn standings(&mut self, g: &Game, ui: &Interface) {
        let start = self.data.len();
        let scores = g.scores();
        let server = g.server_info();
        let s = g.view.hud;
        let h = self.size[1];
        let width = (self.size[0] * 0.275 - 24.).min(456.);
        let right = self.size[0] * 0.975;
        let x = right - width;
        let y = h * 0.05;
        let n = scores
            .map_or(1, |b| b.slots.iter().flatten().count())
            .max(1);
        let row = ((h * 0.73 - 104.) / n as f32).clamp(14., 25.);
        let height = 97. + row * n as f32;
        self.scrim([x - 21., y - 24., width + 42., height + 36.]);
        let room = g
            .hub()
            .into_iter()
            .flat_map(|h| h.worlds.iter())
            .chain(
                g.personal()
                    .into_iter()
                    .flat_map(|p| p.private_worlds.iter()),
            )
            .find(|row| row.epoch != 0 && row.epoch == g.view.world_epoch);
        let title = room.map_or_else(
            || server.map_or("Local session", |info| info.name.as_str()),
            |w| w.label.as_str(),
        );
        self.text(Label, self.fit(Label, title, width - 102.), x, y, PAPER);
        if let Some(room) = room {
            self.right(
                Body,
                &label!("{} / {}", room.players, room.capacity),
                right,
                y,
                SUB,
            );
        } else if let Some(server) = server {
            let count = scores.map_or(server.players, |b| b.total);
            self.right(
                Body,
                &label!("{count} / {}", server.capacity),
                right,
                y,
                SUB,
            );
        }
        let full = width >= 360.;
        let run = if full { right - 53. } else { right };
        let style = run - 157.;
        let names = if full {
            style - x - 12.
        } else {
            run - x - 100.
        };
        self.text(Small, "RUNNER", x, y + 27., SUB);
        self.right(Small, "RUN", run, y + 27., SUB);
        if full {
            self.text(Small, "STYLE", style, y + 27., SUB);
            if scores.is_some() || server.is_some() {
                self.right(Small, "PING", right, y + 27., SUB);
            }
        }
        let body = if row >= 22. { Body } else { Small };
        let top = y + 42.;
        if let Some(board) = scores {
            for (j, (index, p)) in board
                .slots
                .iter()
                .enumerate()
                .filter_map(|(i, p)| Some((i, p.as_ref()?)))
                .enumerate()
            {
                let mid = top + (j as f32 + 0.5) * row;
                let me = board.viewer as usize == index;
                let current;
                let p = if me {
                    current =
                        Standing::from_hud(p.session, p.name, g.view.player.style, s, p.ping_ms);
                    &current
                } else {
                    p
                };
                let name = label!("#{}  {}", p.session, p.name);
                self.text(
                    body,
                    self.fit(body, &name, names),
                    x,
                    mid,
                    if me { MINT } else { PAPER },
                );
                let (status, color) = run_status(p);
                self.right(body, &status, run, mid, color);
                if full {
                    self.text(
                        Small,
                        self.fit(Small, p.style.label(), 62.),
                        style,
                        mid,
                        SUB,
                    );
                    if let Some(ms) = p.ping_ms {
                        self.right(Small, &label!("{ms}"), right, mid, SUB);
                    }
                }
            }
        } else if server.is_none() {
            let mid = top + row * 0.5;
            self.text(Body, "You", x, mid, MINT);
            if full {
                self.text(Small, g.view.player.style.label(), style, mid, SUB);
            }
            let time = telemetry::clock(
                s.elapsed_ns,
                (s.phase == Phase::Running).then_some(ui.options.timer_step_ms),
            );
            let (text, ink) = match s.phase {
                Phase::Running | Phase::Finished => (time.as_str(), PAPER),
                Phase::Idle => ("Free run", SUB),
                Phase::Practice => ("Practice", SAND),
                Phase::Ready => ("Ready", MINT),
                Phase::Invalid => ("Invalid", RED),
            };
            self.right(Body, text, run, mid, ink);
        } else {
            self.text(Body, "Waiting for server…", x, top + row * 0.5, SUB);
        }
        let bottom = top + row * n as f32 + 19.;
        let stats = match g.mode() {
            carve_sim::Mode::Bhop => label!(
                "{} jumps   ·   {:.1}% sync   ·   {} strafes",
                s.jumps,
                f32::from(s.sync) * 0.01,
                s.strafes
            ),
            carve_sim::Mode::Surf => {
                let mut line = label!("Stage {}/{}", s.stage.max(1), s.stages.max(1));
                if let Some(speed) = ui.flow.launch_speed() {
                    let _ = write!(line, "   ·   Start {speed}");
                }
                let _ = write!(line, "   ·   {} u/s", g.motion.vh);
                line
            }
        };
        self.right(Small, self.fit(Small, &stats, width), right, bottom, SUB);
        if let Some(b) = scores.filter(|b| b.pages() > 1) {
            self.right(
                Small,
                &label!("PgUp / PgDn   {} / {}", b.page() + 1, b.pages()),
                right,
                bottom + 23.,
                SUB,
            );
        }
        if g.hub().is_some() {
            self.text(Small, "Esc   Channels", x, bottom + 23., MINT);
        }
        self.opacity(start, ui.flow.peek());
    }
}

pub(super) fn run_status(row: &Standing) -> (ArrayString<256>, Color) {
    if row.spectating {
        return (label!("Watching"), SUB);
    }
    match row.phase {
        Phase::Idle => (label!("Free run"), SUB),
        Phase::Ready => (label!("Ready"), MINT),
        Phase::Invalid => (label!("Invalid"), RED),
        Phase::Practice => (label!("Practice"), SAND),
        Phase::Running | Phase::Finished => (
            telemetry::clock(
                u64::from(row.elapsed_ms) * 1_000_000,
                (row.phase == Phase::Running).then_some(50),
            ),
            if row.phase == Phase::Finished {
                MINT
            } else {
                PAPER
            },
        ),
    }
}
