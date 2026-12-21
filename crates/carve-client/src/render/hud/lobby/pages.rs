use super::*;
mod browse;
mod overlay;
#[cfg(test)]
mod tests;
mod tools;
use crate::{config::Official, lobby::Setting};
use carve_sim::{Body as Hull, Mode};

const RAISED: Color = [23, 42, 59, 255];
const ACTIVE: Color = [25, 76, 80, 255];
const UNDER: Color = [6, 17, 29, 235];
const SLATE: Color = [137, 164, 188, 255];
const QUIT_GAP: f32 = 88.;

#[derive(Clone, Copy)]
struct Area {
    x: f32,
    w: f32,
    top: f32,
    bottom: f32,
    footer: f32,
}
impl Area {
    fn end(&self) -> f32 {
        self.x + self.w
    }
    fn new([w, h]: [f32; 2]) -> Self {
        let width = (0.76 * w).clamp(902., 1100.).min(w - 16.);
        let height = (h * 0.84).clamp(540., 720.).min(h - 12.);
        let y = (h - height) / 2.;
        Self {
            x: (w - width) / 2. + 27.,
            w: width - 54.,
            top: y + 151.,
            bottom: y + height - 64.,
            footer: y + height - 32.,
        }
    }
    fn rows(&self, m: &mut Menu<'_>, min_height: f32, header: f32) -> f32 {
        let height = self.bottom - self.top - header - 12.;
        m.out.visible = (height / min_height).floor().clamp(1., 18.) as usize;
        (m.out.selected, m.out.offset) = m.bounded(m.out.visible);
        (height / m.out.visible as f32).min(min_height + 8.)
    }
}

impl Canvas<'_> {
    pub(super) fn panel(&mut self, r: [f32; 4], color: Color) {
        self.rect(r, 12., color);
        self.shape(r, 12., 1., 0., LINE);
    }
    pub(super) fn button(
        &mut self,
        m: &mut Menu<'_>,
        r: [f32; 4],
        action: Action,
        label: &str,
        primary: bool,
    ) {
        let hot = self.hit(m, r, action);
        let [x, y, w, h] = r;
        self.rect(
            r,
            7.,
            match (hot, primary) {
                (true, true) => [157, 255, 225, 255],
                (false, true) => MINT,
                (true, false) => [47, 72, 93, 255],
                (false, false) => RAISED,
            },
        );
        if !primary {
            self.shape(r, 7., 1., 0., LINE);
        }
        let mid = y + h * 0.5;
        let f = if primary { Label } else { Body };
        self.center(
            f,
            label,
            x + w * 0.5 - if primary { 12. } else { 0. },
            mid,
            if primary { INK } else { WHITE },
        );
        if primary {
            self.arrow(x + w - 25., mid, 14., INK);
        }
    }
    fn field(&mut self, m: &mut Menu<'_>, r: [f32; 4], value: &str, placeholder: &str) {
        let [x, y, w, h] = r;
        let cy = y + h * 0.5;
        let hot = self.hit(m, r, Action::Search);
        self.rect(r, 8., UNDER);
        self.shape(
            r,
            8.,
            1.4,
            0.,
            if hot || !value.is_empty() { MINT } else { LINE },
        );
        let start = if m.page == Page::Maps || m.page.search_maps() {
            self.ring(x + 22., cy - 2., 8., 1.9, DULL);
            self.line([x + 27., cy + 3.], [x + 33., cy + 9.], 2.2, DULL);
            x + 48.
        } else {
            x + 19.
        };
        let max = x + w - start - 45.;
        if value.is_empty() {
            self.text(
                Body,
                self.fit(Body, placeholder, max - 6.),
                start + 5.,
                cy,
                SLATE,
            );
            self.rect([start, cy - 10., 1.6, 20.], 0., MINT);
        } else {
            let mut s = value;
            while self.width(Mono, s) > max {
                let Some(c) = s.chars().next() else {
                    break;
                };
                s = &s[c.len_utf8()..];
            }
            let width = self.width(Mono, s);
            if m.highlighted() {
                self.rect([start - 2., cy - 12., width + 4., 24.], 3., ACTIVE);
            }
            self.text(Mono, s, start, cy, WHITE);
            self.rect([start + width + 2., cy - 10., 2., 20.], 0., MINT);
            let cx = x + w - 23.;
            let color = if self.hit(m, [cx - 18., cy - 18., 36., 36.], Action::Clear) {
                MINT
            } else {
                SLATE
            };
            self.line([cx - 5., cy - 5.], [cx + 5., cy + 5.], 2., color);
            self.line([cx + 5., cy - 5.], [cx - 5., cy + 5.], 2., color);
        }
    }

    fn segmented(&mut self, m: &mut Menu<'_>, x: f32, y: f32, choices: &[(&str, Action, bool)]) {
        self.rect(
            [x, y - 22., choices.len() as f32 * 94. + 8., 44.],
            9.,
            UNDER,
        );
        for (i, &(s, a, on)) in choices.iter().enumerate() {
            let l = x + 4. + i as f32 * 94.;
            let r = [l, y - 18., 94., 36.];
            let hot = self.hit(m, r, a);
            if on || hot {
                self.rect(r, 6., if on { ACTIVE } else { RAISED });
            }
            self.center(Body, s, l + 47., y, if on { MINT } else { DULL });
        }
    }

    fn row_highlight(&mut self, m: &mut Menu<'_>, r: [f32; 4], action: Action, i: usize) -> Color {
        let hot = self.hit(m, r, action);
        let [x, y, _, h] = r;
        if i == m.out.selected {
            self.rect(r, 7., if hot { [28, 87, 87, 255] } else { ACTIVE });
            self.rect([x + 1., y + 7., 3., h - 14.], 2., MINT);
            MINT
        } else {
            if hot {
                self.rect(r, 7., RAISED);
            }
            WHITE
        }
    }

    fn scrollbar(&mut self, m: &Menu<'_>, a: Area, top: f32) {
        let n = m.count();
        if n > m.out.visible {
            let h = a.bottom - top - 14.;
            self.rect([a.end() - 10., top, 3., h], 1.5, LINE);
            let thumb = (h * m.out.visible as f32 / n as f32).max(15.);
            let start = (h - thumb) * m.out.offset as f32 / (n - m.out.visible) as f32;
            self.rect([a.end() - 10., top + start, 3., thumb], 1.5, SLATE);
        }
    }

    fn quit_footer(&mut self, m: &mut Menu<'_>, a: Area, divider: bool) {
        let r = [a.end() - 72., a.footer - 18., 72., 36.];
        let hot = self.hit(m, r, Action::Quit);
        if divider {
            self.rect([r[0] - 9., a.footer - 11., 1., 22.], 0., LINE);
        }
        if hot {
            self.rect(r, 7., RAISED);
            self.shape(r, 7., 1., 0., LINE);
        }
        self.center(
            Body,
            "Quit",
            r[0] + r[2] * 0.5,
            a.footer,
            if hot { WHITE } else { ALERT },
        );
    }

    fn footer(&mut self, m: &mut Menu<'_>, a: Area, tip: &str) {
        let label = if let Some((s, err)) = &m.note {
            (&**s, if *err { ALERT } else { MINT })
        } else {
            (tip, DULL)
        };
        let paged = m.count() > m.out.visible;
        self.text(
            Body,
            self.fit(
                Body,
                label.0,
                a.w - QUIT_GAP - if paged { 258. } else { 16. },
            ),
            a.x,
            a.footer,
            label.1,
        );
        let end = (m.out.offset + m.out.visible).min(m.count());
        if paged {
            let right = a.end() - QUIT_GAP;
            let text = caption!("{}-{}  /  {}", m.out.offset + 1, end, m.count());
            self.right(Mono, &text, right - 116., a.footer, DULL);
            for (n, key) in [(-1, "↑"), (1, "↓")] {
                let l = if n < 0 { right - 94. } else { right - 44. };
                self.button(
                    m,
                    [l, a.footer - 20., 44., 40.],
                    Action::Scroll(n),
                    key,
                    false,
                );
            }
        }
        self.quit_footer(m, a, paged);
    }

    fn tiers(&mut self, m: &mut Menu<'_>, a: Area, mask: u16) {
        let y = a.top;
        let mut x = a.x;
        for t in (1..=8).chain([0]) {
            let w = if t == 0 { 102. } else { 49. };
            let label = if t == 0 {
                caption!("Untiered")
            } else {
                caption!("T{t}")
            };
            self.chip(
                m,
                [x, y, w, 35.],
                Action::Tier(t),
                &label,
                mask & (1 << t) != 0,
            );
            x += w + 4.;
        }
        self.button(
            m,
            [x + 9., y, 83., 35.],
            Action::ResetFilters,
            "Reset",
            false,
        );
    }

    fn maps(&mut self, m: &mut Menu<'_>, mut a: Area) {
        let y = a.top - 45.;
        self.text(Time, "Local maps", a.x, y, WHITE);
        self.segmented(
            m,
            a.x + 168.,
            y,
            &[
                ("All", Action::Filter(None), m.filter.is_none()),
                (
                    "Surf",
                    Action::Filter(Some(Mode::Surf)),
                    m.filter == Some(Mode::Surf),
                ),
                (
                    "Bhop",
                    Action::Filter(Some(Mode::Bhop)),
                    m.filter == Some(Mode::Bhop),
                ),
            ],
        );
        self.field(
            m,
            [a.x + 474., y - 20., a.w - 608., 40.],
            &m.source.search,
            "Search maps",
        );
        self.button(
            m,
            [a.end() - 124., y - 20., 124., 40.],
            Action::Refresh,
            "F5   Refresh",
            false,
        );
        self.tiers(m, a, m.tiers);
        if m.has_session() && !m.live.current_hub {
            self.button(
                m,
                [a.end() - 124., a.top, 124., 35.],
                Action::Disconnect,
                "Leave Map",
                false,
            );
        }
        a.top += 49.;
        let rh = a.rows(m, 44., 42.);
        self.panel([a.x, a.top, a.w, a.bottom - a.top], UNDER);
        let x = a.x + 25.;
        let tier = a.x + a.w * 0.38;
        let format = a.x + a.w * 0.48;
        let pr = a.x + a.w * 0.71;
        for (t, l) in [("MAP", x), ("TIER", tier), ("FORMAT", format), ("PR", pr)] {
            self.text(Small, t, l, a.top + 22., SLATE);
        }
        self.right(Small, "PLAY", a.end() - 56., a.top + 22., SLATE);
        for i in m.out.offset..(m.out.offset + m.out.visible).min(m.count()) {
            let y = a.top + 42. + (i - m.out.offset) as f32 * rh;
            let col = self.row_highlight(m, [a.x + 10., y, a.w - 28., rh - 3.], Action::Row(i), i);
            let cy = y + (rh - 3.) / 2.;
            let Some(file) = m.map(i) else { continue };
            let info = m.metadata.get(m.filtered[i]).copied().unwrap_or_default();
            self.text(Mono, self.fit(Mono, &file.name, tier - x - 10.), x, cy, col);
            self.text(Body, &tier_name(info.tier), tier, cy, DULL);
            self.text(
                Body,
                &format_name(info.stages, info.bonuses),
                format,
                cy,
                DULL,
            );
            self.text(
                Mono,
                &stamp(info.pr_ns),
                pr,
                cy,
                if info.pr_ns.is_some() { MINT } else { DULL },
            );
            self.chip(
                m,
                [a.end() - 111., cy - 16., 80., 32.],
                Action::Play(i),
                "Play",
                true,
            );
        }
        self.scrollbar(m, a, a.top + 45.);
        if let Some(file) = m.map(m.out.selected) {
            let name = &file.name;
            let mode = m
                .options
                .rules
                .mode(name)
                .unwrap_or_else(|_| Mode::for_map(name));
            let rules = m
                .options
                .local_physics(name)
                .unwrap_or_else(|_| mode.physics());
            let profile = match (rules.body, mode) {
                (Hull::Standard, _) => "SDK",
                (_, Mode::Surf) => "Surf",
                (_, Mode::Bhop) => "Bhop",
            };
            let tip = caption!(
                "{profile}  ·  {} Hz  ·  AirAccel {}  ·  Ramp Fix {}  ·  Run speed {}  ·  AutoBhop {}",
                rules.rate.label(),
                rules.air_accel,
                on(rules.ramp_fix),
                rules.run_speed,
                on(rules.autobhop)
            );
            self.footer(m, a, &tip);
        } else {
            self.center(
                Label,
                "No matching maps",
                self.size[0] / 2.,
                (a.top + a.bottom) / 2.,
                WHITE,
            );
            self.footer(
                m,
                a,
                m.source
                    .library_error
                    .as_deref()
                    .unwrap_or("Try another filter or search term."),
            );
        }
    }
}
fn on(b: bool) -> &'static str {
    if b { "On" } else { "Off" }
}

impl Canvas<'_> {
    fn servers(&mut self, m: &mut Menu<'_>, a: Area) {
        let y = a.top - 46.;
        self.text(Time, "Hub directory", a.x, y, WHITE);
        self.segmented(
            m,
            a.x + 196.,
            y,
            &[
                (
                    "Hubs",
                    Action::Directory(Directory::Hubs),
                    m.directory == Directory::Hubs,
                ),
                (
                    "Favorites",
                    Action::Directory(Directory::Favorites),
                    m.directory == Directory::Favorites,
                ),
                (
                    "Recent",
                    Action::Directory(Directory::Recent),
                    m.directory == Directory::Recent,
                ),
            ],
        );
        self.button(
            m,
            [a.end() - 297., y - 19., 114., 38.],
            Action::Refresh,
            "Refresh",
            false,
        );
        self.button(
            m,
            [a.end() - 172., y - 19., 172., 38.],
            Action::Add,
            "+ Direct connect",
            false,
        );
        let rh = a.rows(m, 63., 48.);
        let name = a.x + 72.;
        let map = a.x + a.w * 0.65;
        let mode = a.x + a.w * 0.34;
        let tick = a.x + a.w * 0.47;
        let players = a.x + a.w * 0.58;
        let ping = a.end() - 64.;
        self.panel([a.x, a.top, a.w, a.bottom - a.top], UNDER);
        for (text, tx) in [("NAME", name), ("CURRENT MAP", map), ("MODE", mode)] {
            self.text(Small, text, tx, a.top + 26., SLATE);
        }
        for (text, tx) in [("TICKRATE", tick), ("ONLINE", players), ("PING", ping)] {
            self.center(Small, text, tx, a.top + 26., SLATE);
        }
        let rows = m.count();
        if rows == 0 {
            self.center(
                Label,
                if m.directory == Directory::Recent {
                    "No servers visited yet"
                } else {
                    "No favorites yet"
                },
                a.x + a.w * 0.5,
                a.top + 96.,
                DULL,
            );
        }
        for i in m.out.offset..(m.out.offset + m.out.visible).min(rows) {
            let y = a.top + 50. + rh * (i - m.out.offset) as f32;
            let col = self.row_highlight(m, [a.x + 10., y, a.w - 27., rh - 3.], Action::Row(i), i);
            let cy = y + (rh - 3.) * 0.5;
            let hot = self.hit(m, [a.x + 13., cy - 21., 50., 42.], Action::Favorite(i));
            let row = &m.endpoints()[i];
            let star = if hot {
                WHITE
            } else if m.favorite(row.address) {
                GOLD
            } else {
                SLATE
            };
            self.star(a.x + 39., cy, 10.5, star);
            let reply = m.reply(row.address);
            let official = Official::at(row.address);
            let title = official.map_or_else(
                || reply.map_or(row.name.as_str(), |r| r.info.name.as_str()),
                |h| h.name,
            );
            let address = if let Some(h) = official {
                caption!("{}:{}", h.host, row.address.port())
            } else {
                caption!("{}", row.address)
            };
            self.text(
                Label,
                self.fit(
                    Label,
                    if title.is_empty() {
                        "Carve server"
                    } else {
                        title
                    },
                    mode - name - 22.,
                ),
                name,
                cy - 10.,
                col,
            );
            self.text(
                Mono,
                self.fit(Mono, &address, mode - name - 22.),
                name,
                cy + 13.,
                DULL,
            );
            if let Some(reply) = reply {
                let v = reply.info;
                self.text(
                    Body,
                    self.fit(Body, &v.map, ping - map - 52.),
                    map,
                    cy,
                    WHITE,
                );
                self.text(
                    Body,
                    if v.mode == Mode::Surf { "Surf" } else { "Bhop" },
                    mode,
                    cy,
                    if v.mode == Mode::Surf { MINT } else { GOLD },
                );
                self.center(Mono, v.physics.rate.label(), tick, cy, WHITE);
                self.center(Mono, &caption!("{}", v.players), players, cy, WHITE);
                let ms = reply.ping.as_secs_f64() * 1000.;
                let value = if ms < 1. {
                    caption!("<1 ms")
                } else {
                    caption!("{ms:.0} ms")
                };
                self.center(Body, &value, ping, cy, if ms < 80. { MINT } else { GOLD });
            } else {
                self.text(
                    Body,
                    if official.is_some() && m.resolving() {
                        "Resolving…"
                    } else if official.is_some() && m.unresolved(row.address) {
                        "DNS unavailable"
                    } else if m.pending {
                        "Checking…"
                    } else {
                        "No response"
                    },
                    map,
                    cy,
                    DULL,
                );
                for tx in [mode + 18., tick, players, ping] {
                    self.center(Body, "—", tx, cy, DULL);
                }
            }
        }
        self.scrollbar(m, a, a.top + 51.);
        let right = a.end() - QUIT_GAP;
        if rows > 0 {
            self.button(
                m,
                [right - 149., a.footer - 19., 149., 38.],
                Action::Go,
                "Connect",
                true,
            );
        }
        let (msg, color) = m.note.as_ref().map_or(
            (
                "↑ ↓   Select     Enter   Connect     F   Favorite     F5   Refresh",
                DULL,
            ),
            |(s, e)| (s.as_str(), if *e { ALERT } else { MINT }),
        );
        self.text(
            Body,
            self.fit(
                Body,
                msg,
                a.w - QUIT_GAP - if rows > 0 { 160. } else { 16. },
            ),
            a.x,
            a.footer,
            color,
        );
        self.quit_footer(m, a, rows > 0);
    }

    fn direct(&mut self, m: &mut Menu<'_>, a: Area) {
        let [w, h] = self.size;
        let y = h * 0.495;
        let width = (w * 0.416).clamp(496., 650.).min(a.w);
        let x = (w - width) / 2.;
        let left = x + 36.;
        let inside = width - 72.;
        self.panel([x, y - 158., width, 358.], PAPER);
        self.text(Time, "Direct connect", left, y - 103., WHITE);
        self.text(Body, "Server IP or hostname and port", left, y - 42., DULL);
        let value = m.direct;
        self.field(m, [left, y - 17., inside, 55.], &value, "127.0.0.1:27025");
        let favorite = m.direct_address().is_some_and(|a| m.favorite(a));
        self.button(
            m,
            [left, y + 61., inside * 0.5 - 8., 52.],
            Action::ToggleFavorite,
            if favorite {
                "Remove favorite"
            } else {
                "Add favorite"
            },
            false,
        );
        self.button(
            m,
            [left + inside * 0.5 + 8., y + 61., inside * 0.5 - 8., 52.],
            Action::Go,
            "Connect",
            true,
        );
        let status = match m.direct_address() {
            Some(addr) if let Some(r) = m.reply(addr) => caption!(
                "{}  ·  {} online  ·  {} ms",
                r.info.name,
                r.info.players,
                r.ping.as_millis()
            ),
            Some(_) if m.pending => caption!("Checking UDP…"),
            Some(_) => caption!("No UDP response"),
            None if m.resolving() => caption!("Resolving…"),
            None if m.direct_host().is_some() => {
                caption!("Could not resolve hostname")
            }
            None => caption!("Enter a hostname:port or IP:port"),
        };
        let (s, c) = m.note.as_ref().map_or((status.as_str(), DULL), |(s, e)| {
            (s.as_str(), if *e { ALERT } else { MINT })
        });
        self.text(Body, self.fit(Body, s, inside), left, y + 158., c);
        self.quit_footer(m, a, false);
    }
}
mod settings;

impl Canvas<'_> {
    fn chip(&mut self, m: &mut Menu<'_>, rect: [f32; 4], action: Action, label: &str, on: bool) {
        let hot = self.hit(m, rect, action);
        let [x, y, w, h] = rect;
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
        self.center(
            Body,
            self.fit(Body, label, w - 8.),
            x + w / 2.,
            y + h / 2.,
            if on {
                MINT
            } else if hot {
                WHITE
            } else {
                DULL
            },
        );
    }
}

fn stamp(ns: Option<u64>) -> arrayvec::ArrayString<320> {
    let Some(ms) = ns.map(|v| v / 1_000_000) else {
        return caption!("—");
    };
    caption!("{}:{:02}.{:03}", ms / 60000, ms / 1000 % 60, ms % 1000)
}
fn tier_name(tier: Option<u8>) -> arrayvec::ArrayString<320> {
    tier.map_or_else(|| caption!("—"), |t| caption!("T{t}"))
}
fn format_name(stages: Option<u16>, bonuses: u16) -> arrayvec::ArrayString<320> {
    let mut label = match stages {
        Some(0) => caption!("Linear"),
        Some(n) => caption!("{n} stage{}", plural(n.into())),
        None => caption!("—"),
    };
    if bonuses > 0 {
        use std::fmt::Write;
        let _ = write!(label, " · {bonuses}B");
    }
    label
}

impl Canvas<'_> {
    fn account(&mut self, m: &mut Menu<'_>, left: f32, end: f32, y: f32) {
        let (label, action) = if m.signing_in() {
            (caption!("Waiting for Steam…"), "Cancel")
        } else if let Some(claim) = m.steam.claim {
            (caption!("Steam · {}", claim.display_name), "Sign out")
        } else {
            let label = "Sign in with Steam";
            let width = self.width(Label, label) + 64.;
            self.button(
                m,
                [end - width, y - 18., width, 36.],
                Action::Steam,
                label,
                true,
            );
            return;
        };
        self.right(
            Body,
            self.fit(Body, &label, (end - left - 109.).max(0.)),
            end - 109.,
            y,
            MINT,
        );
        self.button(
            m,
            [end - 96., y - 18., 96., 36.],
            Action::Steam,
            action,
            false,
        );
    }
}
