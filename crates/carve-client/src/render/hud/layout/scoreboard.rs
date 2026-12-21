use super::super::course_name;
use super::*;
use carve_net::{SCORE_PAGE, Scoreboard, SessionId, Standing};
use carve_sim::Style;

mod cards;
const HEAD: f32 = 69.;
const FOOT: f32 = 64.;
const FOOT_COMPACT: f32 = 38.;
const SPEC: f32 = 47.;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScoreAction {
    Spec(SessionId),
    Follow,
    Vote {
        election_id: u32,
        extend: bool,
        choice: u8,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Turn {
    Local(usize),
    Wire(bool),
}

/// Positions and identities are frozen together until the next submission.
/// Never splice a row or a click from a different network page into this one.
#[derive(Clone, Copy, Default)]
pub(crate) struct Scores {
    top: f32,
    row: f32,
    end: f32,
    width: f32,
    epoch: u32,
    wire: u8,
    wire_pages: u8,
    page: usize,
    pages: usize,
    sub: usize,
    subpages: usize,
    skip: usize,
    count: usize,
    foot: f32,
    targets: [Option<SessionId>; SCORE_PAGE],
    cards_epoch: u32,
    cards: cards::CardHits,
}

impl Scores {
    pub(crate) fn for_game(size: [f32; 2], g: &Game, ui: &Interface) -> Self {
        let mut s = Self::new(
            size,
            g.scores(),
            g.view.focus,
            g.view.hud.watching.is_some(),
            g.controls.score_page,
        );
        s.cards_epoch = g.view.world_epoch;
        s.cards = cards::card_hits(size, g, ui);
        s
    }

    fn new(
        [w, h]: [f32; 2],
        board: Option<&Scoreboard>,
        focus: Option<SessionId>,
        watching: bool,
        sub: usize,
    ) -> Self {
        let n = board.map_or(1, |b| b.slots.iter().flatten().count()).max(1);
        let width = (w * 0.31).clamp(370., 460.).min(w * 0.37);
        let y = h * 0.03;
        let bottom = if watching { h - 104. } else { h };
        let total = board.map_or(n, |b| usize::from(b.total).max(n));
        let foot = if watching || total > SCORE_PAGE {
            FOOT
        } else {
            FOOT_COMPACT
        };
        let space = (h * 0.74).min(bottom - y) - HEAD - foot;
        let capacity = ((space / 24.).floor() as usize).clamp(1, SCORE_PAGE);
        let subpages = n.div_ceil(capacity);
        let foot = if watching || subpages > 1 || total > capacity {
            FOOT
        } else {
            foot
        };
        let space = (h * 0.74).min(bottom - y) - HEAD - foot;
        let capacity = ((space / 24.).floor() as usize).clamp(1, SCORE_PAGE);
        let subpages = n.div_ceil(capacity);
        let sub = sub.min(subpages - 1);
        let skip = sub * capacity;
        let count = (n - skip).min(capacity);
        let row = (space / count as f32).clamp(22., 31.);
        let mut layout = Self {
            top: y + HEAD,
            row,
            end: w * 0.979 - 12.,
            width,
            sub,
            subpages,
            skip,
            count,
            foot,
            ..Default::default()
        };
        if let Some(b) = board {
            layout.epoch = b.world_epoch;
            layout.wire = b.page();
            layout.wire_pages = b.pages();
            let per = SCORE_PAGE.div_ceil(capacity);
            let total = usize::from(b.total).max(1);
            let full = (total - 1) / SCORE_PAGE;
            layout.page = usize::from(b.page()) * per + sub;
            layout.pages = full * per + (total - full * SCORE_PAGE).div_ceil(capacity);
            for (j, (index, runner)) in b
                .slots
                .iter()
                .enumerate()
                .filter_map(|(i, r)| Some((i, r.as_ref()?)))
                .skip(skip)
                .take(count)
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

    fn bottom(&self) -> f32 {
        self.top + self.row * self.count as f32
    }

    fn turn(&self, forward: bool) -> Turn {
        match (forward, self.sub) {
            (true, n) if n + 1 < self.subpages => Turn::Local(n + 1),
            (false, n) if n > 0 => Turn::Local(n - 1),
            _ if self.wire_pages > 1 => Turn::Wire(forward),
            (true, _) => Turn::Local(0),
            _ => Turn::Local(self.subpages.saturating_sub(1)),
        }
    }

    pub(crate) fn apply(&self, g: &mut Game, forward: bool) {
        if self.pages <= 1
            || self.epoch != g.view.world_epoch
            || g.scores()
                .is_none_or(|b| b.page() != self.wire || b.world_epoch != self.epoch)
        {
            return;
        }
        g.controls.score_page = match self.turn(forward) {
            Turn::Local(page) => page,
            Turn::Wire(next) => {
                g.turn_scores(next);
                if next { 0 } else { usize::MAX }
            }
        };
    }

    fn buttons(&self) -> [[f32; 4]; 2] {
        let y = self.bottom() + 32.;
        [
            [self.end - 100., y, 48., 24.],
            [self.end - 48., y, 48., 24.],
        ]
    }

    pub(crate) fn page_hit(&self, [x, y]: [f32; 2], epoch: u32) -> Option<bool> {
        (self.pages > 1 && self.epoch == epoch).then_some(())?;
        self.buttons()
            .iter()
            .position(|&[a, b, w, h]| (a..a + w).contains(&x) && (b..b + h).contains(&y))
            .map(|i| i == 1)
    }

    pub(crate) fn action(&self, point: [f32; 2], epoch: u32) -> Option<ScoreAction> {
        if self.cards_epoch == epoch
            && let Some(action) = self.cards.hit(point)
        {
            return Some(action);
        }
        self.hit(point, epoch).map(ScoreAction::Spec)
    }

    pub(crate) fn hit(&self, [x, y]: [f32; 2], epoch: u32) -> Option<SessionId> {
        if self.epoch != epoch
            || self.row == 0.
            || !(self.top..self.bottom()).contains(&y)
            || !(self.end - SPEC..self.end).contains(&x)
        {
            return None;
        }
        self.targets
            .get(((y - self.top) / self.row) as usize)
            .copied()
            .flatten()
    }
}

fn display_row(g: &Game, p: Standing, me: bool) -> Standing {
    if !me {
        return p;
    }
    if g.view.focus.is_some() {
        // The live camera shows the target's HUD. Keep the viewer's own track and style.
        Standing {
            spectating: true,
            ..p
        }
    } else {
        Standing::from_hud(
            p.session,
            p.name,
            g.view.player.style,
            g.motion.cadence.hud,
            p.ping_ms,
        )
    }
}

fn chip(style: Style) -> &'static str {
    match style {
        Style::Normal => "",
        Style::Scroll => "SCR",
        Style::Sideways => "SW",
        Style::HalfSideways => "HSW",
        Style::WOnly => "WO",
        Style::LowGravity => "LG",
    }
}

impl Canvas<'_> {
    pub(super) fn standings(&mut self, g: &Game, ui: &Interface) {
        self.halo = false;
        self.score_cards(g, ui);
        let layout = Scores::for_game(self.size, g, ui);
        let Scores {
            top,
            row,
            end,
            width,
            foot,
            ..
        } = layout;
        let x = end + 24. - width;
        let inner = end - x;
        let y = top - HEAD;
        let bottom = layout.bottom();
        self.modal([x - 12., y, width, bottom - y + foot]);
        let b = g.scores();
        let local = b.is_none() && g.server_info().is_none();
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
        let online = if local {
            label!("Singleplayer")
        } else {
            b.map_or_else(|| label!("…"), |b| label!("{} online", b.total))
        };
        let tw = self.width(Small, &online) + 18.;
        self.rect([end - tw, y + 11., tw, 21.], 5., [19, 55, 62, 255]);
        self.right(Small, &online, end - 9., y + 21.5, MINT);
        self.text(
            Label,
            self.fit(Label, channel, inner - tw - 8.),
            x,
            y + 21.5,
            PAPER,
        );
        self.rect([x - 11., top - 26., width - 2., 26.], 0., DARK);
        let compact = width < 345.;
        let ping = end - if compact { 49. } else { 56. };
        let run = ping - (inner * 0.32).clamp(72., 123.);
        let stage = run - (inner * 0.13).clamp(30., 54.);
        for (t, tx) in [("Runner", x), ("Stage", stage), ("Status", run)] {
            self.text(Small, t, tx, top - 13., SUB);
        }
        self.right(Small, "Ping", ping, top - 13., SUB);
        let s = g.motion.cadence.hud;
        if let Some(board) = b {
            for (j, (i, r)) in board
                .slots
                .iter()
                .enumerate()
                .filter_map(|(i, p)| Some((i, p.as_ref()?)))
                .skip(layout.skip)
                .take(layout.count)
                .enumerate()
            {
                let mid = top + (j as f32 + 0.5) * row;
                let me = board.viewer as usize == i;
                let p = display_row(g, *r, me);
                if me {
                    self.rect(
                        [x - 11., mid - row * 0.5, width - 2., row],
                        0.,
                        [18, 58, 65, 255],
                    );
                } else if j > 0 {
                    self.rect([x, mid - row * 0.5, inner, 1.], 0., theme::alpha(SUB, 20));
                }
                let font = if compact || row < 27. { Small } else { Body };
                let style = chip(p.style);
                let extra = if style.is_empty() {
                    0.
                } else {
                    self.width(Small, style) + 14.
                };
                let name = self.fit(font, &p.name, stage - x - extra - 6.);
                self.text(font, name, x, mid, if me { MINT } else { PAPER });
                if !style.is_empty() {
                    let sx = x + self.width(font, name) + 5.;
                    self.rect([sx, mid - 8.5, extra - 5., 17.], 3., KEY);
                    self.text(Small, style, sx + 4.5, mid, theme::SKY);
                }
                self.text(
                    Small,
                    self.fit(Small, &course_name(p.track, p.stage), run - stage - 3.),
                    stage,
                    mid,
                    SUB,
                );
                let (mut text, color) = run_status(&p);
                if me && !p.spectating && p.phase == Phase::Running {
                    text = telemetry::elapsed(g);
                }
                self.text(
                    Small,
                    self.fit(Small, &text, ping - run - 26.),
                    run,
                    mid,
                    color,
                );
                let ms = p.ping_ms.map_or_else(|| label!("—"), |t| label!("{t}"));
                self.right(Small, &ms, ping, mid, SUB);
                if !me && !p.spectating && g.view.focus == Some(p.session) {
                    self.right(Small, "Live", end - 5., mid, MINT);
                } else if layout.targets[j].is_some() {
                    let bh = (row - 4.).min(23.);
                    self.rect([end - SPEC, mid - bh * 0.5, SPEC, bh], 4., KEY);
                    self.center(
                        Small,
                        "Spec",
                        end - SPEC * 0.5,
                        mid,
                        if g.controls.score_cursor() { MINT } else { SUB },
                    );
                }
            }
        } else if local {
            let mid = top + row / 2.;
            self.text(Body, "You", x, mid, MINT);
            self.text(
                Small,
                &course_name(s.track, s.display_stage(s.stage)),
                stage,
                mid,
                SUB,
            );
            let p = Standing::from_hud(
                SessionId(1),
                Default::default(),
                g.view.player.style,
                s,
                None,
            );
            let (text, ink) = run_status(&p);
            self.text(Small, &text, run, mid, ink);
        } else {
            self.text(Body, "Waiting for server…", x, top + row / 2., SUB);
        }
        self.rect([x, bottom, inner, 1.], 0., LINE);
        let paged = layout.pages > 1;
        let available = inner - if paged { 110. } else { 0. };
        let hint_y = if s.watching.is_some() {
            let stats = telemetry::watch_heading(g);
            self.text(
                Small,
                self.fit(Small, &stats, available),
                x,
                bottom + 19.,
                PAPER,
            );
            bottom + 44.
        } else if paged {
            bottom + 44.
        } else {
            bottom + 20.
        };
        let hint = if local {
            label!(
                "{}  Restart     {}  Watch     {}  Practice",
                ui.hints[0],
                ui.hints[1],
                ui.hints[2]
            )
        } else if s.watching.is_some() {
            label!("Click Spec to switch runner")
        } else if g.controls.score_cursor() {
            label!("Cursor unlocked · click to act")
        } else {
            label!("Right-click to unlock cursor")
        };
        self.text(Small, self.fit(Small, &hint, available), x, hint_y, SUB);
        if paged {
            self.center(
                Small,
                &label!("{} / {}", layout.page + 1, layout.pages),
                end - 50.,
                bottom + 18.,
                SUB,
            );
            for (rect, name) in layout.buttons().into_iter().zip(["PgUp", "PgDn"]) {
                self.rect(rect, 5., KEY);
                self.center(
                    Small,
                    name,
                    rect[0] + rect[2] * 0.5,
                    rect[1] + rect[3] * 0.5,
                    PAPER,
                );
            }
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
    let board = Scores::new([1500., 900.], Some(&b), None, false, 0);
    let watching = Scores::new([1500., 900.], Some(&b), Some(SessionId(11)), true, 0);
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

#[test]
fn subpages_walk_all_five_hundred_slots_in_both_directions_and_never_squash_rows() {
    for size in [
        [630., 338.],
        [1024., 768.],
        [1280., 720.],
        [1920., 1080.],
        [3440., 1440.],
    ] {
        for watching in [true, false] {
            let mut visited = vec![];
            let mut global = 0;
            let mut pages = 0;
            let mut board = Scoreboard {
                total: 500,
                viewer: u8::MAX,
                world_epoch: 53,
                ..Default::default()
            };
            for wire in 0..board.pages() {
                board.requested = wire;
                for (i, p) in board.slots.iter_mut().enumerate() {
                    let id = (usize::from(wire) * SCORE_PAGE + i + 1) as u32;
                    *p = (id <= 500).then(|| {
                        Standing::from_hud(
                            SessionId(id),
                            Default::default(),
                            Style::Scroll,
                            Default::default(),
                            None,
                        )
                    });
                }
                let make = |sub| Scores::new(size, Some(&board), None, watching, sub);
                let first = make(0);
                if size[1] <= 768. && wire == 0 {
                    assert!(first.subpages >= 2);
                }
                for sub in 0..first.subpages {
                    let scores = make(sub);
                    assert_eq!(scores.page, global);
                    global += 1;
                    pages = scores.pages;
                    assert!(scores.row >= 22.);
                    assert!(
                        scores.bottom() + scores.foot - size[1] * 0.03 <= size[1] * 0.74 + 0.001
                    );
                    if watching {
                        assert!(scores.bottom() + scores.foot <= size[1] - 104. + 0.001);
                    }
                    assert!(scores.end + 12. - scores.width > size[0] * 0.6);
                    for i in 0..scores.count {
                        let mid = scores.top + (i as f32 + 0.5) * scores.row;
                        visited.push(scores.hit([scores.end - 20., mid], 53).unwrap().0);
                    }
                    assert_eq!(
                        scores.turn(false),
                        if sub == 0 {
                            Turn::Wire(false)
                        } else {
                            Turn::Local(sub - 1)
                        }
                    );
                    assert_eq!(
                        scores.turn(true),
                        if sub + 1 == first.subpages {
                            Turn::Wire(true)
                        } else {
                            Turn::Local(sub + 1)
                        }
                    );
                    for (rect, next) in scores.buttons().into_iter().zip([false, true]) {
                        let at = [rect[0] + 12., rect[1] + 8.];
                        assert_eq!(scores.page_hit(at, 53), Some(next));
                        assert_eq!(scores.page_hit(at, 52), None);
                        assert_eq!(scores.hit(at, 53), None);
                    }
                }
                assert_eq!(make(usize::MAX).sub, first.subpages - 1);
            }
            assert_eq!(pages, global);
            assert!(visited.into_iter().eq(1..=500));
        }
    }
}

#[test]
fn local_tab_has_no_remote_targets_and_split_pages_wrap_without_wire_changes() {
    let size = [1280., 720.];
    let local = Scores::new(size, None, None, false, 0);
    assert_eq!(local.pages, 0);
    assert!(local.targets.iter().all(Option::is_none));
    let b = Scoreboard {
        total: 32,
        slots: [Some(Standing::from_hud(
            SessionId(5),
            Default::default(),
            Style::Normal,
            Default::default(),
            None,
        )); SCORE_PAGE],
        ..Default::default()
    };
    let first = Scores::new(size, Some(&b), None, false, 0);
    assert_eq!(first.turn(false), Turn::Local(first.subpages - 1));
    let last = Scores::new(size, Some(&b), None, false, usize::MAX);
    assert_eq!(last.turn(true), Turn::Local(0));
    assert_eq!(chip(Style::Scroll), "SCR");
    assert_eq!(chip(Style::Normal), "");
}
