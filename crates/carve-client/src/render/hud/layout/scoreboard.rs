use super::super::{course_name, plural};
use super::*;
use carve_net::Standing;

/// Frozen with the submitted frame, so a partially received page cannot
/// change the meaning of the pointer while TAB is held.
#[derive(Clone, Copy, Default)]
pub(crate) struct Scores {
    top: f32,
    row: f32,
    end: f32,
    epoch: u32,
    targets: [Option<carve_net::SessionId>; carve_net::SCORE_PAGE],
}
impl Scores {
    pub(crate) fn new(
        size: [f32; 2],
        board: Option<&carve_net::Scoreboard>,
        focus: Option<carve_net::SessionId>,
    ) -> Self {
        let n = board.map_or(1, |b| b.slots.iter().flatten().count()).max(1) as f32;
        let row = ((size[1] * 0.83 - 162.) / n).clamp(14., 39.);
        let width = (size[0] * 0.68).clamp(655., 800.).min(size[0] - 18.);
        let mut layout = Self {
            top: (size[1] - n * row - 162.) / 2. + 105.,
            row,
            end: (size[0] + width) / 2. - 24.,
            ..Default::default()
        };
        if let Some(b) = board {
            layout.epoch = b.world_epoch;
            for (j, (index, runner)) in b
                .slots
                .iter()
                .enumerate()
                .filter_map(|(i, r)| Some((i, r.as_ref()?)))
                .enumerate()
            {
                if index != b.viewer as usize && !runner.spectating && Some(runner.session) != focus
                {
                    layout.targets[j] = Some(runner.session);
                }
            }
        }
        layout
    }
    pub(crate) fn hit(&self, [x, y]: [f32; 2], epoch: u32) -> Option<carve_net::SessionId> {
        if self.epoch != epoch
            || self.row == 0.
            || y < self.top
            || !(self.end - 59. ..self.end + 3.).contains(&x)
        {
            return None;
        }
        self.targets
            .get(((y - self.top) / self.row) as usize)
            .copied()
            .flatten()
    }
}
impl Canvas<'_> {
    pub(super) fn standings(&mut self, g: &Game, ui: &Interface) {
        self.halo = false;
        let b = g.scores();
        let layout = Scores::new(self.size, b, g.view.focus);
        let Scores { top, row, end, .. } = layout;
        let x = self.size[0] - end;
        let w = end - x;
        let y = top - 105.;
        let n = b.map_or(1, |s| s.slots.iter().flatten().count()).max(1);
        let bottom = top + n as f32 * row;
        self.modal([x - 24., y, w + 48., bottom - y + 57.]);
        let s = g.motion.cadence.hud;
        let dest = g
            .hub()
            .into_iter()
            .flat_map(|h| h.worlds.iter())
            .find(|r| r.epoch != 0 && r.epoch == g.view.world_epoch);
        let channel = if g
            .status()
            .is_some_and(|s| s.place == carve_net::browse::Place::Solo)
        {
            "Solo Room"
        } else {
            dest.map_or_else(
                || g.server_info().map_or("Local", |s| s.name.as_str()),
                |d| d.label.as_str(),
            )
        };
        let title = label!("{channel}   ·   {}", g.arena.name);
        self.text(Label, self.fit(Label, &title, w - 140.), x, y + 25., PAPER);
        let count = b.map_or_else(|| g.server_info().map_or(1, |s| s.players), |b| b.total);
        self.right(Body, &label!("{count} online"), end, y + 25., MINT);
        let ctx = g.context();
        let tier = ctx
            .and_then(|c| c.tier)
            .or_else(|| dest.and_then(|r| r.tier));
        let mut meta = tier.map_or_else(|| label!("—"), |t| label!("T{t}"));
        if s.stages > 1 {
            let _ = write!(meta, "  ·  {} stages", s.stages);
        } else {
            let _ = write!(meta, "  ·  Linear");
        }
        self.text(Body, &meta, x, y + 55., SUB);
        let stamp = |t: Option<u64>| t.map_or_else(|| label!("—"), |v| telemetry::clock(v, None));
        let mut pr = label!("PR   {}", stamp(s.pr_ns));
        if let Some((rank, _)) = ctx.filter(|c| c.pb_ns == s.pr_ns).and_then(|c| c.rank) {
            let _ = write!(pr, "  (#{rank})");
        }
        self.right(Body, &pr, end, y + 55., MINT);
        self.text(
            Body,
            &label!("WR   {}", stamp(s.wr_ns)),
            x + w * 0.39,
            y + 55.,
            theme::GOLD,
        );
        self.rect([x, y + 72., w, 1.], 0., LINE);
        let stage = x + w * 0.30;
        let style = x + w * 0.42;
        let run = x + w * 0.58;
        let ping = end - 95.;
        for (t, tx) in [
            ("RUNNER", x),
            ("STAGE", stage),
            ("STYLE", style),
            ("STATUS / TIME", run),
        ] {
            self.text(Small, t, tx, y + 91., SUB);
        }
        self.right(Small, "PING (ms)", ping, y + 91., SUB);
        let face = if row >= 22. { Body } else { Small };
        if let Some(board) = b {
            for (j, (i, r)) in board
                .slots
                .iter()
                .enumerate()
                .filter_map(|(i, p)| Some((i, p.as_ref()?)))
                .enumerate()
            {
                let mid = top + (j as f32 + 0.5) * row;
                let me = board.viewer as usize == i;
                let current;
                let p = if me {
                    current = if g.view.focus.is_some() {
                        // The live camera shows the target's HUD. Keep the
                        // viewer's own track and style on their row.
                        Standing {
                            spectating: true,
                            ..*r
                        }
                    } else {
                        Standing::from_hud(r.session, r.name, g.view.player.style, s, r.ping_ms)
                    };
                    self.rect(
                        [x - 9., mid - row / 2., w + 17., row],
                        4.,
                        [18, 63, 69, 235],
                    );
                    &current
                } else {
                    r
                };
                self.text(
                    face,
                    self.fit(face, &p.name, stage - x - 10.),
                    x,
                    mid,
                    if me { MINT } else { PAPER },
                );
                self.text(face, &course_name(p.track, p.stage), stage, mid, SUB);
                self.text(
                    face,
                    self.fit(face, p.style.label(), run - style - 6.),
                    style,
                    mid,
                    SUB,
                );
                let (mut text, color) = run_status(p);
                if me && !p.spectating && p.phase == Phase::Running {
                    text = telemetry::elapsed(g);
                }
                self.text(
                    face,
                    self.fit(face, &text, ping - run - 40.),
                    run,
                    mid,
                    color,
                );
                if let Some(ms) = p.ping_ms {
                    self.right(Small, &label!("{ms}"), ping, mid, SUB);
                }
                if !me && !p.spectating && g.view.focus == Some(p.session) {
                    self.right(Small, "Watching", end, mid, MINT);
                } else if layout.targets[j].is_some() {
                    self.rect(
                        [
                            end - 58.,
                            mid - (row - 2.).min(28.) / 2.,
                            58.,
                            (row - 2.).min(28.),
                        ],
                        4.,
                        theme::SURFACE_HI,
                    );
                    self.center(
                        Small,
                        "Spec",
                        end - 29.,
                        mid,
                        if g.controls.score_pointer { MINT } else { SUB },
                    );
                }
            }
        } else if g.server_info().is_none() {
            let mid = top + row / 2.;
            self.text(Body, "You", x, mid, MINT);
            self.text(
                Body,
                &course_name(s.track, s.display_stage(s.stage)),
                stage,
                mid,
                SUB,
            );
            self.text(Body, g.view.player.style.label(), style, mid, SUB);
            let p = Standing::from_hud(
                carve_net::SessionId(1),
                Default::default(),
                g.view.player.style,
                s,
                None,
            );
            let (text, ink) = run_status(&p);
            self.text(Body, &text, run, mid, ink);
        } else {
            self.text(Body, "Waiting for server…", x, top + row / 2., SUB);
        }
        self.rect([x, bottom + 1., w, 1.], 0., LINE);
        let stats = match g.mode() {
            carve_sim::Mode::Bhop => label!(
                "{} jump{}   ·   {:.1}% sync   ·   {} strafe{}",
                s.jumps,
                plural(s.jumps),
                f32::from(s.sync) * 0.01,
                s.strafes,
                plural(s.strafes)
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
        self.text(Small, &stats, x, bottom + 17., PAPER);
        self.text(
            Small,
            "Hold TAB  ·  Right-click to select runner",
            x,
            bottom + 38.,
            SUB,
        );
        if let Some(b) = b.filter(|b| b.pages() > 1) {
            self.right(
                Small,
                &label!("PgUp / PgDn   {} / {}", b.page() + 1, b.pages()),
                end,
                bottom + 28.,
                SUB,
            );
        }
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
                (row.phase == Phase::Running).then_some(crate::config::HUD_CADENCE_MS),
            ),
            if row.phase == Phase::Finished {
                MINT
            } else {
                PAPER
            },
        ),
    }
}

#[test]
fn spec_uses_submitted_session_and_excludes_viewer_and_watchers() {
    use crate::input::{Controls, Key};
    use carve_net::{Scoreboard, SessionId};
    use winit::keyboard::KeyCode;
    let mut b = Scoreboard {
        total: 3,
        world_epoch: 4,
        viewer: 0,
        ..Default::default()
    };
    for (i, p) in b.slots[..3].iter_mut().enumerate() {
        *p = Some(Standing {
            session: SessionId(i as u32 + 10),
            spectating: i == 2,
            ..Standing::from_hud(
                SessionId(0),
                Default::default(),
                carve_sim::Style::Normal,
                Default::default(),
                None,
            )
        });
    }
    let board = Scores::new([1500., 900.], Some(&b), None);
    let watching = Scores::new([1500., 900.], Some(&b), Some(SessionId(11)));
    b.slots.swap(1, 2);
    let point = |i: f32| [board.end - 25., board.top + board.row * (i + 0.5)];
    assert_eq!(board.hit(point(0.), 4), None);
    assert_eq!(board.hit(point(1.), 4), Some(SessionId(11)));
    assert_eq!(watching.hit(point(1.), 4), None);
    assert_eq!(board.hit(point(2.), 4), None);
    assert_eq!(board.hit(point(1.), 5), None);
    let mut controls = Controls::default();
    let tab = Key::code(KeyCode::Tab);
    controls.key(tab, true);
    assert!(controls.scores);
    controls.score_pointer = true;
    controls.key(tab, false);
    assert!(!controls.score_pointer && !controls.scores);
}
