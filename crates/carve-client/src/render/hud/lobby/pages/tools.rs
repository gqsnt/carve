//! Compact in-game tools. All drawing, clipping and pointer hits share
//! the submitted HUD atlas and the same logical viewport as live play.
use super::*;
use crate::lobby::{QUICK, Tool, ToolAction as A};
use carve_plugins::Stance;
use carve_sim::Style;

#[derive(Clone, Copy)]
struct Frame {
    x: f32,
    w: f32,
    head: f32,
    top: f32,
    bottom: f32,
}
impl Frame {
    fn end(self) -> f32 {
        self.x + self.w
    }
}

impl Canvas<'_> {
    pub(super) fn tool_hud(&mut self, m: &mut Menu<'_>, tool: Tool) {
        let [w, h] = self.size;
        let (width, height) = match tool {
            Tool::Ssj => return self.ssj_tool(m),
            Tool::Ghosts => ((w * 0.70).clamp(816., 880.), (h * 0.72).clamp(466., 560.)),
            Tool::Checkpoints => ((w * 0.54).clamp(554., 600.), (h * 0.76).clamp(448., 600.)),
            Tool::Styles => (430., 121. + m.live.styles().len() as f32 * 61.),
        };
        let width = width.min(w - 16.);
        let height = height.min(h - 16.);
        let x = (w - width) / 2.;
        let y = (h - height) / 2.;
        let f = Frame {
            x: x + 20.,
            w: width - 40.,
            head: y + 31.,
            top: y + 74.,
            bottom: y + height - 51.,
        };
        self.panel([x, y, width, height], GLASS);
        self.rect([x + 1., y + 1., width - 2., 59.], 11., [6, 17, 29, 181]);
        self.rect([x, y + 60., width, 1.], 0., LINE);
        self.rect([x, f.bottom + 10., width, 1.], 0., LINE);
        self.chip(
            m,
            [f.end() - 93., f.head - 16., 93., 32.],
            Action::Resume,
            "Esc  Close",
            false,
        );
        match tool {
            Tool::Ssj => {}
            Tool::Ghosts => self.ghost_tool(m, f),
            Tool::Checkpoints => self.checkpoint_tool(m, f),
            Tool::Styles => self.style_tool(m, f),
        }
    }

    fn tool_footer(&mut self, m: &Menu<'_>, f: Frame, tip: &str, right: &str) {
        let y = f.bottom + 30.;
        if let Some((note, error)) = &m.note {
            self.text(
                Body,
                self.fit(Body, note, f.w),
                f.x,
                y,
                if *error { ALERT } else { MINT },
            );
        } else {
            self.text(Small, tip, f.x, y, DULL);
            self.right(
                Small,
                self.fit(Small, right, f.w - self.width(Small, tip) - 12.),
                f.end(),
                y,
                DULL,
            );
        }
    }

    fn tool_tag(&mut self, x: f32, y: f32, label: &str, color: Color) {
        let w = self.width(Body, label) + 22.;
        self.rect([x, y - 13., w, 26.], 6., theme::alpha(color, 20));
        self.center(Body, label, x + w / 2., y, color);
    }

    pub(super) fn ghost_toggle(
        &mut self,
        m: &mut Menu<'_>,
        rect: [f32; 4],
        action: Action,
        on: bool,
    ) {
        let [x, y, w, h] = rect;
        let hot = self.hit(m, rect, action);
        self.rect(
            rect,
            6.,
            if on {
                ACTIVE
            } else if hot {
                RAISED
            } else {
                UNDER
            },
        );
        let mid = y + h / 2.;
        let tint = if on {
            MINT
        } else if hot {
            WHITE
        } else {
            DULL
        };
        self.center(
            Body,
            "Ghost",
            x + w / 2. - if on { 8. } else { 0. },
            mid,
            tint,
        );
        if on {
            let at = x + w / 2. + 19.;
            self.line([at, mid], [at + 3., mid + 3.], 1.9, MINT);
            self.line([at + 3., mid + 3.], [at + 10., mid - 5.], 1.9, MINT);
        }
    }

    fn ghost_tool(&mut self, m: &mut Menu<'_>, f: Frame) {
        let end = f.end();
        let map = m.live.map.unwrap_or_default();
        let n = m.live.tools.count();
        let title = caption!("Ghosts  ·  {map}");
        let title = self.fit(
            Label,
            &title,
            f.w - if m.live.watch.is_some() { 517. } else { 411. },
        );
        self.text(Label, title, f.x, f.head, WHITE);
        self.tool_tag(
            f.x + self.width(Label, title) + 14.,
            f.head,
            &caption!("{n} / 6"),
            MINT,
        );
        let x = end - if n == 0 { 207. } else { 309. };
        if let Some(target) = m.live.watch {
            self.chip(
                m,
                [x - 105., f.head - 16., 100., 32.],
                Action::CopyLink(target),
                "Copy link",
                false,
            );
        }
        self.chip(
            m,
            [x, f.head - 16., 106., 32.],
            Action::Command("!wr"),
            "Browse !wr",
            false,
        );
        if n > 0 {
            self.chip(
                m,
                [end - 196., f.head - 16., 96., 32.],
                Action::Tool(A::Off),
                "Clear All",
                false,
            );
        }

        let col = (f.w - 28.) / 2.;
        let saved = end - col;
        self.rect([saved - 14., f.top, 1., f.bottom - f.top], 0., LINE);
        let top = f.top + 13.;
        self.text(Body, &caption!("Active Ghosts  ({n} / 6)"), f.x, top, WHITE);
        self.right(Small, "Live & replay-synced", f.x + col, top, DULL);
        self.text(Body, "Personal Saved  (s1–s3)", saved, top, WHITE);
        self.right(Small, "Current map only", end, top, DULL);

        let unit = (col - 16.) / 9.6;
        let mut left = f.x;
        for (i, label) in QUICK.into_iter().enumerate() {
            let width = unit * if i == 2 { 1.6 } else { 1. };
            self.chip(
                m,
                [left, top + 21., width, 32.],
                Action::Tool(A::Quick(i)),
                label,
                m.live.active_label(label),
            );
            left += width + 2.;
        }
        let start = top + 62.;
        let space = f.bottom - start;
        m.out.visible = (space / 48.).floor().clamp(1., 6.) as usize;
        (m.out.selected, m.out.offset) = m.bounded(m.out.visible);
        let rh = (space / m.out.visible as f32).min(60.);
        if n == 0 {
            self.panel([f.x, start, col, 107.], UNDER);
            self.center(Body, "No active ghosts", f.x + col / 2., start + 37., WHITE);
            self.center(
                Small,
                "Choose a target above or browse a record.",
                f.x + col / 2.,
                start + 67.,
                DULL,
            );
        }
        let mut index = 0;
        for slot in 0..carve_net::tools::GHOSTS {
            let Some(g) = m.live.tools.active[slot] else {
                continue;
            };
            let row = index;
            index += 1;
            if row < m.out.offset || row >= m.out.offset + m.out.visible {
                continue;
            }
            let y = start + (row - m.out.offset) as f32 * rh;
            let mid = y + (rh - 5.) / 2.;
            let rect = [f.x, y, col, rh - 5.];
            self.rect(rect, 8., [16, 43, 56, 240]);
            self.shape(
                rect,
                8.,
                1.,
                0.,
                if m.out.selected == row { MINT } else { LINE },
            );
            self.text(Small, &g.label, f.x + 12., mid - 9., MINT);
            let name_x = f.x + 22. + self.width(Small, &g.label);
            self.text(
                Body,
                self.fit(Body, &g.player, f.x + col - 161. - name_x),
                name_x,
                mid - 9.,
                WHITE,
            );
            self.text(
                Small,
                &stamp(Some(g.elapsed_ns)),
                f.x + 12.,
                mid + 10.,
                DULL,
            );
            self.chip(
                m,
                [f.x + col - 150., mid - 15., 58., 30.],
                Action::Tool(A::Inspect(slot)),
                "Spec",
                false,
            );
            self.chip(
                m,
                [f.x + col - 86., mid - 15., 78., 30.],
                Action::Tool(A::Remove(slot)),
                "Remove",
                false,
            );
        }

        let mut start = top + 21.;
        if let Some((s, ns)) = m.live.tools.finish {
            let full = m.live.tools.saved.iter().all(Option::is_some);
            let tint = if full { GOLD } else { MINT };
            self.rect([saved, start, col, 67.], 8., theme::alpha(tint, 14));
            self.text(
                Body,
                &caption!("Temp ghost   ·   {}", stamp(Some(ns))),
                saved + 12.,
                start + 20.,
                tint,
            );
            self.right(Body, &caption!("{s}s left"), end - 12., start + 20., tint);
            if let Some(serial) = m.live.finish {
                self.chip(
                    m,
                    [end - 103., start + 31., 91., 26.],
                    Action::CopyLink(crate::link::Share::Finish(serial)),
                    "Copy link",
                    false,
                );
            }
            self.text(
                Small,
                if full && m.live.finish.is_some() {
                    "Slots full · clear one to save"
                } else if full {
                    "All 3 slots full — clear a slot below to save"
                } else {
                    "Save into any empty slot below"
                },
                saved + 12.,
                start + 44.,
                WHITE,
            );
            self.rect(
                [saved + 10., start + 61., (col - 20.) * s as f32 / 30., 2.],
                1.,
                tint,
            );
            start += 77.;
        }
        let rh = ((f.bottom - start) / 3.).min(90.);
        for i in 0..3 {
            let label = caption!("s{}", i + 1);
            let on = m.live.active_label(&label);
            let y = start + i as f32 * rh;
            let mid = y + (rh - 8.) / 2.;
            let rect = [saved, y, col, rh - 8.];
            self.rect(rect, 9., if on { [18, 54, 62, 240] } else { RAISED });
            self.shape(rect, 9., 1., 0., if on { MINT } else { LINE });
            self.text(Body, &label, saved + 13., mid - 10., GOLD);
            if let Some(ns) = m.live.tools.saved[i] {
                self.text(Body, &stamp(Some(ns)), saved + 40., mid - 10., WHITE);
                self.text(
                    Small,
                    self.fit(Small, &caption!("Personal  ·  {map}"), col - 228.),
                    saved + 13.,
                    mid + 11.,
                    DULL,
                );
                self.ghost_toggle(
                    m,
                    [end - 211., mid - 16., 76., 32.],
                    Action::Tool(A::Race(i)),
                    on,
                );
                self.chip(
                    m,
                    [end - 130., mid - 16., 56., 32.],
                    Action::Tool(A::Watch(i)),
                    "Spec",
                    false,
                );
                self.chip(
                    m,
                    [end - 69., mid - 16., 60., 32.],
                    Action::Tool(A::Clear(i)),
                    "Clear",
                    false,
                );
            } else {
                self.text(Body, "Empty slot", saved + 41., mid - 10., DULL);
                self.text(
                    Small,
                    "Finish a run to save here within 30s",
                    saved + 13.,
                    mid + 11.,
                    DULL,
                );
                if m.live.tools.finish.is_some() {
                    self.chip(
                        m,
                        [end - 88., mid - 16., 77., 32.],
                        Action::Tool(A::Save(i)),
                        "Save",
                        true,
                    );
                }
            }
        }
        self.tool_footer(
            m,
            f,
            "Cleared on map change or disconnect",
            "!ghost  wr / pr / #N / g1–g6 / next / s1–s3 / off",
        );
    }

    fn checkpoint_tool(&mut self, m: &mut Menu<'_>, f: Frame) {
        let n = m.live.tools.checkpoints.len();
        let full = m.live.tools.checkpoints.is_full();
        let end = f.end();
        let head = f.head;
        self.text(Label, "Checkpoints", f.x, head, WHITE);
        self.tool_tag(
            f.x + 124.,
            head,
            &caption!("{n} / 15"),
            if full { GOLD } else { MINT },
        );
        let add = [end - 319., head - 16., 123., 32.];
        if full || m.live.stance == Stance::Spectate {
            self.center(Body, "+ Save  !saveloc", add[0] + add[2] / 2., head, DULL);
        } else {
            self.chip(m, add, Action::Tool(A::Add), "+ Save  !saveloc", true);
        }
        if n > 0 {
            self.chip(
                m,
                [end - 190., head - 16., 90., 32.],
                Action::Tool(A::ClearAll),
                "Clear All",
                false,
            );
        }
        let mut y = f.top;
        if full {
            self.rect([f.x, y, f.w, 37.], 7., [59, 46, 26, 230]);
            self.text(
                Body,
                "15 / 15 full — delete a checkpoint before saving another",
                f.x + 12.,
                y + 18.,
                GOLD,
            );
            y += 48.;
        }
        let at = m.selected.min(n.saturating_sub(1));
        for (x, w, label, action, on) in [
            (0., 71., caption!("← Prev"), A::Step(false), n > 1),
            (
                77.,
                119.,
                if n > 0 {
                    caption!("Teleport #{}", at + 1)
                } else {
                    caption!("Teleport —")
                },
                A::Teleport(at),
                n > 0,
            ),
            (202., 71., caption!("Next →"), A::Step(true), n > 1),
        ] {
            if on {
                self.chip(
                    m,
                    [f.x + x, y, w, 34.],
                    Action::Tool(action),
                    &label,
                    x == 77.,
                );
            } else {
                self.center(Body, &label, f.x + x + w / 2., y + 17., DULL);
            }
        }
        self.right(Small, "Save works during a run", end, y + 9., DULL);
        self.right(Small, "Teleport enters Practice", end, y + 26., MINT);
        y += 47.;
        let stage = f.x + 61.;
        let speed = end - 263.;
        let time = end - 151.;
        self.rect([f.x, y, f.w, 32.], 6., UNDER);
        self.text(Small, "#", f.x + 14., y + 16., DULL);
        self.text(Small, "STAGE", stage, y + 16., DULL);
        self.right(Small, "SPEED", speed, y + 16., DULL);
        self.right(Small, "TIME", time, y + 16., DULL);
        y += 37.;
        let space = f.bottom - y;
        m.out.visible = (space / 38.).floor().clamp(1., 15.) as usize;
        (m.out.selected, m.out.offset) = m.bounded(m.out.visible);
        let rh = (space / m.out.visible as f32).min(45.);
        if n == 0 {
            self.center(Body, "No checkpoints yet", f.x + f.w / 2., y + 53., WHITE);
            self.center(
                Body,
                "Use !saveloc to keep this position and speed.",
                f.x + f.w / 2.,
                y + 81.,
                DULL,
            );
        }
        for i in m.out.offset..(m.out.offset + m.out.visible).min(n) {
            let cp = m.live.tools.checkpoints[i];
            let top = y + (i - m.out.offset) as f32 * rh;
            let mid = top + (rh - 3.) / 2.;
            let rect = [f.x, top, f.w - 6., rh - 3.];
            let on = m.out.selected == i;
            let hot = self.hit(m, rect, Action::Tool(A::Select(i)));
            self.rect(
                rect,
                5.,
                if on {
                    ACTIVE
                } else if hot {
                    RAISED
                } else {
                    [16, 34, 52, 224]
                },
            );
            self.text(
                Mono,
                &caption!("#{:02}", i + 1),
                f.x + 10.,
                mid,
                if on { MINT } else { DULL },
            );
            let track = course_name(m.live.tools.checkpoint_track, cp.stage);
            self.text(Body, &track, stage, mid, WHITE);
            if on {
                self.text(Small, "Active", stage + 64., mid, MINT);
            }
            self.right(Mono, &caption!("{}", cp.speed), speed, mid, WHITE);
            self.right(Mono, &stamp(Some(cp.elapsed_ns)), time, mid, WHITE);
            self.chip(
                m,
                [end - 133., mid - 14., 63., 28.],
                Action::Tool(A::Teleport(i)),
                "Tele",
                false,
            );
            self.chip(
                m,
                [end - 65., mid - 14., 52., 28.],
                Action::Tool(A::Delete(i)),
                "×",
                false,
            );
        }
        if m.out.visible < n {
            let h = space * m.out.visible as f32 / n as f32;
            self.rect(
                [end - 3., y + space * m.out.offset as f32 / n as f32, 3., h],
                1.5,
                DULL,
            );
        }
        self.tool_footer(
            m,
            f,
            "!saveloc  ·  !tele  ·  !prev  ·  !next  ·  !delsave N",
            m.live.map.as_deref().unwrap_or_default(),
        );
    }

    fn style_tool(&mut self, m: &mut Menu<'_>, f: Frame) {
        self.text(Label, "Style", f.x, f.head, WHITE);
        let scope = if m.live.current_hub || m.live.network {
            caption!("{}  ·  Ranked", m.live.name)
        } else {
            caption!("Local")
        };
        self.text(
            Body,
            self.fit(Body, &scope, f.w - 175.),
            f.x + 66.,
            f.head,
            DULL,
        );
        let styles = m.live.styles();
        m.out.visible = styles.len();
        (m.out.selected, m.out.offset) = m.bounded(m.out.visible);
        let rh = (f.bottom - f.top + 4.) / styles.len() as f32;
        for (i, &style) in styles.iter().enumerate() {
            let (label, desc) = match style {
                Style::Normal => ("Normal", "Standard movement rules"),
                Style::Scroll => ("Scroll", "Manual jump timing, no autobhop"),
                Style::Sideways => ("Sideways", "Strafe with W/S only"),
                Style::HalfSideways => ("Half-Sideways", "Diagonal W+A or W+D strafing"),
                Style::WOnly => ("W-Only", "Forward key only"),
                Style::LowGravity => ("Low-Grav", "Reduced gravity"),
            };
            let on = m.live.style == style;
            let y = f.top + i as f32 * rh;
            let mid = y + (rh - 6.) / 2.;
            let rect = [f.x, y, f.w, rh - 6.];
            let hot = self.hit(m, rect, Action::Style(style));
            self.rect(
                rect,
                8.,
                if on {
                    [17, 56, 63, 246]
                } else if hot {
                    RAISED
                } else {
                    UNDER
                },
            );
            self.shape(
                rect,
                8.,
                1.,
                0.,
                if m.out.selected == i || hot {
                    MINT
                } else {
                    LINE
                },
            );
            self.text(
                Body,
                label,
                f.x + 14.,
                mid - 9.,
                if on { MINT } else { WHITE },
            );
            self.text(Small, desc, f.x + 14., mid + 11., DULL);
            if on {
                self.tool_tag(f.end() - 80., mid, "Active", MINT);
            } else {
                self.right(
                    Body,
                    "Select",
                    f.end() - 18.,
                    mid,
                    if hot { WHITE } else { DULL },
                );
            }
        }
        self.tool_footer(m, f, "Switching style resets the timer and board", "!style");
    }
}

impl Canvas<'_> {
    fn ssj_tool(&mut self, m: &mut Menu<'_>) {
        use crate::config::Trigger;
        let cfg = m.options.profile.data.ssj;
        let [w, h] = self.size;
        let width = 480_f32.min(w - 12.);
        let y = (h * 0.07).clamp(16., 54.);
        let x = (w - width) / 2.;
        let left = x + 17.;
        let right = x + width - 17.;
        let inner = right - left;
        self.panel([x, y, width, 364.], GLASS);
        for dy in [54., 321.] {
            self.rect([x + 1., y + dy, width - 2., 1.], 0., LINE);
        }
        self.text(Time, "SSJ", left, y + 27., WHITE);
        let title = match cfg.trigger {
            Trigger::Off => caption!("Off"),
            Trigger::Every => caption!("Every jump"),
            Trigger::Jump => caption!("Jump {}", cfg.jump),
        };
        self.tool_tag(
            left + 62.,
            y + 27.,
            &title,
            if cfg.enabled() { MINT } else { DULL },
        );
        self.right(Small, "Chat only · Client", right - 107., y + 27., DULL);
        self.chip(
            m,
            [right - 93., y + 11., 93., 32.],
            Action::Back,
            "Esc  Close",
            false,
        );

        self.text(Small, "TRIGGER", left, y + 76., DULL);
        let bw = (inner - 148.) / 3.;
        for (i, (trigger, label)) in [
            (Trigger::Off, "Off"),
            (Trigger::Every, "Every"),
            (Trigger::Jump, "Jump N"),
        ]
        .into_iter()
        .enumerate()
        {
            self.chip(
                m,
                [left + bw * i as f32, y + 90., bw - 3., 34.],
                Action::Tool(A::Trigger(trigger)),
                label,
                cfg.trigger == trigger,
            );
        }
        let jump = cfg.trigger == Trigger::Jump;
        self.center(
            Label,
            &caption!("{}", cfg.jump),
            right - 65.,
            y + 107.,
            if jump { WHITE } else { SLATE },
        );
        for (x, up, label) in [(right - 130., false, "−"), (right - 36., true, "+")] {
            if jump && if up { cfg.jump < 20 } else { cfg.jump > 1 } {
                self.chip(
                    m,
                    [x, y + 90., 36., 34.],
                    Action::Tool(A::Jump(up)),
                    label,
                    false,
                );
            } else {
                self.rect([x, y + 90., 36., 34.], 6., UNDER);
                self.center(Body, label, x + 18., y + 107., SLATE);
            }
        }
        self.text(Small, "STAT TOKENS", left, y + 148., DULL);
        self.right(Small, "Own runs and spectating", right, y + 148., DULL);
        let col = (inner + 6.) / 4.;
        for (i, (name, on)) in cfg.tokens().into_iter().enumerate() {
            let tx = left + (i % 4) as f32 * col;
            let ty = y + 162. + (i / 4) as f32 * 39.;
            let rect = [tx, ty, col - 6., 33.];
            let hot = self.hit(m, rect, Action::Tool(A::Token(i)));
            self.rect(
                rect,
                6.,
                if hot {
                    RAISED
                } else if on {
                    ACTIVE
                } else {
                    UNDER
                },
            );
            self.shape(
                rect,
                6.,
                1.,
                0.,
                if on { theme::alpha(MINT, 92) } else { LINE },
            );
            self.text(
                Body,
                name,
                tx + 10.,
                ty + 16.5,
                if on || hot { WHITE } else { DULL },
            );
            self.rect(
                [tx + col - 26., ty + 13., 7., 7.],
                3.5,
                if on { MINT } else { SLATE },
            );
        }
        self.rect([left, y + 248., inner, 60.], 7., UNDER);
        self.text(Small, "CHAT OUTPUT PREVIEW", left + 12., y + 264., DULL);
        self.text(Small, "ssj", left + 12., y + 289., theme::SKY);
        if let Some(line) = cfg.preview() {
            let start = self.data.len();
            self.ssj_text(Body, &line, 0, line.as_str(), left + 49., y + 289.);
            let factor = (inner - 62.) / self.width(Body, line.as_str());
            if factor < 1. {
                self.shrink_panel(start, [left + 49., y + 289.], factor);
            }
        } else {
            let hint = if cfg.trigger == Trigger::Jump && cfg.jump == 1 && !cfg.speed {
                "Jump 1 has takeoff speed only"
            } else {
                "Select at least one stat token"
            };
            self.text(Body, hint, left + 49., y + 289., DULL);
        }
        let footer = m
            .note
            .as_ref()
            .map_or("!ssj off  ·  !ssj every  ·  !ssj 6", |n| n.0.as_str());
        self.text(
            Small,
            self.fit(Small, footer, inner - 86.),
            left,
            y + 342.,
            DULL,
        );
        self.right(Small, "Esc  Close", right, y + 342., DULL);
    }
}
