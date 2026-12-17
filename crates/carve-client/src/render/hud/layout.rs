use super::{Canvas, Color, Face::*};
use crate::{
    game::Game,
    interface::{Interface, Panel},
};
use arrayvec::ArrayString;
use carve_plugins::{Phase, Time as DurationText};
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

mod context;
mod scoreboard;
mod ssj;
mod worlds;
pub use worlds::{WorldPage, world_item};
mod chat;
mod group;
mod scrub;
mod studio;
mod telemetry;
pub use scrub::Scrub;

pub fn plugin_item([w, h]: [f32; 2], [x, y]: [f32; 2]) -> Option<u8> {
    if w < 630. || h < 315. || !(34. ..346.).contains(&x) {
        return None;
    }
    let height = (h - 24.).min(355.);
    let v = y - (h - height) * 0.5;
    if (73. ..height - 49.).contains(&v) {
        return Some((((v - 73.) * 6. / (height - 122.)) as u8).min(5) + 1);
    }
    if (height - 49. ..height).contains(&v) {
        return Some(7 + ((x - 34.) / 104.) as u8);
    }
    None
}

impl Canvas<'_> {
    fn modal(&mut self, rect: [f32; 4]) {
        // Modal chrome owns its contrast, including dark ink on mint.
        self.halo = false;
        let [x, y, w, h] = rect;
        self.rect([x, y + 2., w, h], 10., [0, 0, 0, 42]);
        self.rect(rect, 10., INK);
        self.shape(rect, 10., 1., 0., LINE);
    }
    pub(super) fn mark(&mut self, x: f32, y: f32) {
        self.shape([x - 9., y - 6., 17., 5.], 1., 0., -0.8, MINT);
        self.shape([x - 9., y + 3., 17., 5.], 1., 0., 0.8, MINT);
        self.shape([x + 2., y - 2., 11., 4.], 1., 0., -0.8, PAPER);
    }
    fn rule_legend(&mut self, ui: &Interface) {
        let x = self.size[0] - 200.;
        let y = if ui.debug { 119. } else { 22. };
        for (i, (name, color)) in [
            ("AutoBhop", [59, 245, 255, 255]),
            ("NoBhop", [255, 79, 107, 255]),
            ("AntiPrespeed", [255, 155, 53, 255]),
        ]
        .into_iter()
        .enumerate()
        {
            let cy = y + 25. + 29. * i as f32;
            self.rect([x + 18., cy - 5., 10., 10.], 3., color);
            self.text(Body, name, x + 40., cy, PAPER);
        }
    }
    fn plugin_menu(&mut self, m: &carve_net::menu::Menu, g: &Game) {
        use carve_net::menu::Kind;
        let (title, shortcut) = match m.kind {
            Kind::Records => ("World records", "Your personal best"),
            Kind::Styles => ("Movement style", "Reset to Normal"),
            Kind::Maps => ("Map rotation", "Current map info"),
            Kind::Ssj => ("Speed per jump", "Reset SSJ"),
            Kind::Extension => ("Event controls", "Close"),
        };
        let width = 334.;
        let h = (self.size[1] - 24.).min(355.);
        let y = (self.size[1] - h) * 0.5;
        let x = 22.;
        self.modal([x, y, width, h]);
        self.text(Label, title, x + 19., y + 26., PAPER);
        self.right(
            Small,
            &label!("{} / {}", m.page, m.pages),
            x + width - 19.,
            y + 26.,
            MINT,
        );
        let hud = g.view.hud;
        let track = if hud.single_stage {
            label!("STAGE {}", hud.stage)
        } else if hud.track == 0 {
            label!("MAIN")
        } else {
            label!("BONUS {}", hud.track)
        };
        self.text(
            Small,
            &label!("{track}    /    {}", style(g)),
            x + 19.,
            y + 53.,
            SUB,
        );
        self.rect([x + 17., y + 73., width - 34., 1.], 0., LINE);
        let row = (h - 122.) / 6.;
        if m.rows.is_empty() {
            self.center(
                Body,
                "No times yet",
                x + width * 0.5,
                y + 73. + 2.5 * row,
                SUB,
            );
        }
        for k in 1..=6 {
            let (name, detail) = if k == 6 {
                (shortcut, "")
            } else if let Some(r) = m.rows.get(k - 1) {
                (r.label.as_str(), r.detail.as_str())
            } else {
                continue;
            };
            let cy = y + 73. + (k as f32 - 0.5) * row;
            self.rect([x + 17., cy - 11., 22., 22.], 5., KEY);
            self.center(Small, &label!("{k}"), x + 28., cy, PAPER);
            let detail = self.fit(Mono, detail, 119.);
            self.text(
                Body,
                self.fit(Body, name, width - 83. - self.width(Mono, detail)),
                x + 51.,
                cy,
                if k == 6 { SUB } else { PAPER },
            );
            self.right(
                Mono,
                detail,
                x + width - 18.,
                cy,
                if k == 1 && m.page == 1 { MINT } else { SUB },
            );
        }
        self.rect([x + 17., y + h - 49., width - 34., 1.], 0., LINE);
        for (i, word) in ["Back", "Next", "Close"].into_iter().enumerate() {
            let k = i as u8 + 7;
            let tx = x + 18. + i as f32 * 104.;
            let color = if m.allows(k) {
                MINT
            } else {
                [120, 136, 157, 255]
            };
            self.text(Small, &label!("{k}"), tx, y + h - 25., color);
            self.text(
                Body,
                word,
                tx + 18.,
                y + h - 25.,
                if m.allows(k) { PAPER } else { color },
            );
        }
    }
    fn message(&mut self, ui: &Interface) {
        use carve_net::NoticeTone;
        let h = self.size[1];
        let x = self.anchor(ui, 0.025);
        let limit = (ui.options.safe_zone.width(self.size) * 0.31).min(510.);
        let top = h * 0.70;
        let mut bottom = h * 0.87;
        if ui.studio.active && ui.recent().next().is_none() {
            self.text(Body, "Chat", x, bottom - 12., SUB);
        }
        for line in ui.recent() {
            if bottom < top + 22. {
                break;
            }
            if line.span.channel != carve_net::chat::SYSTEM {
                bottom -= self.chat_line(ui, line, [x, bottom, limit, top]);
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
        }
    }
    fn performance(&mut self, g: &Game, ui: &Interface) {
        let v = g.view.player;
        let x = self.size[0] - 22.;
        let fps = if ui.fps > 0. {
            label!("{:.0}", ui.fps)
        } else {
            label!("—")
        };
        let first = label!(
            "{} fps   {} draws   {:.2} Hz",
            fps,
            ui.draws,
            1. / g.physics.rate.dt()
        );
        let pos = label!(
            "{:.1}  {:.1}  {:.1}",
            v.position.x,
            v.position.y,
            v.position.z
        );
        let net = if let Some((stats, age)) = ui.network {
            label!(
                "UDP   {} ms old   {} rewinds",
                age.as_millis(),
                stats.corrections
            )
        } else {
            label!("LOCAL   tick {}   {} stalls", g.ticks, g.stalls)
        };
        self.right(Mono, &first, x - 16., 43., PAPER);
        self.right(Mono, &pos, x - 16., 65., SUB);
        self.right(Mono, &net, x - 16., 87., MINT);
    }

    fn anchor(&self, ui: &Interface, fraction: f32) -> f32 {
        self.size[0] * 0.5 + ui.options.safe_zone.width(self.size) * (fraction - 0.5)
    }
    pub(super) fn layout(
        &mut self,
        g: &Game,
        ui: &Interface,
        keys: &[String; 6],
        boxes: &mut crate::interface::studio::Regions,
    ) {
        use crate::interface::studio::Region as R;
        let [w, h] = self.size;
        let m = &ui.mode_hud;
        if w < 630. || h < 315. {
            if ui.hud && ui.crosshair && m.show_crosshair {
                self.reticle(ui.options.reticle, [w * 0.5, h * 0.5], 1.);
            }
            return;
        }
        if ui.panel == Panel::Menu {
            self.menu(ui, g);
            return;
        }
        if g.controls.scores
            && ui.worlds_open
            && ui.panel == Panel::Play
            && let Some(page) = WorldPage::new(g, ui.world_page)
        {
            self.worlds(
                page,
                g.server_info().map_or("Carve Hub", |s| s.name.as_str()),
            );
            return;
        }
        let preview = ui.studio.active;
        let peek = ui.flow.peek();
        if ui.hud || peek > 0. {
            if m.show_context {
                self.group(ui, boxes, R::Card, |c| c.card(g, ui));
            }
            if m.show_standings && peek > 0. {
                self.group(ui, boxes, R::Standings, |c| c.standings(g, ui));
            }
        }
        if ui.hud {
            if m.show_timer {
                self.group(ui, boxes, R::Timer, |c| c.timer(g, ui));
            }
            if m.show_speed {
                self.group(ui, boxes, R::Speed, |c| c.speed(g, ui));
            }
            if m.show_vz {
                self.group(ui, boxes, R::Vertical, |c| c.vertical(g, ui));
            }
            if m.show_weapon {
                self.group(ui, boxes, R::Weapon, |c| c.weapon(g, ui));
            }
            if m.show_state {
                self.group(ui, boxes, R::State, |c| c.state(g, ui));
            }
            if m.show_finish {
                self.group(ui, boxes, R::Finish, |c| c.finish(g, ui));
            }
            if m.show_split {
                self.group(ui, boxes, R::Split, |c| c.split(g, ui));
            }
            if m.show_ssj {
                self.group(ui, boxes, R::Ssj, |c| c.history(g, ui));
            }
            if m.show_keypresses || g.view.hud.watching.is_some() {
                self.group(ui, boxes, R::Keys, |c| c.keys(g, ui, keys));
            }
            if m.show_saves {
                self.group(ui, boxes, R::Saves, |c| c.saves(g, ui));
            }
            if (m.show_sync || m.show_jumps) && !m.show_ssj {
                self.group(ui, boxes, R::Stats, |c| c.stats(g, ui));
            }
            self.group(ui, boxes, R::Trainer, |c| c.widgets(g, ui));
            if ui.debug && w >= 940. && peek == 0. {
                self.performance(g, ui);
            }
            if ui.panel == Panel::Play {
                if g.menu().is_none() {
                    if m.show_group && peek == 0. {
                        self.group(ui, boxes, R::Group, |c| c.group_bar(g, ui));
                    }
                    if let Some(t) = g.view.playback {
                        self.scrub(t);
                    } else if m.show_chat {
                        self.group(ui, boxes, R::Chat, |c| c.message(ui));
                    }
                }
                if ui.zones && w >= 890. {
                    self.rule_legend(ui);
                }
                if ui.crosshair && m.show_crosshair {
                    self.group(ui, boxes, R::Crosshair, |c| {
                        c.reticle(ui.options.reticle, [w * 0.5, h * 0.5], 1.)
                    });
                }
            }
        }
        self.halo = false;
        if preview {
            self.studio(ui, boxes);
            return;
        }
        match ui.panel {
            Panel::Menu => {}
            Panel::Console => self.console(ui),
            Panel::Chat => self.chat_panel(ui),
            Panel::Play => {
                if let Some(menu) = g.menu() {
                    self.plugin_menu(menu, g);
                }
            }
        }
        if let Some(progress) = ui.protection.progress(std::time::Instant::now()) {
            self.hold(progress);
        }
    }
    pub(super) fn hold(&mut self, progress: f32) {
        let [w, h] = self.size;
        let x = w * 0.5;
        let y = h * 0.20;
        self.rect([x - 99., y - 17., 198., 36.], 8., INK);
        self.center(Small, "Hold to leave this run", x, y - 2., PAPER);
        self.rect([x - 85., y + 11., 170., 2.], 1., LINE);
        self.rect([x - 85., y + 11., 170. * progress, 2.], 1., theme::AMBER);
    }
}
fn style(g: &Game) -> &'static str {
    use carve_sim::Style::*;
    match g.view.player.style {
        Normal => "NORMAL",
        Scroll => "SCROLL",
        Sideways => "SW",
        HalfSideways => "HSW",
        WOnly => "W-ONLY",
        LowGravity => "LOW-GRAV",
    }
}

const MENU_TOP: f32 = -96.;
const ROW: f32 = 37.;
pub fn menu_item([w, h]: [f32; 2], x: f32, y: f32) -> Option<usize> {
    let dy = y - (0.5 * h + MENU_TOP);
    ((x - 0.5 * w).abs() <= 150. && (0. ..7. * ROW).contains(&dy)).then_some((dy / ROW) as usize)
}

impl Canvas<'_> {
    fn menu(&mut self, ui: &Interface, g: &Game) {
        let [w, h] = self.size;
        let x = 0.5 * w;
        let y = 0.5 * h;
        self.rect([0., 0., w, h], 0., [0, 6, 14, 145]);
        self.modal([x - 172., y - 180., 344., 360.]);
        let title = if ui.pointer_error {
            "Pointer released"
        } else if g.server_info().is_some() {
            "Connected"
        } else {
            "Paused"
        };
        self.mark(x - 135., y - 144.);
        self.text(Label, title, x - 109., y - 144., PAPER);
        self.right(
            Small,
            if g.server_info().is_some() {
                "UDP"
            } else {
                "LOCAL"
            },
            x + 144.,
            y - 144.,
            MINT,
        );
        self.rect([x - 146., y - 110., 292., 1.], 0., LINE);
        let zones = if ui.zones { "Hide zones" } else { "Show zones" };
        let resume = if ui.pointer_error {
            "Retry capture"
        } else {
            "Resume"
        };
        for (i, (text, key)) in [
            (resume, "ESC"),
            ("Restart", "F1"),
            (zones, "F8"),
            ("Console", "`"),
            ("Settings", "S"),
            ("Disconnect", "D"),
            ("Quit", "Q"),
        ]
        .into_iter()
        .enumerate()
        {
            let cy = y + MENU_TOP + ROW * (i as f32 + 0.5);
            let highlight = i == ui.menu;
            if highlight {
                self.rect([x - 150., cy - 17., 300., 34.], 6., MINT);
            }
            self.text(
                Body,
                text,
                x - 135.,
                cy,
                if highlight { DARK } else { PAPER },
            );
            self.right(Small, key, x + 134., cy, if highlight { DARK } else { SUB });
        }
    }

    pub(super) fn console(&mut self, ui: &Interface) {
        let [w, h] = self.size;
        let full = ui.panel == Panel::Console;
        let x = 22.;
        let width = (w - 2. * x).min(682.);
        let height = if full {
            (h - 200.).clamp(156., 410.)
        } else {
            56.
        };
        let y = if full { (h - height) * 0.46 } else { h - 183. };
        self.modal([x, y, width, height]);
        if full {
            self.text(Body, "Console", x + 18., y + 24., MINT);
            let tip = if ui.text.scroll > 0 {
                label!("{} earlier    PgDn   Newer", ui.text.scroll)
            } else {
                label!("Tab   Complete     ↑ ↓   History     Esc   Close")
            };
            self.right(Small, &tip, x + width - 18., y + 24., SUB);
            self.rect([x + 17., y + 47., width - 34., 1.], 0., LINE);
            self.rect([x + 17., y + height - 53., width - 34., 1.], 0., LINE);
            let mut ty = y + height - 75.;
            if ui.text.log.is_empty() {
                for msg in [
                    "Type !help for commands.",
                    "Use !r to restart, !save to mark a spot and !tele to return.",
                ] {
                    self.text(Mono, self.fit(Mono, msg, width - 40.), x + 18., ty, SUB);
                    ty -= 23.;
                }
            }
            for line in ui.text.log.iter().rev().skip(ui.text.scroll) {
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
                for piece in pieces[..n].iter().rev() {
                    if ty < y + 64. {
                        break;
                    }
                    self.text(Mono, piece, x + 18., ty, PAPER);
                    ty -= 23.;
                }
                if ty < y + 64. {
                    break;
                }
            }
        }
        self.text_entry(ui, [x, y + height - 27., width], ">");
    }

    fn text_entry(&mut self, ui: &Interface, [x, cy, width]: [f32; 3], prompt: &str) {
        self.text(Body, prompt, x + 18., cy, MINT);
        let tx = x + 32. + self.width(Body, prompt);
        let (mut text, suffix, selected) = ui.text.spans();
        let mut limit = x + width - tx - 28.;
        if let Some((index, total)) = ui.matches() {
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
