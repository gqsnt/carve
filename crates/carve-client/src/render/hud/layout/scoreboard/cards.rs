use super::*;
use carve_net::tools::Tools;

const GAP: f32 = 12.;

#[derive(Clone, Copy, Debug)]
struct Stack {
    x: f32,
    top: f32,
    width: f32,
    map: f32,
    cp: f32,
    finish: f32,
    scale: f32,
}
impl Stack {
    fn new([w, h]: [f32; 2], staged: bool, cp: bool, noclip: bool, finish: f32) -> Self {
        let map = if staged { 166. } else { 133. };
        let cp = if cp {
            if noclip { 149. } else { 126. }
        } else {
            0.
        };
        let height = map + cp + finish + GAP * (u8::from(cp > 0.) + u8::from(finish > 0.)) as f32;
        let width = (w * 0.245).clamp(285., 360.);
        let scale = (w * 0.37 / width).min(h * 0.94 / height).min(1.);
        Self {
            x: w * 0.021,
            top: h * 0.03,
            width,
            map,
            cp,
            finish,
            scale,
        }
    }

    fn checkpoint(&self) -> [f32; 4] {
        [self.x, self.top + self.map + GAP, self.width, self.cp]
    }

    fn result(&self) -> [f32; 4] {
        let y = self.top + self.map + GAP + if self.cp > 0. { self.cp + GAP } else { 0. };
        [self.x, y, self.width, self.finish]
    }
}

fn stamp(time: Option<u64>) -> ArrayString<256> {
    time.map_or_else(|| label!("—"), |ns| telemetry::clock(ns, None))
}

impl Canvas<'_> {
    pub(super) fn score_cards(&mut self, g: &Game, ui: &Interface) {
        let s = g.view.hud;
        let staged = s.stages > 1;
        let cp = s.watching.is_none() && s.phase == Phase::Practice && s.saved > 0;
        let noclip = g.view.player.mode == MoveMode::Noclip;
        let last = ui.finish.last.filter(|_| s.watching.is_none());
        let stack = Stack::new(
            self.size,
            staged,
            cp,
            noclip,
            last.map_or(0., |f| f.height(true)),
        );
        let start = self.data.len();
        self.map_info(g, stack);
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
        let name = card
            .as_ref()
            .map_or_else(|| g.arena.name.as_str(), |c| c.map.as_str());
        self.text(Label, self.fit(Label, name, w - 84.), left, y + 24., PAPER);
        let tier = card
            .and_then(|c| c.tier)
            .map_or_else(|| label!("T—"), |n| label!("T{n}"));
        self.rect([end - 36., y + 13., 36., 22.], 5., KEY);
        self.center(Small, &tier, end - 18., y + 24., theme::SKY);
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
                let s = Stack::new(size, staged, true, noclip, 141.);
                let cp = s.checkpoint();
                let result = s.result();
                assert!((s.top + s.map + GAP - cp[1]).abs() < 0.01);
                assert!((cp[1] + cp[3] + GAP - result[1]).abs() < 0.01);
                assert!(s.top + (result[1] + result[3] - s.top) * s.scale <= size[1] * 0.971);
                assert!(s.x + s.width * s.scale <= size[0] * 0.4);
            }
        }
    }
}
