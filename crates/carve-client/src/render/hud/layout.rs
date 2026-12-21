use super::{Canvas, Color, Face::*};
use crate::{
    game::Game,
    interface::{ClientModal, Interface},
};
use arrayvec::ArrayString;
use carve_plugins::Phase;
use carve_sim::{MoveMode, buttons::*, game::Gate};
use std::fmt::Write;

use super::theme::{self, BADGE_INK as DARK, CORAL as RED, INK as PAPER, INK_2 as SUB, MINT, SAND};
const LINE: Color = theme::alpha(theme::INK_3, 60);
const KEY: Color = theme::SURFACE_HI;
const INK: Color = theme::alpha(theme::SURFACE, 242);

macro_rules! label {
    ($($arg:tt)*) => {{
        let mut s=ArrayString::<256>::new();
        let _=write!(s,$($arg)*);
        s
    }};
}

mod chat;
mod context;
#[cfg(test)]
mod geometry;
pub(super) mod scoreboard;
mod scrub;
mod spectator;
mod studio;
pub(super) mod telemetry;
use crate::interface::Scrub;
pub(crate) use scrub::Transport;

impl Canvas<'_> {
    pub(super) fn shrink_panel(&mut self, start: usize, anchor: [f32; 2], factor: f32) {
        for q in &mut self.data[start..] {
            for (axis, coordinate) in anchor.into_iter().enumerate() {
                let pivot = coordinate * self.a.scale;
                q.rect[axis] = pivot + (q.rect[axis] - pivot) * factor;
                q.rect[axis + 2] *= factor;
                if q.style[0] >= 0. {
                    q.style[axis] *= factor;
                }
            }
        }
    }

    fn modal(&mut self, rect: [f32; 4]) {
        // Modal chrome owns its contrast, including dark ink on mint.
        let halo = self.halo;
        self.halo = false;
        let [x, y, w, h] = rect;
        self.rect([x, y + 2., w, h], 10., [0, 0, 0, 42]);
        self.rect(rect, 10., INK);
        self.shape(rect, 10., 1., 0., LINE);
        self.halo = halo;
    }
    pub(super) fn mark(&mut self, x: f32, y: f32) {
        self.shape([x - 9., y - 6., 17., 5.], 1., 0., -0.8, MINT);
        self.shape([x - 9., y + 3., 17., 5.], 1., 0., 0.8, MINT);
        self.shape([x + 2., y - 2., 11., 4.], 1., 0., -0.8, PAPER);
    }
    fn rule_legend(&mut self, ui: &Interface) {
        use crate::render::actors::ZONE_KEY;
        let w = 38.
            + ZONE_KEY
                .iter()
                .map(|(name, _)| self.width(Body, name))
                .fold(0., f32::max)
            + 18.;
        let x = self.size[0] - w - 22.;
        let y = if ui.debug { 210. } else { 22. };
        let row = 27.;
        let halo = self.halo;
        self.halo = false;
        self.rect(
            [x, y, w, 18. + row * ZONE_KEY.len() as f32],
            10.,
            theme::BACKDROP,
        );
        for (i, (name, color)) in ZONE_KEY.into_iter().enumerate() {
            let cy = y + 9. + row * (i as f32 + 0.5);
            self.rect([x + 16., cy - 5., 10., 10.], 3., color);
            self.text(Body, name, x + 38., cy, PAPER);
        }
        self.halo = halo;
    }
    pub(super) fn message(&mut self, g: &Game, ui: &Interface) {
        let running =
            g.view.hud.phase == Phase::Running && g.view.hud.watching.is_none() && !ui.in_studio();
        use carve_net::NoticeTone;
        let h = self.size[1];
        let x = self.anchor(ui, 0.025);
        let limit = (ui.options.safe_zone.width(self.size) * 0.31).min(510.);
        let mut bottom = h * 0.94;
        if let Some(top) = Scrub::top(g, ui, self.size) {
            bottom = bottom.min(top - 12.);
        }
        let top = (bottom - h * 0.22).max(0.);
        if ui.in_studio() {
            self.field = Some([x, bottom - 26., limit, 26.]);
            self.text(Body, "kuro", x, bottom - 13., theme::SKY);
            self.text(Body, "clean ramp entry", x + 48., bottom - 13., SUB);
            return;
        }
        for line in ui.recent(running) {
            let start = self.data.len();
            if bottom < top + 22. {
                break;
            }
            if line.span.channel != carve_net::chat::SYSTEM {
                bottom -= self.chat_line(ui, line, [x, bottom, limit, top]);
                self.opacity(start, line.life.as_secs_f32().min(1.));
                continue;
            }
            let ink = match line.tone {
                NoticeTone::Error | NoticeTone::Critical => RED,
                NoticeTone::Vote | NoticeTone::MapChange => theme::AMBER,
                NoticeTone::Reply => SUB,
                _ => PAPER,
            };
            let mut s = line.as_str();
            let mut rows = [""; 5];
            let mut count = 0;
            for row in &mut rows {
                if s.is_empty() || bottom - (count + 1) as f32 * 21. < top {
                    break;
                }
                let mut piece = self.fit(Body, s, limit);
                if piece.len() != s.len()
                    && let Some((head, _)) = piece.rsplit_once(' ')
                    && !head.is_empty()
                {
                    piece = head;
                }
                *row = piece;
                count += 1;
                s = s[piece.len()..].trim_start();
            }
            bottom -= count as f32 * 21.;
            for (i, text) in rows[..count].iter().enumerate() {
                self.text(Body, text, x, bottom + 11. + 21. * i as f32, ink);
            }
            self.opacity(start, line.life.as_secs_f32().min(1.));
        }
    }
    fn inspector(&mut self, g: &Game, ui: &Interface) {
        let i = ui.inspection(g);
        if !i.probe && !i.clips && !i.triggers && !i.push {
            return;
        }
        let x = self.anchor(ui, 0.025);
        let y = if g.view.hud.watching.is_some() {
            132.
        } else {
            77.
        };
        let mut top = label!("");
        let mut detail = label!("");
        if i.probe {
            if let Some(hit) = i.hit {
                top = label!("PROBE    {}   ·   {}", hit.contents, hit.surface);
                detail = match hit.normal_z {
                    Some(z) => label!(
                        "{:.1} u   ·   {:.1} deg   ·   Normal Z {:+.3}",
                        hit.distance,
                        z.acos().to_degrees(),
                        z
                    ),
                    None => label!("Inside solid"),
                };
            } else {
                top = label!("PROBE    No hit");
            }
        }
        let key = [
            (i.clips, "Clip", [255, 88, 232, 255]),
            (i.triggers, "Teleport", RED),
            (i.push || i.triggers, "Push", [59, 245, 255, 255]),
            (i.triggers, "Hurt", SAND),
        ];
        let tags: f32 = key
            .iter()
            .filter(|v| v.0)
            .map(|v| self.width(Small, v.1) + 22.)
            .sum();
        let width = self
            .width(Body, &top)
            .max(self.width(Small, &detail))
            .max(tags);
        let lines = [!top.is_empty(), !detail.is_empty(), tags > 0.]
            .into_iter()
            .filter(|v| *v)
            .count();
        let halo = self.halo;
        self.halo = false;
        self.rect([x, y, width + 24., 14. + lines as f32 * 20.], 9., INK);
        let mut row = y + 17.;
        for (f, text, tone) in [(Body, &top, PAPER), (Small, &detail, SUB)] {
            if !text.is_empty() {
                self.text(f, text, x + 12., row, tone);
                row += 20.;
            }
        }
        let mut left = x + 12.;
        for (visible, name, color) in key {
            if visible {
                self.rect([left, row - 3., 6., 6.], 2., color);
                self.text(Small, name, left + 10., row, PAPER);
                left += self.width(Small, name) + 22.;
            }
        }
        self.halo = halo;
    }

    fn performance(&mut self, g: &Game, ui: &Interface) {
        let position = g.motion.cadence.position;
        let stats = &ui.diagnostics;
        let x = self.size[0] - 22.;
        let fps = if stats.fps > 0. {
            label!("{:.0}", stats.fps)
        } else {
            label!("—")
        };
        let first = label!(
            "{} fps   {} draws   {:.2} Hz",
            fps,
            stats.draws,
            1. / g.physics.rate.dt()
        );
        let pos = label!("{:.1}  {:.1}  {:.1}", position.x, position.y, position.z);
        let net = if let Some((stats, age)) = stats.network {
            label!(
                "UDP   {} ms old   {} rewinds",
                age.as_millis(),
                stats.corrections
            )
        } else {
            label!("LOCAL   tick {}   {} stalls", stats.ticks, stats.stalls)
        };
        self.right(Mono, &first, x - 16., 43., PAPER);
        self.right(Mono, &pos, x - 16., 65., SUB);
        self.right(Mono, &net, x - 16., 87., MINT);
        let [frame, input, acquire] = stats.p99_ms;
        let replayed = stats.network.map_or(0, |(s, _)| s.replayed);
        for (i, line) in [
            label!("Frame p99 {frame:.2} ms   Acquire wait p99 {acquire:.2} ms"),
            label!("Input → prepare p99 {input:.2} ms"),
            label!(
                "Catch-up ticks {}   Camera cuts {}",
                stats.catch_up,
                stats.camera_cuts
            ),
            label!(
                "Prediction correction {:.2} u   Replayed commands {replayed}",
                stats.correction_units
            ),
        ]
        .into_iter()
        .enumerate()
        {
            self.right(Mono, &line, x - 16., 109. + i as f32 * 22., SUB);
        }
    }

    fn zone_editor(&mut self, ui: &Interface) {
        use crate::interface::zone_editor::Stage;
        let editor = &ui.zone;
        let (title, hint) = if let Some((draft, _)) = editor.preview() {
            let z = draft.zone;
            let size = z.bounds.max - z.bounds.min;
            let mut title = label!("{:?}", z.kind);
            if z.number != 0 || z.branch != 0 {
                let _ = write!(title, " {}", z.number);
                if z.branch != 0 {
                    let _ = write!(title, ".{}", z.branch);
                }
            }
            let _ = write!(
                title,
                "   ·   Track {}   ·   {} × {} × {} u",
                z.track, size.x, size.y, size.z
            );
            if z.speed_limit > 0. || z.meta.phys_clamp > 0. {
                let _ = write!(title, "   ·   Limit {}", z.speed_limit);
                if z.meta.phys_clamp > 0. {
                    let _ = write!(title, "/{}", z.meta.phys_clamp);
                }
            }
            let hint = if editor.saving() {
                "Saving…"
            } else {
                match draft.stage {
                    Stage::First => "Click for corner 1   ·   !zone p1 feet",
                    Stage::Second(_) => "Click for corner 2   ·   !zone p2 feet",
                    Stage::Locked if z.kind.movement() => "Wheel or +/− to resize   ·   !zone save",
                    Stage::Locked if z.spawn.is_some() => {
                        "Wheel or +/− to resize   ·   Spawn set   ·   !zone save"
                    }
                    Stage::Locked => "Wheel or +/− to resize   ·   !zone spawn   ·   !zone save",
                }
            };
            (title, hint)
        } else {
            (
                label!("Zone editor   ·   Aim at a surface"),
                "Use !zone p1 feet or !zone p2 feet",
            )
        };
        let line = label!(
            "Face {}   ·   Snap {}   ·   Step {}   ·   !zone undo   ·   Esc cancels",
            editor.face_name(),
            editor.snap,
            editor.step
        );
        let w = self
            .width(Body, &title)
            .max(self.width(Small, hint))
            .max(self.width(Small, &line))
            .min(self.size[0] - 56.);
        let x = self.size[0] * 0.5;
        let y = self.size[1] * 0.06;
        self.scrim([x - w * 0.5 - 16., y - 17., w + 32., 78.]);
        self.center(Body, self.fit(Body, &title, w), x, y, MINT);
        self.center(Small, self.fit(Small, hint, w), x, y + 22., PAPER);
        self.center(Small, self.fit(Small, &line, w), x, y + 43., SUB);
    }

    fn anchor(&self, ui: &Interface, fraction: f32) -> f32 {
        self.size[0] * 0.5 + ui.options.safe_zone.width(self.size) * (fraction - 0.5)
    }
    pub(super) fn layout(&mut self, g: &Game, ui: &Interface, frame: &mut super::FrameGeometry) {
        let boxes = &mut frame.boxes;
        use crate::interface::studio::Region as R;
        let [w, h] = self.size;
        let m = &ui.mode_hud;
        let board = g.controls.scores() && g.controls.modal() == ClientModal::Play;
        if ui.cinema() {
            if board {
                frame.scores = Some(self.standings(g, ui));
                frame.transport = self.dock(g, ui);
                return;
            }
            if ui.zone.active() && g.controls.modal() == ClientModal::Play {
                self.zone_editor(ui);
            }
            self.halo = false;
            match g.controls.modal() {
                ClientModal::Chat => self.chat_panel(ui),
                ClientModal::Console => {
                    self.console(&ui.text, ui.options.console_height, Some(g.mode()))
                }
                ClientModal::Play | ClientModal::Studio | ClientModal::Lobby => {}
            }
            return;
        }
        let r = telemetry::Readings::new(g, ui);
        let watching = r.watch;
        if w < 629. || h < 315. {
            if ui.crosshair && !watching {
                self.reticle(ui.options.reticle, [w * 0.5, h * 0.5], 1.);
            }
            return;
        }
        if g.controls.modal() == ClientModal::Lobby {
            return;
        }
        let preview = ui.in_studio();
        let editing = matches!(g.controls.modal(), ClientModal::Chat | ClientModal::Console);
        let peek = ui.flow.peek();
        if m.show_timer {
            self.group(ui, boxes, R::Timer, |c| c.timer(&r, g));
        }
        if m.show_speed {
            self.group(ui, boxes, R::Speed, |c| c.speed(&r, g, ui));
        }
        if m.show_vz {
            self.group(ui, boxes, R::Vertical, |c| c.vertical(&r, g, ui));
        }
        if m.show_state {
            self.group(ui, boxes, R::State, |c| c.state(&r, g, ui));
        }
        if m.show_split {
            self.group(ui, boxes, R::Split, |c| c.split(&r, ui));
        }
        if !board && (m.show_actions || m.show_turn) {
            let (pad, rail) = self.lane(ui, watching);
            let surf = r.mode == carve_sim::Mode::Surf;
            if m.show_actions {
                self.group(ui, boxes, R::Actions, |c| c.pad(surf, r.buttons, pad));
            }
            if m.show_turn {
                self.group(ui, boxes, R::Turn, |c| c.turn(surf, r.turn, rail));
            }
        }
        if watching {
            if m.show_stage || m.show_sync {
                self.group(ui, boxes, R::Stage, |c| c.stage_sync(&r, ui));
            }
            if !board && m.show_context {
                self.group(ui, boxes, R::Card, |c| c.watch_context(g, ui));
            }
        } else {
            if !board && m.show_weapon {
                self.group(ui, boxes, R::Weapon, |c| c.weapon(g, ui));
            }
            if m.show_sync && !editing {
                self.group(ui, boxes, R::Sync, |c| c.stage_sync(&r, ui));
            }
        }
        if !watching && !board && m.show_widgets && !editing {
            self.group(ui, boxes, R::Widgets, |c| c.widgets(g, ui));
        }
        if !preview && !board && ui.debug && w >= 940. && (watching || peek == 0.) {
            self.performance(g, ui);
        }
        if g.controls.modal() == ClientModal::Play || preview {
            if !board && watching {
                frame.transport = self.dock(g, ui);
            }
            if !board && m.show_chat {
                let start = self.data.len();
                self.group(ui, boxes, R::Chat, |c| c.message(g, ui));
                if let Some(top) = Scrub::top(g, ui, self.size) {
                    // A custom Studio offset or scale also has to clear the
                    // transport. Include the glyph halo in the bottom edge.
                    let mut edge = (top - 12.) * self.a.scale;
                    let limit = edge;
                    for q in &self.data[start..] {
                        edge = edge.max(q.rect[1] + q.rect[3] * 0.5);
                    }
                    if edge > limit {
                        for q in &mut self.data[start..] {
                            q.rect[1] -= (edge - limit).ceil();
                        }
                    }
                }
            }
            if !preview && !board {
                self.inspector(g, ui);
            }
            if !preview && !board && ui.zones_visible() && w >= 890. {
                self.rule_legend(ui);
            }
            if ui.crosshair && !watching {
                self.reticle(ui.options.reticle, [w * 0.5, h * 0.5], 1.);
            }
        }
        if board {
            frame.scores = Some(self.standings(g, ui));
            frame.transport = self.dock(g, ui);
            return;
        }
        if g.controls.modal() == ClientModal::Play
            && let Some(finish) = ui.finish.centered(g.controls.scores())
        {
            self.finish(g, finish);
        }
        if ui.zone.active() && g.controls.modal() == ClientModal::Play {
            self.zone_editor(ui);
        }
        self.halo = false;
        if preview {
            self.studio(ui, boxes);
            return;
        }
        match g.controls.modal() {
            ClientModal::Lobby | ClientModal::Studio => {}
            ClientModal::Console => {
                self.console(&ui.text, ui.options.console_height, Some(g.mode()))
            }
            ClientModal::Chat => self.chat_panel(ui),
            ClientModal::Play => {}
        }
    }
    pub(super) fn confirmation(&mut self, prompt: Option<crate::interface::Confirmation>) {
        use crate::interface::Confirmation;
        let Some(prompt) = prompt else { return };
        let [w, h] = self.size;
        let x = w * 0.5;
        let y = h * 0.20;
        self.halo = false;
        match prompt {
            Confirmation::Repeat => {
                self.rect([x - 150., y - 25., 300., 50.], 8., INK);
                self.center(Small, "Deep run active", x, y - 10., theme::AMBER);
                self.center(
                    Small,
                    "Repeat within 3s to leave this run",
                    x,
                    y + 9.,
                    PAPER,
                );
            }
            Confirmation::PressAgain => {
                self.rect([x - 130., y - 18., 260., 36.], 8., INK);
                self.center(Small, "Press again within 1.5s", x, y, PAPER);
            }
            Confirmation::Hold(progress) => {
                self.rect([x - 115., y - 18., 230., 36.], 8., INK);
                self.center(Small, "Hold or press again", x + 12., y, PAPER);
                let point = |t: f32| {
                    let (s, c) = (t * std::f32::consts::TAU).sin_cos();
                    [x - 94. + 9. * s, y - 9. * c]
                };
                self.shape([x - 104., y - 10., 20., 20.], 10., 2., 0., LINE);
                for i in 0..(progress * 24.).ceil() as usize {
                    self.line(
                        point(i as f32 / 24.),
                        point(((i + 1) as f32 / 24.).min(progress)),
                        2.,
                        theme::AMBER,
                    );
                }
            }
        }
    }
}
impl Canvas<'_> {
    pub(super) fn console(
        &mut self,
        pane: &crate::interface::TextPane,
        height: crate::config::Height,
        mode: Option<carve_sim::Mode>,
    ) {
        let [w, h] = self.size;
        let [x, y, width, panel_h] = crate::chat::Geometry::console([w, h], height).rect;
        self.modal([x, y, width, panel_h]);
        {
            self.text(Body, "Console", x + 18., y + 24., MINT);
            let tip = if pane.scroll > 0 {
                label!(
                    "{} earlier     PgDn   Newer     Ctrl+H   {:?}",
                    pane.scroll,
                    height
                )
            } else if width > 530. {
                label!("Tab   Complete     ↑ ↓   History     Ctrl+H   {:?}", height)
            } else {
                label!("Ctrl+H   {:?}", height)
            };
            self.right(Small, &tip, x + width - 18., y + 24., SUB);
            self.rect([x + 17., y + 47., width - 34., 1.], 0., LINE);
            self.rect([x + 17., y + panel_h - 53., width - 34., 1.], 0., LINE);
            let mut ty = y + panel_h - 75.;
            if pane.log.is_empty() {
                for msg in [
                    "Type !help for commands.",
                    "Use !r to restart, !save to mark a spot and !tele to return.",
                ] {
                    self.text(Mono, self.fit(Mono, msg, width - 40.), x + 18., ty, SUB);
                    ty -= 23.;
                }
            }
            let start = self.data.len();
            let offset = pane.scroll_offset();
            for (index, line) in pane.log.iter().rev().skip(offset as usize).enumerate() {
                let mut pieces = [""; 8];
                let mut input = line.as_str();
                let mut n = 0;
                for piece in &mut pieces {
                    if input.is_empty() {
                        break;
                    }
                    *piece = self.fit(Mono, input, width - 40.);
                    if piece.len() < input.len()
                        && let Some((head, _)) = piece.rsplit_once(' ')
                        && !head.is_empty()
                    {
                        *piece = head;
                    }
                    input = input[piece.len()..].trim_start();
                    n += 1;
                }
                if index == 0 {
                    ty += offset.fract() * n as f32 * 23.;
                }
                for piece in pieces[..n].iter().rev() {
                    if ty < y + 40. {
                        break;
                    }
                    let color = match line.tone {
                        carve_net::NoticeTone::Critical | carve_net::NoticeTone::Error => RED,
                        carve_net::NoticeTone::PB | carve_net::NoticeTone::WR => MINT,
                        carve_net::NoticeTone::Reply => theme::SKY,
                        carve_net::NoticeTone::Vote | carve_net::NoticeTone::MapChange => SAND,
                        _ => PAPER,
                    };
                    self.text(Mono, piece, x + 18., ty, color);
                    ty -= 23.;
                }
                if ty < y + 40. {
                    break;
                }
            }
            self.crop_lines(start, y + 53., y + panel_h - 60.);
        }
        self.text_entry(pane, [x, y + panel_h - 27., width], ">");
        if let Some(hint) = pane.command_hint(mode) {
            let at = x + 49. + self.width(Mono, &pane.input);
            if at < x + width - 120. {
                self.text(
                    Small,
                    self.fit(Small, &hint, x + width - 25. - at),
                    at,
                    y + panel_h - 27.,
                    SUB,
                );
            }
        }
    }

    fn text_entry(
        &mut self,
        pane: &crate::interface::TextPane,
        [x, cy, width]: [f32; 3],
        prompt: &str,
    ) {
        self.text(Body, prompt, x + 18., cy, MINT);
        let tx = x + 32. + self.width(Body, prompt);
        let (mut text, suffix, selected) = pane.spans();
        let mut limit = x + width - tx - 28.;
        if let Some((index, total)) = pane.matches() {
            let tip = if total > 0 {
                label!("{index} / {total}")
            } else {
                label!("No match")
            };
            self.right(Small, &tip, x + width - 18., cy, SUB);
            limit -= self.width(Small, &tip) + 18.;
        }
        let mut length = self.width(Mono, text);
        while length > limit {
            let Some(c) = text.chars().next() else {
                break;
            };
            text = &text[c.len_utf8()..];
            length -= self.a.glyph(Mono, c).advance / self.a.scale;
        }
        if selected {
            self.rect([tx - 2., cy - 11., length + 4., 22.], 2., [25, 76, 80, 255]);
        }
        self.text(Mono, text, tx, cy, PAPER);
        let rest = self.fit(Mono, suffix, limit - length - 4.);
        self.text(Mono, rest, tx + length + 4., cy, PAPER);
        self.rect([tx + length + 2., cy - 9., 2., 18.], 0.5, MINT);
    }
}
