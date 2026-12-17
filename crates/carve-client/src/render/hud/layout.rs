use super::{Canvas, Color, Face::*};
use crate::{
    game::Game,
    interface::{Interface, Panel},
};
use arrayvec::ArrayString;
use carve_plugins::{Phase, Time as DurationText};
use carve_sim::{
    MoveMode,
    buttons::*,
    game::{Comparison, Gate},
};
use std::fmt::Write;

const PAPER: Color = [248, 251, 255, 255];
const SUB: Color = [180, 197, 211, 255];
const MINT: Color = [88, 239, 201, 255];
const SAND: Color = [255, 207, 122, 255];
const RED: Color = [255, 127, 116, 255];
const INK: Color = [7, 14, 24, 239];
const LINE: Color = [165, 194, 221, 45];
const KEY: Color = [52, 67, 84, 255];
const DARK: Color = [10, 24, 35, 255];

macro_rules! label {
    ($($arg:tt)*) => {{
        let mut s=ArrayString::<256>::new();
        let _=write!(s,$($arg)*);
        s
    }};
}

mod scoreboard;
mod worlds;
pub use worlds::world_item;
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
    fn plate(&mut self, rect: [f32; 4]) {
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
    fn heading(&mut self, g: &Game) {
        use carve_sim::{Body as Hull, Mode};
        let s = g.view.hud;
        let course = if s.track == 0 {
            label!("MAIN")
        } else {
            label!("BONUS {}", s.track)
        };
        let (mode, accent) = match g.mode() {
            Mode::Surf => ("SURF", MINT),
            Mode::Bhop => ("BHOP", SAND),
        };
        let profile = (g.physics.body == Hull::Standard).then_some("SDK");
        let rate = if g.physics.rate == carve_sim::TickRate::Source {
            "66.7"
        } else {
            g.physics.rate.label()
        };
        let descriptor = if s.single_stage {
            label!("REPEAT   /   {}", style(g))
        } else {
            label!("{}   /   {}", course, style(g))
        };
        let physics = label!("{mode} {rate}T");
        let text_width = (self.size[0] * 0.5 - 235.).clamp(142., 352.);
        let badge = profile.map_or(0., |p| self.width(Small, p) + 26.);
        let name = self.fit(Label, &g.arena.name, text_width - badge);
        let mode_width = self.width(Small, &physics);
        let descriptor = self.fit(Small, &descriptor, text_width - mode_width - 20.);
        let width = ((self.width(Label, name) + badge)
            .max(mode_width + 20. + self.width(Small, descriptor))
            + 68.)
            .ceil();
        self.plate([22., 22., width, 66.]);
        self.mark(46., 55.);
        self.text(Label, name, 72., 43., PAPER);
        if let Some(tag) = profile {
            let x = 22. + width - badge;
            self.rect(
                [x - 3., 32., badge - 14., 21.],
                5.,
                [accent[0], accent[1], accent[2], 38],
            );
            self.center(Small, tag, x + badge * 0.5 - 10., 42.5, accent);
        }
        self.text(Small, &physics, 72., 68., accent);
        self.rect([82. + mode_width, 62., 1., 12.], 0., LINE);
        self.text(Small, descriptor, 92. + mode_width, 68., SUB);
    }

    fn clock(&mut self, g: &Game, ui: &Interface) {
        let s = g.view.hud;
        let live;
        let (phase, color) = if let Some(id) = g.view.focus {
            live = label!("LIVE  #{id}");
            (live.as_str(), MINT)
        } else if let Some(watch) = s.watching {
            if watch.world {
                ("WR BOT", MINT)
            } else {
                ("PR BOT", SAND)
            }
        } else if g.view.player.mode == MoveMode::Noclip {
            ("NOCLIP", SAND)
        } else {
            match s.phase {
                Phase::Idle => ("IDLE", SUB),
                Phase::Ready => ("READY", MINT),
                Phase::Running => ("IN RUN", MINT),
                Phase::Finished => ("FINISH", MINT),
                Phase::Practice => ("PRACTICE", SAND),
                Phase::Invalid => ("INVALID", RED),
            }
        };
        // A finish replaces the live clock. Keep it visible until restart
        // without repeating the final time in a second split panel.
        if self.size[1] >= 425.
            && let Some(c) = s.comparison
            && c.gate == Gate::Finish
        {
            self.comparison(c, s.elapsed_ns, ui.mode_hud.speed_delta_color);
            return;
        }
        let time = label!("{}", DurationText(s.elapsed_ns));
        let mid = self.size[0] * 0.5;
        let progress = if s.stages > 1 {
            label!("STAGE  {}/{}", s.stage.max(1), s.stages)
        } else if s.checkpoints != 0 {
            label!("CP  {}/{}", s.checkpoint, s.checkpoints)
        } else {
            label!("")
        };
        let badge = if progress.is_empty() {
            0.
        } else {
            self.width(Small, &progress) + 36.
        };
        let w = (self.width(Time, &time) + self.width(Small, phase) + 72. + badge).round();
        let x = mid - w * 0.5;
        self.plate([x, 22., w, 50.]);
        self.rect([x + 17., 43.5, 7., 7.], 4., color);
        self.text(Small, phase, x + 31., 47., color);
        self.rect([x + self.width(Small, phase) + 44., 36., 1., 22.], 0., LINE);
        self.right(Time, &time, x + w - 16. - badge, 47., PAPER);
        if badge > 0. {
            let at = x + w - badge - 4.;
            self.rect([at, 34., badge - 8., 26.], 6., [24, 65, 68, 255]);
            self.center(Small, &progress, at + (badge - 8.) * 0.5, 47., MINT);
        }
        if let Some(c) = s.comparison
            && self.size[1] >= 425.
        {
            if !ui.split_time.is_zero() {
                self.comparison(c, s.split_ns, ui.mode_hud.speed_delta_color);
            } else if g.mode() == carve_sim::Mode::Surf
                && (s.phase == Phase::Running || s.watching.is_some())
            {
                self.split_strip(c);
            }
        }
    }

    fn comparison(&mut self, c: Comparison, elapsed: u64, speed_colors: bool) {
        let title = match c.gate {
            Gate::Checkpoint(n) => label!("CP {n}"),
            Gate::Stage(n) => label!("S{n}"),
            Gate::Finish => label!("FINISH"),
        };
        let finish = c.gate == Gate::Finish;
        let x = self.size[0] * 0.5;
        let y = if finish { 22. } else { 81. };
        let header = if finish { 50. } else { 39. };
        let rows = [("WR", c.world), ("PB", c.personal)];
        let n = rows.iter().filter(|(_, r)| r.is_some()).count();
        let h = if n == 0 {
            header
        } else {
            header + 11. + 25. * n as f32
        };
        let time = label!("{}", DurationText(elapsed));
        let speed = label!("{:.0} u/s", c.speed as f64 / 100.);
        let font = if finish && self.width(Time, &time) <= 132. {
            Time
        } else {
            Label
        };
        let width =
            (self.width(Small, &title) + self.width(font, &time) + self.width(Body, &speed) + 76.)
                .max(306.);
        let left = x - width * 0.5 + 17.;
        let right = x + width * 0.5 - 17.;
        let mid = x + 31.;
        self.plate([x - width * 0.5, y, width, h]);
        self.text(Small, &title, left, y + header * 0.5, MINT);
        self.right(font, &time, mid, y + header * 0.5, PAPER);
        self.right(Body, &speed, right, y + header * 0.5, PAPER);
        if n == 0 {
            return;
        }
        self.rect([left, y + header, width - 34., 1.], 0., LINE);
        let color = |a: i32, higher: bool| {
            if a == 0 {
                SUB
            } else if (a > 0) == higher {
                MINT
            } else {
                RED
            }
        };
        let mut baseline = y + header + 18.;
        for (name, row) in rows {
            let Some(d) = row else { continue };
            self.text(Small, name, left, baseline, SUB);
            let time = label!("{:+.3} s", f64::from(d.millis) * 0.001);
            self.right(Mono, &time, mid, baseline, color(d.millis, false));
            if let Some(v) = d.speed {
                let speed = label!("{:+.1} u/s", f64::from(v) * 0.01);
                self.right(
                    Mono,
                    &speed,
                    right,
                    baseline,
                    if speed_colors { color(v, true) } else { PAPER },
                );
            } else {
                self.right(Body, "—", right, baseline, SUB);
            }
            baseline += 25.;
        }
    }

    fn movement(&mut self, g: &Game, keys: &[String; 6], ui: &Interface) {
        use carve_net::HudSlot;
        let s = g.view.hud;
        let mut prefs = ui.mode_hud;
        prefs.show_keypresses |= s.watching.is_some();
        let mut widgets = g.widgets().0;
        widgets.sort_unstable_by_key(|item| item.map(|d| d.order));
        let active = widgets.into_iter().flatten().filter(|d| {
            g.view.playback.is_none()
                && match d.slot {
                    HudSlot::SSJ => prefs.show_ssj,
                    HudSlot::TRAINER => prefs.show_strafetrainer,
                    _ => true,
                }
        });
        let keys_width = if prefs.show_keypresses { 128. } else { 0. };
        let stats = g.view.playback.is_some() || prefs.show_sync || prefs.show_jumps;
        let cells = (1 + usize::from(stats) + active.clone().count()) as f32;
        let space = self.size[0] - 44. - keys_width;
        let extra =
            if active.clone().any(|d| d.slot == HudSlot::SSJ) && space >= cells * 128. + 152. {
                152.
            } else {
                0.
            };
        let cell = ((space - extra) / cells).min(146.);
        let width = keys_width + cell * cells + extra;
        let x = (self.size[0] - width) * 0.5;
        let y = self.movement_y(g);
        self.plate([x, y - 38., width, 76.]);
        if prefs.show_keypresses {
            let current = s.watching.map_or_else(
                || g.controls.buttons() | g.last_input.buttons & (JUMP | USE),
                |w| w.buttons,
            );
            for (i, key) in [FORWARD, LEFT, BACK, RIGHT, JUMP, DUCK]
                .into_iter()
                .enumerate()
            {
                let (col, row) = match i {
                    0 => (1, 0),
                    4 => (2, 0),
                    5 => (0, 0),
                    n => (n - 1, 1),
                };
                let cx = x + 30. + 34. * col as f32;
                let cy = y - 14. + 28. * row as f32;
                let down = current & key != 0;
                let bg = if down {
                    MINT
                } else if i < 4 {
                    KEY
                } else {
                    [31, 44, 58, 255]
                };
                self.rect([cx - 15., cy - 12., 30., 24.], 4., bg);
                let name = match keys[i].as_str() {
                    "SPACE" => "SPC",
                    "CTRL" => "CTL",
                    "SHIFT" => "SHF",
                    s => s,
                };
                let f = if name.len() > 1 { Small } else { Body };
                self.center(
                    f,
                    self.fit(f, name, 27.),
                    cx,
                    cy,
                    if down {
                        DARK
                    } else if i < 4 {
                        PAPER
                    } else {
                        SUB
                    },
                );
            }

            self.rect([x + keys_width, y - 23., 1., 46.], 0., LINE);
        }
        let mut cx = x + keys_width + cell * 0.5;
        let value = label!(
            "{:.0}",
            s.watching
                .map_or_else(|| g.view.player.speed(), |b| b.speed as f32 / 100.)
        );
        self.center(
            if self.width(Speed, &value) <= 125. {
                Speed
            } else if self.width(Time, &value) <= 125. {
                Time
            } else {
                Label
            },
            &value,
            cx,
            y - 8.,
            telemetry::speed_color(ui.speed_tint()),
        );
        self.center(Small, "UNITS / S", cx, y + 20., MINT);

        if stats {
            cx += cell;
            self.rect([cx - cell * 0.5, y - 23., 1., 46.], 0., LINE);
            if let Some(t) = g.view.playback {
                let prefix = if t.cin { "CIN" } else { "CGH" };
                self.center(
                    Small,
                    &label!("{prefix}   /   {}", t.tick),
                    cx,
                    y - 13.,
                    SUB,
                );
                self.center(Body, &label!("Strafe  {}%", t.trainer), cx, y + 13., PAPER);
                return;
            }
            let mut metric = |name: &str, text: &str, dy: f32| {
                self.text(Small, name, cx - cell * 0.5 + 14., y + dy, SUB);
                self.right(Body, text, cx + cell * 0.5 - 14., y + dy, PAPER);
            };
            if prefs.show_sync {
                metric(
                    "SYNC",
                    &label!("{:.1}%", f32::from(s.sync) / 100.),
                    if prefs.show_jumps { -13. } else { 0. },
                );
            }
            if prefs.show_jumps {
                // The timer counts only the last takeoff before an attempt.
                // During warmup show the active chain, keeping timed run
                // statistics untouched once the player leaves the start.
                let chain = g.view.widgets.get(HudSlot::SSJ)[0];
                let warmup =
                    matches!(s.phase, Phase::Ready | Phase::Idle | Phase::Practice) && chain > 0;
                let jumps = if warmup { chain as u32 } else { s.jumps };
                metric(
                    if warmup { "CHAIN" } else { "JUMPS" },
                    &label!("{jumps}"),
                    if prefs.show_sync { 13. } else { 0. },
                );
            }
        }
        for d in active {
            cx += cell;
            self.rect([cx - cell * 0.5, y - 23., 1., 46.], 0., LINE);
            let [n, b, c] = g.view.widgets.get(d.slot);
            if d.slot == HudSlot::SSJ && extra > 0. {
                self.jump_row(g, cx - cell * 0.5, y, cell + extra);
                cx += extra;
                continue;
            }
            let title = if d.slot == HudSlot::SSJ && n > 0 {
                label!("{}   #{n}", d.caption)
            } else {
                label!("{}", d.caption)
            };
            let accent = match d.accent {
                1 => MINT,
                2 => SAND,
                _ => SUB,
            };
            let (body, ink) = match d.slot {
                HudSlot::SSJ if n > 1 => (
                    label!("{:.0}  {:+.1}", f64::from(b) * 0.01, f64::from(c) * 0.01),
                    if c < 0 { RED } else { PAPER },
                ),
                HudSlot::SSJ if n == 1 => (label!("{:.1} u/s", f64::from(b) * 0.01), PAPER),
                HudSlot::TRAINER if b > 0 => (
                    label!("{n}%"),
                    if (90..=110).contains(&n) {
                        MINT
                    } else if n < 0 {
                        RED
                    } else {
                        PAPER
                    },
                ),
                HudSlot::SSJ | HudSlot::TRAINER => (label!("—"), SUB),
                _ => (label!("{n}"), PAPER),
            };
            self.center(
                Small,
                self.fit(Small, &title, cell - 16.),
                cx,
                y - 13.,
                accent,
            );
            self.center(Label, self.fit(Label, &body, cell - 16.), cx, y + 12., ink);
        }
        if s.saved > 0 {
            let info = label!("SAVE   {} / {}", s.selection, s.saved);
            let w = self.width(Small, &info) + 28.;
            let top = if self.size[0] - w - 24. >= x + width + 12. {
                self.size[1] - 60.
            } else {
                self.size[1] - 151.
            };
            self.plate([self.size[0] - w - 24., top, w, 34.]);
            self.center(Small, &info, self.size[0] - w * 0.5 - 24., top + 17., SAND);
        }
    }
    fn rule_legend(&mut self, ui: &Interface) {
        let x = self.size[0] - 200.;
        let y = if ui.debug { 119. } else { 22. };
        self.plate([x, y, 178., 108.]);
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
        self.plate([x, y, width, h]);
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
    fn crosshair(&mut self) {
        let [w, h] = self.size;
        let (x, y) = (w * 0.5, h * 0.5);
        let s = self.a.scale.max(0.75);
        self.rect(
            [x - 3.25 / s, y - 3.25 / s, 6.5 / s, 6.5 / s],
            4.,
            [0, 0, 0, 210],
        );
        self.rect(
            [x - 1.95 / s, y - 1.95 / s, 3.9 / s, 3.9 / s],
            2.5,
            [126, 255, 190, 255],
        );
    }
    fn message(&mut self, ui: &Interface, game: &Game) {
        let [w, h] = self.size;
        let margin = if game.mode() == carve_sim::Mode::Surf {
            165.
        } else {
            124.
        };
        let limit = (w * 0.5 - margin).clamp(124., 624.);
        let mut bottom = h - 122.;
        let top = if !ui.split_time.is_zero() && h >= 425. {
            191.
        } else {
            94.
        };
        for (index, line) in ui.recent().enumerate() {
            if line.span.channel != carve_net::chat::SYSTEM {
                let x = 22.;
                if bottom - 40. < top {
                    break;
                }
                let h = self.chat_line(ui, line, [x, bottom, limit + 36., top], true);
                bottom -= h + 5.;
                continue;
            }
            let mut s = line.as_str();
            let mut lines = [""; 5];
            let mut count = 0;
            let mut width = 0_f32;
            for l in &mut lines {
                if s.is_empty() || bottom - 15. - (count + 1) as f32 * 21. < top {
                    break;
                }
                let mut piece = self.fit(Body, s, limit);
                if piece.len() != s.len()
                    && let Some((start, _)) = piece.rsplit_once(' ')
                    && !start.is_empty()
                {
                    piece = start;
                }
                *l = piece;
                width = width.max(self.width(Body, piece));
                count += 1;
                s = s[piece.len()..].trim_start();
            }
            if count == 0 || (index > 0 && !s.is_empty()) {
                break;
            }
            let height = count as f32 * 21. + 15.;
            let y = bottom - height;
            self.plate([22., y, width + 36., height]);
            let ink = if index == 0 { PAPER } else { SUB };
            for (n, item) in lines[..count].iter().enumerate() {
                self.text(Body, item, 40., y + 18. + 21. * n as f32, ink);
            }
            bottom = y - 5.;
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
        let net = if let Some((stats, age)) = g.network() {
            label!(
                "UDP   {} ms old   {} rewinds",
                age.as_millis(),
                stats.corrections
            )
        } else {
            label!("LOCAL   tick {}   {} stalls", g.ticks, g.stalls)
        };
        let w = [&first, &pos, &net]
            .into_iter()
            .map(|t| self.width(Mono, t))
            .fold(0., f32::max)
            + 32.;
        self.plate([x - w, 22., w, 87.]);
        self.right(Mono, &first, x - 16., 43., PAPER);
        self.right(Mono, &pos, x - 16., 65., SUB);
        self.right(Mono, &net, x - 16., 87., MINT);
    }

    fn scores(&mut self, g: &Game) {
        let s = g.view.hud;
        let x = self.size[0] * 0.5;
        let y = self.size[1] * 0.5 - 102.;
        self.plate([x - 175., y, 350., 204.]);
        self.text(Label, "Records", x - 153., y + 28., PAPER);
        self.right(Small, style(g), x + 153., y + 28., MINT);
        self.rect([x - 153., y + 53., 306., 1.], 0., LINE);
        for (i, (name, time)) in [("World record", s.wr_ns), ("Personal best", s.pr_ns)]
            .into_iter()
            .enumerate()
        {
            let y = y + 80. + i as f32 * 41.;
            self.text(Body, name, x - 153., y, SUB);
            if let Some(t) = time {
                self.right(Time, &label!("{}", DurationText(t)), x + 153., y, PAPER);
            } else {
                self.right(Body, "No run yet", x + 153., y, PAPER);
            }
        }
        self.rect([x - 153., y + 147., 306., 1.], 0., LINE);
        self.text(
            Body,
            &label!("{} jumps     {} strafes", s.jumps, s.strafes),
            x - 153.,
            y + 176.,
            PAPER,
        );
        self.right(
            Body,
            &label!("{:.1}% sync", f32::from(s.sync) / 100.),
            x + 153.,
            y + 176.,
            MINT,
        );
    }

    pub(super) fn layout(
        &mut self,
        g: &Game,
        ui: &Interface,
        keys: &[String; 6],
        boxes: &mut crate::interface::studio::Regions,
    ) {
        let [w, h] = self.size;
        if w < 630. || h < 315. {
            if ui.hud && ui.crosshair {
                self.crosshair();
            }
            return;
        }
        if g.controls.scores && ui.panel == Panel::Play {
            if !ui.show_scores
                && let Some(hub) = g.hub()
            {
                self.worlds(
                    hub,
                    g.view.world_epoch,
                    g.server_info().map_or("Carve Hub", |s| s.name.as_str()),
                );
            } else if let Some(server) = g.server_info() {
                self.standings(g, server);
            } else {
                self.scores(g);
            }
            return;
        }
        if ui.hud {
            if w >= 890. {
                self.group(ui, boxes, 0, |c| c.heading(g));
            }
            self.group(ui, boxes, 1, |c| c.clock(g, ui));
            self.group(ui, boxes, 2, |c| c.movement(g, keys, ui));
            self.group(ui, boxes, 4, |c| c.weapon(g, ui));
            if ui.debug && w >= 940. {
                self.performance(g, ui);
            }
            if ui.panel == Panel::Play {
                if g.menu().is_none() {
                    self.group_bar(g, ui.debug);
                    if let Some(t) = g.view.playback {
                        self.scrub(t)
                    } else {
                        self.group(ui, boxes, 3, |c| {
                            if ui.studio.active {
                                c.chat_panel(ui);
                            } else {
                                c.message(ui, g)
                            }
                        });
                    }
                }
                if ui.zones && w >= 890. {
                    self.rule_legend(ui);
                }
                if ui.crosshair {
                    self.crosshair();
                }
            }
        }
        if ui.studio.active {
            self.studio(ui, boxes);
            return;
        }
        match ui.panel {
            Panel::Menu => self.menu(ui, g),
            Panel::Console => self.console(ui),
            Panel::Chat => self.chat_panel(ui),
            Panel::Play => {
                if let Some(menu) = g.menu() {
                    self.plugin_menu(menu, g);
                }
            }
        }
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
        self.plate([x - 172., y - 180., 344., 360.]);
        let title = if ui.pointer_error {
            "Pointer released"
        } else if g.network().is_some() {
            "Connected"
        } else {
            "Paused"
        };
        self.mark(x - 135., y - 144.);
        self.text(Label, title, x - 109., y - 144., PAPER);
        self.right(
            Small,
            if g.network().is_some() {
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
        self.plate([x, y, width, height]);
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
