use super::*;
use carve_net::{MapTimerKind, MapVote, tools::Tools};

const GAP: f32 = 12.;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) struct CardHits {
    pub follow: Option<[f32; 4]>,
    pub copy: Option<([f32; 4], u64)>,
    pub election_id: u32,
    pub vote_extend: bool,
    pub votes: [Option<[f32; 4]>; 5],
}

impl CardHits {
    pub(super) fn hit(&self, [x, y]: [f32; 2]) -> Option<ScoreAction> {
        if let Some(([a, b, w, h], serial)) = self.copy
            && (a..a + w).contains(&x)
            && (b..b + h).contains(&y)
        {
            return Some(ScoreAction::CopyFinish(serial));
        }
        if let Some([a, b, w, h]) = self.follow
            && (a..a + w).contains(&x)
            && (b..b + h).contains(&y)
        {
            return Some(ScoreAction::Follow);
        }
        for (i, rect) in self.votes.iter().enumerate() {
            if let Some([a, b, w, h]) = *rect
                && (a..a + w).contains(&x)
                && (b..b + h).contains(&y)
            {
                return Some(ScoreAction::Vote {
                    election_id: self.election_id,
                    extend: self.vote_extend,
                    choice: (i + 1) as u8,
                });
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug)]
struct Stack {
    x: f32,
    top: f32,
    width: f32,
    map: f32,
    banner: f32,
    cp: f32,
    finish: f32,
    scale: f32,
}
impl Stack {
    fn new(
        [w, h]: [f32; 2],
        staged: bool,
        banner: f32,
        cp: bool,
        noclip: bool,
        finish: f32,
    ) -> Self {
        let map = if staged { 166. } else { 133. };
        let cp = if cp {
            if noclip { 149. } else { 126. }
        } else {
            0.
        };
        let extra_cards = u8::from(banner > 0.) + u8::from(cp > 0.) + u8::from(finish > 0.);
        let height = map + banner + cp + finish + GAP * f32::from(extra_cards);
        let width = (w * 0.245).clamp(285., 360.);
        let scale = (w * 0.37 / width).min(h * 0.94 / height).min(1.);
        Self {
            x: w * 0.021,
            top: h * 0.03,
            width,
            map,
            banner,
            cp,
            finish,
            scale,
        }
    }

    fn banner_rect(&self) -> [f32; 4] {
        [self.x, self.top + self.map + GAP, self.width, self.banner]
    }

    fn checkpoint(&self) -> [f32; 4] {
        let y = self.top
            + self.map
            + GAP
            + if self.banner > 0. {
                self.banner + GAP
            } else {
                0.
            };
        [self.x, y, self.width, self.cp]
    }

    fn result(&self) -> [f32; 4] {
        let y = self.top
            + self.map
            + GAP
            + if self.banner > 0. {
                self.banner + GAP
            } else {
                0.
            }
            + if self.cp > 0. { self.cp + GAP } else { 0. };
        [self.x, y, self.width, self.finish]
    }

    fn map_rect(&self, [rx, ry, rw, rh]: [f32; 4]) -> [f32; 4] {
        [
            self.x + (rx - self.x) * self.scale,
            self.top + (ry - self.top) * self.scale,
            rw * self.scale,
            rh * self.scale,
        ]
    }
}

fn timer_label(secs: u16) -> ArrayString<16> {
    let mut out = ArrayString::new();
    let _ = write!(out, "{}:{:02}", secs / 60, secs % 60);
    out
}

fn stamp(time: Option<u64>) -> ArrayString<256> {
    time.map_or_else(|| label!("—"), |ns| telemetry::clock(ns, None))
}

/// Build the stack and scale the interactive surfaces once. All button
/// backgrounds are submitted at these final bounds and the very same values
/// are returned for hit testing. Only the text inside them still needs scaling.
struct CardLayout {
    stack: Stack,
    hits: CardHits,
    vote: Option<MapVote>,
}

impl CardLayout {
    fn build(size: [f32; 2], g: &Game, last: f32, vote: Option<MapVote>) -> Self {
        let s = g.view.hud;
        let follow = s.map_timer.kind == MapTimerKind::Overtime;
        let vote = if follow { None } else { vote };
        let banner = if follow {
            84.
        } else {
            vote.map_or(0., |v| 42. + 26. * f32::from(v.count))
        };
        let stack = Stack::new(
            size,
            s.stages > 1,
            banner,
            s.watching.is_none() && s.phase == Phase::Practice && s.saved > 0,
            g.view.player.mode == MoveMode::Noclip,
            last,
        );
        let mut hits = CardHits::default();
        let [x, y, w, _] = stack.banner_rect();
        if follow {
            hits.follow = Some(stack.map_rect([x + w - 92., y + 43., 76., 28.]));
        } else if let Some(v) = vote {
            hits.election_id = v.election_id;
            hits.vote_extend = v.extend;
            for (i, slot) in hits.votes.iter_mut().take(usize::from(v.count)).enumerate() {
                *slot = Some(stack.map_rect([x + 16., y + 36. + i as f32 * 26., w - 32., 22.]));
            }
        }
        Self { stack, hits, vote }
    }
}

impl Canvas<'_> {
    pub(super) fn score_cards(&mut self, g: &Game, ui: &Interface) -> CardHits {
        let last = ui.finish.last.filter(|_| g.view.hud.watching.is_none());
        let share = last.filter(|f| {
            g.server_info().is_some()
                && !f.data.practice
                && matches!(
                    f.data.outcome,
                    Some(carve_net::TimerTone::PersonalBest | carve_net::TimerTone::WorldRecord)
                )
        });
        let extra = if share.is_some() { 32. } else { 0. };
        let mut layout = CardLayout::build(
            self.size,
            g,
            last.map_or(0., |f| f.height(true) + extra),
            g.vote_prompt(),
        );
        let stack = layout.stack;
        let start = self.data.len();
        self.map_info(g, stack);
        if layout.hits.follow.is_some() {
            self.follow_card(g, stack.banner_rect());
        } else if let Some(v) = layout.vote {
            self.vote_card(g, v, stack.banner_rect());
        }
        if stack.cp > 0. {
            self.checkpoint_card(
                g,
                ui,
                stack.checkpoint(),
                g.view.player.mode == MoveMode::Noclip,
            );
        }
        if let Some(f) = last {
            let rect = stack.result();
            self.finish_card(g.mode(), f, rect, true);
            if let Some(f) = share {
                let [x, y, _, h] = rect;
                let btn = [x + 15., y + h - 58., 94., 26.];
                self.rect(
                    btn,
                    5.,
                    if g.controls.score_cursor() {
                        [20, 74, 72, 255]
                    } else {
                        KEY
                    },
                );
                self.center(Small, "Copy link", x + 62., y + h - 45., MINT);
                layout.hits.copy = Some((stack.map_rect(btn), f.data.serial));
            }
        }
        if stack.scale < 1. {
            self.shrink_panel(start, [stack.x, stack.top], stack.scale);
        }
        self.card_buttons(&layout, g.controls.score_cursor());
        layout.hits
    }

    fn map_info(&mut self, g: &Game, stack: Stack) {
        let s = g.view.hud;
        let card = g.context().filter(|c| c.track == s.track);
        let style = card.map_or(g.view.player.style, |c| c.style);
        let Stack {
            x,
            top: y,
            width: w,
            map: h,
            ..
        } = stack;
        let end = x + w - 16.;
        self.modal([x, y, w, h]);
        let left = x + 16.;
        let tier = card
            .and_then(|c| c.tier)
            .map_or_else(|| label!("T—"), |n| label!("T{n}"));
        self.rect([end - 36., y + 13., 36., 22.], 5., KEY);
        self.center(Small, &tier, end - 18., y + 24., theme::SKY);

        let timer_reserved = match s.map_timer.kind {
            MapTimerKind::None => 0.,
            MapTimerKind::Active | MapTimerKind::Vote => {
                let text = timer_label(s.map_timer.seconds);
                let tw = self.width(Small, &text) + 14.;
                let rx = end - 44. - tw;
                let color = if s.map_timer.kind == MapTimerKind::Vote || s.map_timer.seconds <= 180
                {
                    theme::AMBER
                } else {
                    SUB
                };
                self.rect([rx, y + 13., tw, 22.], 5., DARK);
                self.center(Small, &text, rx + tw * 0.5, y + 24., color);
                tw + 8.
            }
            MapTimerKind::Overtime => {
                let text = label!("{} left", timer_label(s.map_timer.seconds));
                let tw = self.width(Small, &text) + 16.;
                let rx = end - 44. - tw;
                let (bg, fg) = if s.map_timer.seconds <= 60 {
                    ([82, 24, 26, 255], RED)
                } else {
                    ([74, 42, 18, 255], theme::AMBER)
                };
                self.rect([rx, y + 13., tw, 22.], 5., bg);
                self.center(Small, &text, rx + tw * 0.5, y + 24., fg);
                tw + 8.
            }
        };

        let name = card
            .as_ref()
            .map_or_else(|| g.arena.name.as_str(), |c| c.map.as_str());
        self.text(
            Label,
            self.fit(Label, name, (w - 84. - timer_reserved).max(48.)),
            left,
            y + 24.,
            PAPER,
        );
        let mut meta = if s.single_stage {
            label!("Stage {}", s.stage)
        } else if s.stages > 1 {
            label!("{} stages", s.stages)
        } else {
            label!("Linear")
        };
        if s.track > 0 {
            let _ = write!(meta, " · Bonus {}", s.track);
        }
        let _ = write!(
            meta,
            "  ·  {} Hz  ·  {}",
            g.physics.rate.label(),
            style.label()
        );
        self.text(Small, self.fit(Small, &meta, w - 32.), left, y + 48., SUB);
        self.rect([left, y + 66., w - 32., 1.], 0., LINE);
        let wr = s.wr_ns.or(card.and_then(|c| c.wr_ns));
        let pr = s.pr_ns.or(card.and_then(|c| c.pb_ns));
        let holder = card
            .as_ref()
            .filter(|c| c.wr_ns == wr)
            .and_then(|c| c.holder.as_deref())
            .unwrap_or("");
        let rank = card
            .filter(|c| c.pb_ns == pr)
            .and_then(|c| c.rank)
            .map_or_else(|| label!(""), |(pos, total)| label!("#{pos} / {total}"));
        for (dy, tag, ns, detail, color) in [
            (86., "WR", wr, holder, theme::GOLD),
            (112., "PR", pr, rank.as_str(), MINT),
        ] {
            self.text(Small, tag, left, y + dy, color);
            let value = stamp(ns);
            self.text(Mono, &value, left + 36., y + dy, color);
            self.right(
                Small,
                self.fit(Small, detail, w - 80. - self.width(Mono, &value)),
                end,
                y + dy,
                SUB,
            );
        }
        if s.stages > 1 {
            let current = card.filter(|c| c.stage == s.stage);
            self.rect([left, y + 131., w - 32., 1.], 0., LINE);
            self.text(Small, &label!("S{}", s.stage), left, y + 148., SUB);
            let wr = label!("WRCP  {}", stamp(current.and_then(|c| c.stage_wr_ns)));
            let pr = label!("PR  {}", stamp(current.and_then(|c| c.stage_pb_ns)));
            self.text(
                Small,
                self.fit(Small, &wr, (w - 87.) * 0.53),
                left + 38.,
                y + 148.,
                theme::GOLD,
            );
            self.right(
                Small,
                self.fit(Small, &pr, (w - 87.) * 0.47),
                end,
                y + 148.,
                MINT,
            );
        }
    }

    fn follow_card(&mut self, g: &Game, rect: [f32; 4]) {
        let [x, y, w, _] = rect;
        let left = x + 16.;
        let end = x + w - 16.;
        self.modal(rect);
        self.text(Small, "CHANNEL MOVED", left, y + 20., theme::AMBER);
        let secs = g.view.hud.map_timer.seconds;
        let deadline = label!("Auto-switch {}", timer_label(secs));
        self.right(
            Small,
            &deadline,
            end,
            y + 20.,
            if secs <= 60 { RED } else { SUB },
        );
        self.rect([left, y + 34., w - 32., 1.], 0., LINE);
        let map = "Current channel map";
        self.text(
            Body,
            self.fit(Body, map, (w - 118.).max(64.)),
            left,
            y + 57.,
            PAPER,
        );
    }

    fn vote_card(&mut self, g: &Game, vote: MapVote, rect: [f32; 4]) {
        let [x, y, w, _] = rect;
        let left = x + 16.;
        let end = x + w - 16.;
        self.modal(rect);
        let title = if vote.extend {
            "EXTEND MAP?"
        } else {
            "VOTE NEXT MAP"
        };
        self.text(Small, title, left, y + 20., theme::AMBER);
        let hint = if g.controls.score_cursor() {
            label!("{}s · click or !1–!{}", vote.seconds_left, vote.count)
        } else {
            label!("{}s · !1–!{}", vote.seconds_left, vote.count)
        };
        self.right(Small, &hint, end, y + 20., SUB);
    }

    fn card_buttons(&mut self, layout: &CardLayout, unlocked: bool) {
        let scale = layout.stack.scale;
        if let Some(btn) = layout.hits.follow {
            self.rect(
                btn,
                6. * scale,
                if unlocked { [20, 74, 72, 255] } else { KEY },
            );
            let center = [btn[0] + btn[2] * 0.5, btn[1] + btn[3] * 0.5];
            let start = self.data.len();
            self.center(
                Small,
                if unlocked { "Follow" } else { "!follow" },
                center[0],
                center[1],
                if unlocked { MINT } else { PAPER },
            );
            self.shrink_panel(start, center, scale);
        }
        let Some(vote) = &layout.vote else { return };
        for (i, &rect) in layout.hits.votes.iter().flatten().enumerate() {
            let [left, ry, width, _] = rect;
            let end = left + width / scale;
            let chosen = vote.my_vote == (i + 1) as u8;
            self.rect(
                rect,
                5. * scale,
                if chosen { [18, 58, 65, 255] } else { DARK },
            );
            let start = self.data.len();
            let key = label!("!{}", i + 1);
            self.rect([left + 4., ry + 3., 24., 16.], 3., KEY);
            self.center(Small, &key, left + 16., ry + 11., PAPER);
            let opt = &vote.options[i];
            let count = label!("{}", opt.votes);
            let cw = self.width(Small, &count) + 12.;
            self.text(
                Small,
                self.fit(Small, &opt.label, (width / scale - 40. - cw).max(40.)),
                left + 35.,
                ry + 11.,
                if chosen { MINT } else { PAPER },
            );
            self.right(
                Small,
                &count,
                end - 8.,
                ry + 11.,
                if opt.votes > 0 { MINT } else { SUB },
            );
            self.shrink_panel(start, [left, ry], scale);
        }
    }

    fn checkpoint_card(&mut self, g: &Game, ui: &Interface, rect: [f32; 4], noclip: bool) {
        let [x, y, w, _] = rect;
        self.modal(rect);
        let left = x + 16.;
        let end = x + w - 16.;
        let s = g.view.hud;
        let saved = g.tools();
        let data = saved
            .as_ref()
            .filter(|t| t.checkpoint_track == s.track && u16::from(t.selected) == s.selection);
        let selected = s.selection;
        self.text(
            Body,
            &label!("CP #{selected} / 15"),
            left,
            y + 21.,
            theme::AMBER,
        );
        if let Some((i, cp)) = data.and_then(selected_point) {
            let tag = if cp.stage == 0 {
                label!("Linear")
            } else {
                label!("Stage {}", cp.stage)
            };
            self.right(Small, &tag, end, y + 21., SUB);
            let valid = g
                .run_status()
                .is_some_and(|s| s.clocked_saves & (1 << i) != 0);
            let time = stamp(valid.then_some(cp.elapsed_ns));
            self.text(Mono, &time, left, y + 48., PAPER);
            self.right(Body, &label!("{} u/s", cp.speed), end, y + 48., PAPER);
        } else {
            self.text(Small, "Reading checkpoint…", left, y + 48., SUB);
        }
        self.rect([left, y + 64., w - 32., 1.], 0., LINE);
        for (i, (hint, name)) in ui
            .practice_hints
            .iter()
            .zip(["Save", "Tele", "Prev", "Next"])
            .enumerate()
        {
            let dx = left + (i % 2) as f32 * (w - 24.) * 0.5;
            let cy = y + 83. + (i / 2) as f32 * 23.;
            let binding = self.fit(Small, hint, (w - 24.) * 0.5 - 61.);
            let tw = (self.width(Small, binding) + 12.).max(32.);
            self.rect([dx, cy - 9., tw, 18.], 4., KEY);
            self.center(Small, binding, dx + tw * 0.5, cy, PAPER);
            self.text(Small, name, dx + tw + 7., cy, SUB);
        }
        if noclip {
            self.text(Small, "Tele exits noclip", left, y + 131., theme::AMBER);
        }
    }
}

fn selected_point(t: &Tools) -> Option<(usize, carve_net::tools::Checkpoint)> {
    let i = usize::from(t.selected).checked_sub(1)?;
    Some((i, *t.checkpoints.get(i)?))
}

#[test]
fn three_card_stack_uses_real_heights_with_clear_center_and_bottom() {
    for size in [
        [630., 338.],
        [845., 620.],
        [1024., 768.],
        [1280., 720.],
        [1920., 1080.],
    ] {
        for staged in [false, true] {
            for noclip in [false, true] {
                for banner in [0., 84., 42. + 26. * 5.] {
                    let s = Stack::new(size, staged, banner, true, noclip, 141.);
                    let cp = s.checkpoint();
                    let result = s.result();
                    let expect_cp_y =
                        s.top + s.map + GAP + if banner > 0. { banner + GAP } else { 0. };
                    assert!((expect_cp_y - cp[1]).abs() < 0.01);
                    assert!((cp[1] + cp[3] + GAP - result[1]).abs() < 0.01);
                    assert!(s.top + (result[1] + result[3] - s.top) * s.scale <= size[1] * 0.971);
                    assert!(s.x + s.width * s.scale <= size[0] * 0.4);
                    if banner == 84. {
                        let [bx, by, bw, _] = s.banner_rect();
                        let mapped = s.map_rect([bx + bw - 16. - 76., by + 43., 76., 28.]);
                        let hits = CardHits {
                            follow: Some(mapped),
                            election_id: 17,
                            vote_extend: false,
                            copy: None,
                            votes: [None; 5],
                        };
                        let mid = [mapped[0] + mapped[2] * 0.5, mapped[1] + mapped[3] * 0.5];
                        assert_eq!(hits.hit(mid), Some(ScoreAction::Follow));
                    } else if banner > 100. {
                        let [bx, by, bw, _] = s.banner_rect();
                        let mut hits = CardHits {
                            follow: None,
                            election_id: 17,
                            vote_extend: false,
                            copy: None,
                            votes: [None; 5],
                        };
                        for (i, slot) in hits.votes.iter_mut().enumerate() {
                            *slot = Some(s.map_rect([
                                bx + 16.,
                                by + 36. + i as f32 * 26.,
                                bw - 32.,
                                22.,
                            ]));
                        }
                        for i in 0..5 {
                            let r = hits.votes[i].unwrap();
                            let mid = [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5];
                            assert_eq!(
                                hits.hit(mid),
                                Some(ScoreAction::Vote {
                                    election_id: 17,
                                    extend: false,
                                    choice: (i + 1) as u8,
                                })
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn submitted_card_surfaces_and_clicks_share_pixels_and_expire_together() -> anyhow::Result<()> {
    use crate::{
        interface::Intent,
        render::hud::{Atlas, FrameGeometry, LIMIT, overlay_scale},
    };
    use carve_net::Text;
    let mut g = Game::local(
        crate::test_level::cinema(carve_db::Sqlite::memory()?)?,
        Default::default(),
    )?;
    g.view.world_epoch = 9;
    g.view.hud.stages = 5;
    g.view.hud.phase = Phase::Practice;
    g.view.hud.saved = 3;
    g.view.player.mode = MoveMode::Noclip;
    g.controls.preview_scores(true);
    g.controls.unlock_scores();
    let mut ui = Interface::default();
    let mut data = Vec::with_capacity(LIMIT);
    for (size, multiplier) in [
        ([800, 450], 1.25),
        ([1280, 720], 0.8),
        ([1920, 1080], 1.0),
        ([1920, 1080], 1.5),
        ([3440, 1440], 1.15),
    ] {
        let [w, h] = size;
        ui.mode_hud.scale = multiplier;
        let scale = overlay_scale(w, h, multiplier);
        let atlas = Atlas::new(scale, false)?;
        for (stage, count, follow) in [
            (true, 2, false),
            (false, 5, false),
            (false, 5, true),
            (false, 0, false),
        ] {
            let vote = MapVote {
                election_id: 17,
                extend: stage,
                seconds_left: 19,
                my_vote: 1,
                count,
                options: Default::default(),
            };
            g.test_vote = (count > 0).then_some(vote);
            g.view.hud.map_timer.kind = if follow {
                MapTimerKind::Overtime
            } else {
                MapTimerKind::Vote
            };
            let mut dropped = 0;
            let mut frame = FrameGeometry::new(size, &g, &ui);
            let mut previous = None;
            let original_page = g.controls.score_page();
            for _ in 0..2 {
                data.clear();
                Canvas {
                    dropped: &mut dropped,
                    halo: true,
                    field: None,
                    a: &atlas,
                    data: &mut data,
                    size: [w as f32 / scale, h as f32 / scale],
                }
                .layout(&g, &ui, &mut frame);
                assert_eq!(dropped, 0);
                assert_eq!(g.controls.score_page(), original_page);
                let bytes = bytemuck::cast_slice::<_, u8>(&data);
                if let Some(first) = &previous {
                    assert_eq!(first, bytes);
                }
                previous = Some(bytes.to_vec());
            }
            ui.submitted(&frame, &g, size);
            let hits = frame.scores.as_ref().unwrap().cards;
            assert_eq!(hits.follow.is_some(), follow);
            assert_eq!(
                hits.votes.iter().flatten().count(),
                if follow { 0 } else { usize::from(count) }
            );
            for (i, &[x, y, bw, bh]) in hits
                .follow
                .iter()
                .chain(hits.votes.iter().flatten())
                .enumerate()
            {
                let physical = [
                    (x + bw * 0.5) * scale,
                    (y + bh * 0.5) * scale,
                    bw * scale,
                    bh * scale,
                ];
                // Check the actual submitted rectangle, including pixel scale.
                assert_eq!(data.iter().filter(|q| q.rect == physical).count(), 1);
                let expected = if follow {
                    Intent::command(Text::from("!follow")?)
                } else {
                    Intent::command(
                        Text::from(&format!(
                            "!vote {} {} 17",
                            if stage { "extend" } else { "map" },
                            i + 1
                        ))
                        .unwrap(),
                    )
                };
                let point = [x + bw * 0.5, y + bh * 0.5];
                for at in [[x, y], point, [x + bw - 0.01, y + bh - 0.01]] {
                    assert_eq!(ui.score_click(&mut g, size, at), expected);
                }
                for at in [[x + bw, y], [x, y + bh], [x - 0.01, y], [x, y - 0.01]] {
                    assert_eq!(ui.score_click(&mut g, size, at), Intent::None);
                }
                assert_eq!(ui.score_click(&mut g, [w + 1, h], point), Intent::None);
                g.view.world_epoch += 1;
                assert_eq!(ui.score_click(&mut g, size, point), Intent::None);
                g.view.world_epoch -= 1;
                g.view.view_epoch += 1;
                assert_eq!(ui.score_click(&mut g, size, point), Intent::None);
                g.view.view_epoch -= 1;
                if follow {
                    g.view.hud.map_timer.kind = MapTimerKind::Active;
                    assert_eq!(ui.score_click(&mut g, size, point), Intent::None);
                    g.view.hud.map_timer.kind = MapTimerKind::Overtime;
                } else {
                    for replaced in [
                        None,
                        Some(MapVote {
                            election_id: 18,
                            ..vote
                        }),
                        Some(MapVote {
                            extend: !stage,
                            ..vote
                        }),
                    ] {
                        g.test_vote = replaced;
                        assert_eq!(ui.score_click(&mut g, size, point), Intent::None);
                    }
                    g.test_vote = Some(vote);
                }
            }
        }
        let stale = ui.frame.clone();
        ui.open(&mut g, ClientModal::Console);
        ui.open(&mut g, ClientModal::Play);
        g.controls.preview_scores(true);
        g.controls.unlock_scores();
        ui.submitted(&stale, &g, size);
        assert!(!ui.frame_current(&g, size));
    }
    Ok(())
}
