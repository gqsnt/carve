use super::*;
use carve_net::{MapTimerKind, MapVote, tools::Tools, world::DirectoryRow};

const GAP: f32 = 12.;

#[derive(Clone, Copy, Default)]
pub(super) struct CardHits {
    pub follow: Option<([f32; 4], u16)>,
    pub vote_extend: bool,
    pub votes: [Option<[f32; 4]>; 5],
}

impl CardHits {
    pub(super) fn hit(&self, [x, y]: [f32; 2]) -> Option<ScoreAction> {
        if let Some(([a, b, w, h], ch)) = self.follow
            && (a..a + w).contains(&x)
            && (b..b + h).contains(&y)
        {
            return Some(ScoreAction::Follow(ch));
        }
        for (i, rect) in self.votes.iter().enumerate() {
            if let Some([a, b, w, h]) = *rect
                && (a..a + w).contains(&x)
                && (b..b + h).contains(&y)
            {
                return Some(ScoreAction::Vote {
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

fn channel_head(g: &Game) -> Option<(u16, &DirectoryRow)> {
    let hub = g.hub()?;
    let here = hub
        .worlds
        .iter()
        .find(|r| r.epoch != 0 && r.epoch == g.view.world_epoch)?;
    let head = hub.worlds.iter().find(|r| {
        r.channel_id == here.channel_id
            && r.flags & carve_net::world::flags::CHANNEL != 0
            && r.epoch != here.epoch
    })?;
    Some((head.channel_id, head))
}

fn timer_label(secs: u16) -> ArrayString<16> {
    let mut out = ArrayString::new();
    let _ = write!(out, "{}:{:02}", secs / 60, secs % 60);
    out
}

fn stamp(time: Option<u64>) -> ArrayString<256> {
    time.map_or_else(|| label!("—"), |ns| telemetry::clock(ns, None))
}

fn banner_height(g: &Game) -> (f32, Option<u16>, Option<MapVote>) {
    let s = g.view.hud;
    if s.map_timer.kind == MapTimerKind::Overtime
        && let Some((ch, _)) = channel_head(g)
    {
        return (84., Some(ch), None);
    }
    if let Some(vote) = g.context().and_then(|c| c.vote) {
        return (42. + 26. * f32::from(vote.count), None, Some(vote));
    }
    (0., None, None)
}

pub(super) fn card_hits(size: [f32; 2], g: &Game, ui: &Interface) -> CardHits {
    let s = g.view.hud;
    let staged = s.stages > 1;
    let cp = s.watching.is_none() && s.phase == Phase::Practice && s.saved > 0;
    let noclip = g.view.player.mode == MoveMode::Noclip;
    let last = ui.finish.last.filter(|_| s.watching.is_none());
    let (banner, follow_ch, vote) = banner_height(g);
    let stack = Stack::new(
        size,
        staged,
        banner,
        cp,
        noclip,
        last.map_or(0., |f| f.height(true)),
    );
    let mut hits = CardHits::default();
    if let Some(ch) = follow_ch {
        let [x, y, w, _] = stack.banner_rect();
        let end = x + w - 16.;
        hits.follow = Some((stack.map_rect([end - 76., y + 43., 76., 28.]), ch));
    } else if let Some(v) = vote {
        hits.vote_extend = v.extend;
        let [x, y, w, _] = stack.banner_rect();
        let left = x + 16.;
        for (i, slot) in hits
            .votes
            .iter_mut()
            .enumerate()
            .take(usize::from(v.count).min(5))
        {
            let ry = y + 36. + i as f32 * 26.;
            *slot = Some(stack.map_rect([left, ry, w - 32., 22.]));
        }
    }
    hits
}

impl Canvas<'_> {
    pub(super) fn score_cards(&mut self, g: &Game, ui: &Interface) {
        let s = g.view.hud;
        let staged = s.stages > 1;
        let cp = s.watching.is_none() && s.phase == Phase::Practice && s.saved > 0;
        let noclip = g.view.player.mode == MoveMode::Noclip;
        let last = ui.finish.last.filter(|_| s.watching.is_none());
        let (banner, follow_ch, vote) = banner_height(g);
        let stack = Stack::new(
            self.size,
            staged,
            banner,
            cp,
            noclip,
            last.map_or(0., |f| f.height(true)),
        );
        let start = self.data.len();
        self.map_info(g, stack);
        if follow_ch.is_some() {
            self.follow_card(g, stack.banner_rect());
        } else if let Some(v) = vote {
            self.vote_card(g, v, stack.banner_rect());
        }
        if cp {
            self.checkpoint_card(g, ui, stack.checkpoint(), noclip);
        }
        if let Some(f) = last {
            self.finish_card(g.mode(), f, stack.result(), true);
        }
        if stack.scale < 1. {
            self.shrink_panel(start, [stack.x, stack.top], stack.scale);
        }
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
        let Some((_, head)) = channel_head(g) else {
            return;
        };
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
        let map = head.map.as_deref().unwrap_or("Next map");
        self.text(
            Body,
            self.fit(Body, map, (w - 118.).max(64.)),
            left,
            y + 57.,
            PAPER,
        );
        let btn = [end - 76., y + 43., 76., 28.];
        let unlocked = g.controls.score_cursor();
        self.rect(btn, 6., if unlocked { [20, 74, 72, 255] } else { KEY });
        self.center(
            Small,
            if unlocked { "Follow" } else { "!follow" },
            btn[0] + btn[2] * 0.5,
            btn[1] + btn[3] * 0.5,
            if unlocked { MINT } else { PAPER },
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
        for i in 0..usize::from(vote.count).min(5) {
            let ry = y + 36. + i as f32 * 26.;
            let chosen = vote.my_vote == (i + 1) as u8;
            self.rect(
                [left, ry, w - 32., 22.],
                5.,
                if chosen { [18, 58, 65, 255] } else { DARK },
            );
            let key = label!("!{}", i + 1);
            self.rect([left + 4., ry + 3., 24., 16.], 3., KEY);
            self.center(Small, &key, left + 16., ry + 11., PAPER);
            let opt = &vote.options[i];
            let count = label!("{}", opt.votes);
            let cw = self.width(Small, &count) + 12.;
            self.text(
                Small,
                self.fit(Small, &opt.label, (w - 72. - cw).max(40.)),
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
                            follow: Some((mapped, 7)),
                            vote_extend: false,
                            votes: [None; 5],
                        };
                        let mid = [mapped[0] + mapped[2] * 0.5, mapped[1] + mapped[3] * 0.5];
                        assert_eq!(hits.hit(mid), Some(ScoreAction::Follow(7)));
                    } else if banner > 100. {
                        let [bx, by, bw, _] = s.banner_rect();
                        let mut hits = CardHits {
                            follow: None,
                            vote_extend: false,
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
