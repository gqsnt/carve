use super::*;
use crate::{interface::address, lobby::Setting};
use carve_sim::{Body as Hull, Mode};

const RAISED: Color = [23, 42, 59, 255];
const ACTIVE: Color = [25, 76, 80, 255];
const UNDER: Color = [6, 17, 29, 235];
const SLATE: Color = [137, 164, 188, 255];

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
        let width = (w - 108.).min(1360.);
        Self {
            x: (w - width) * 0.5,
            w: width,
            top: 183.,
            bottom: h - 104.,
            footer: h - 56.,
        }
    }
    fn rows(&self, m: &mut Lobby, min_height: f32, header: f32) -> f32 {
        let height = self.bottom - self.top - header - 12.;
        m.visible = (height / min_height).floor().clamp(1., 18.) as usize;
        m.bound();
        (height / m.visible as f32).min(min_height + 8.)
    }
}

impl Canvas<'_> {
    fn panel(&mut self, r: [f32; 4], color: Color) {
        self.rect(r, 12., color);
        self.shape(r, 12., 1., 0., LINE);
    }
    fn button(&mut self, m: &mut Lobby, r: [f32; 4], action: Action, label: &str, primary: bool) {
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
    fn field(&mut self, m: &mut Lobby, r: [f32; 4], value: &str, placeholder: &str) {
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
        let start = if m.page == Page::Maps {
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

    fn segmented(&mut self, m: &mut Lobby, x: f32, y: f32, choices: &[(&str, Action, bool)]) {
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

    fn row_highlight(&mut self, m: &mut Lobby, r: [f32; 4], action: Action, i: usize) -> Color {
        let hot = self.hit(m, r, action);
        let [x, y, _, h] = r;
        if i == m.selected {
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

    fn scrollbar(&mut self, m: &Lobby, a: Area, top: f32) {
        let n = m.count();
        if n > m.visible {
            let h = a.bottom - top - 14.;
            self.rect([a.end() - 10., top, 3., h], 1.5, LINE);
            let thumb = (h * m.visible as f32 / n as f32).max(15.);
            let start = (h - thumb) * m.offset as f32 / (n - m.visible) as f32;
            self.rect([a.end() - 10., top + start, 3., thumb], 1.5, SLATE);
        }
    }

    pub(super) fn pages(&mut self, m: &mut Lobby) {
        let a = Area::new(self.size);
        let y = 45.;
        let [w, _] = self.size;
        if m.page == Page::Connect {
            self.rect([0., 0., w, 88.], 0., [4, 14, 24, 205]);
        }
        self.rect([0., 88., w, 1.], 0., LINE);
        if m.in_game {
            self.mark(a.x + 12., y);
            self.text(
                Label,
                if m.options.connect.is_some() {
                    "Connected"
                } else {
                    "Paused"
                },
                a.x + 34.,
                y,
                WHITE,
            );
        } else {
            self.brand(a.x, y, false);
            self.hit(m, [a.x - 8., y - 26., 154., 52.], Action::Open(Page::Home));
        }
        let mut x = a.x + 186.;
        for (page, text) in [
            (Page::Maps, "Play local"),
            (Page::Favorites, "Server favorites"),
            (Page::Connect, "Direct connect"),
            (Page::Settings, "Settings"),
            (Page::Binds, "Binds"),
        ] {
            if m.in_game && !matches!(page, Page::Settings | Page::Binds) {
                continue;
            }
            let width = self.width(Body, text);
            let hot = self.hit(m, [x - 12., y - 26., width + 24., 52.], Action::Open(page));
            if m.page == page {
                self.rect([x - 2., 86., width + 4., 3.], 1., MINT);
            }
            self.text(
                Body,
                text,
                x,
                y,
                if m.page == page {
                    MINT
                } else if hot {
                    WHITE
                } else {
                    DULL
                },
            );
            x += width + 37.;
        }
        let hot = self.hit(m, [a.end() - 105., y - 22., 105., 44.], Action::Back);
        let tx = self.cap(a.end() - 91., y, "ESC");
        self.text(Body, "Back", tx, y, if hot { MINT } else { WHITE });

        match m.page {
            Page::Maps => self.maps(m, a),
            Page::Favorites => self.servers(m, a),
            Page::Connect => self.direct(m, a),
            Page::Settings | Page::Binds => self.settings(m, a),
            Page::Home => (),
        }
    }
    fn footer(&mut self, m: &mut Lobby, a: Area, tip: &str) {
        let label = if let Some((s, err)) = &m.note {
            (&**s, if *err { ALERT } else { MINT })
        } else {
            (tip, DULL)
        };
        self.text(
            Body,
            self.fit(
                Body,
                label.0,
                a.w - if m.count() > m.visible { 258. } else { 16. },
            ),
            a.x,
            a.footer,
            label.1,
        );
        let end = (m.offset + m.visible).min(m.count());
        if m.count() > m.visible {
            let right = a.end();
            let text = format!("{}-{}  /  {}", m.offset + 1, end, m.count());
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
    }

    fn maps(&mut self, m: &mut Lobby, a: Area) {
        let y = 137.;
        self.text(Title, "Local maps", a.x, y, WHITE);
        self.segmented(
            m,
            a.x + 246.,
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
        let tx = (a.x + 566.).max(a.end() - 521.);
        let search = m.search;
        self.field(
            m,
            [tx, y - 22., a.end() - tx - 116., 44.],
            &search,
            "Search maps",
        );
        self.button(
            m,
            [a.end() - 104., y - 22., 104., 44.],
            Action::Refresh,
            "Refresh",
            false,
        );

        let side = (a.w * 0.322).min(420.);
        let list = Area {
            w: a.w - side - 20.,
            ..a
        };
        let edge = list.end();
        let rh = a.rows(m, 46., 50.);
        self.panel([a.x, a.top, list.w, a.bottom - a.top], PAPER);
        self.text(
            Small,
            &format!("MAP   /   {}", m.count()),
            a.x + 30.,
            a.top + 26.,
            SLATE,
        );
        self.text(Small, "MODE", edge - 223., a.top + 26., SLATE);
        self.right(Small, "FILE SIZE", edge - 35., a.top + 26., SLATE);
        for i in m.offset..(m.offset + m.visible).min(m.count()) {
            let y = a.top + 50. + rh * (i - m.offset) as f32;
            let col =
                self.row_highlight(m, [a.x + 10., y, list.w - 27., rh - 3.], Action::Row(i), i);
            let Some(file) = m.map(i) else { continue };
            let cy = y + (rh - 3.) * 0.5;
            self.text(
                Label,
                self.fit(Label, &file.name, list.w - 287.),
                a.x + 30.,
                cy,
                col,
            );
            let surf = Mode::for_map(&file.name) == Mode::Surf;
            self.text(
                Body,
                if surf { "Surf" } else { "Bhop" },
                edge - 223.,
                cy,
                if surf { MINT } else { GOLD },
            );
            self.right(
                Mono,
                &format!("{:.1} MB", file.bytes as f64 / 1e6),
                edge - 35.,
                cy,
                DULL,
            );
        }
        self.scrollbar(m, list, a.top + 54.);
        let left = a.end() - side;
        let r = [left, a.top, side, a.bottom - a.top];
        self.panel(r, [13, 31, 46, 242]);
        if let Some(file) = m.map(m.selected) {
            let pad = 26.;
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
            let left = left + pad;
            let end = a.end() - pad;
            let t = a.top + 32.;
            self.text(Small, "SELECTED MAP", left, t, MINT);
            self.text(Link, self.fit(Link, name, end - left), left, t + 34., WHITE);
            self.rect([left, t + 65., end - left, 1.], 0., LINE);
            let profile = match (rules.body, mode) {
                (Hull::Standard, _) => "SDK",
                (_, Mode::Surf) => "SURF",
                (_, Mode::Bhop) => "BHOP",
            };
            let mid = r[3] > 448.;
            let step = ((r[3] - 196.) / if mid { 7. } else { 5. }).clamp(24., 41.);
            for (n, (key, value)) in [
                ("Preset", profile.to_string()),
                ("Tickrate", format!("{} Hz", rules.rate.label())),
                ("Air acceleration", rules.air_accel.to_string()),
                ("Autobhop", on(rules.autobhop).into()),
                ("Ramp fix", on(rules.ramp_fix).into()),
                ("Run speed", format!("{} u/s", rules.run_speed)),
                (
                    "Detail",
                    if m.options.shaded {
                        "Shaded"
                    } else {
                        "Textured"
                    }
                    .into(),
                ),
            ]
            .into_iter()
            .take(if mid { 7 } else { 5 })
            .enumerate()
            {
                let cy = t + 93. + step * n as f32;
                self.text(Body, key, left, cy, DULL);
                self.right(Body, &value, end, cy, WHITE);
            }
            self.button(
                m,
                [left, a.bottom - 75., side - 2. * pad, 51.],
                Action::Go,
                "Play local",
                true,
            );
        } else {
            let cx = a.x + list.w * 0.5;
            self.center(Link, "No matching maps", cx, a.top + 142., WHITE);
            self.center(
                Body,
                "Set maps_dir in client.toml or clear the search.",
                cx,
                a.top + 183.,
                DULL,
            );
            self.text(Label, "Map library", left + 26., a.top + 36., WHITE);
            let msg = m
                .library_error
                .as_deref()
                .unwrap_or("Select another filter or search term.");
            self.text(
                Body,
                self.fit(Body, msg, side - 52.),
                left + 26.,
                a.top + 76.,
                DULL,
            );
        }
        self.footer(
            m,
            a,
            "Type to search     ← →  Filter     ↑ ↓  Select     Enter  Play",
        );
    }
}
fn on(b: bool) -> &'static str {
    if b { "On" } else { "Off" }
}

impl Canvas<'_> {
    fn servers(&mut self, m: &mut Lobby, a: Area) {
        let y = 137.;
        self.text(Title, "Servers", a.x, y, WHITE);
        self.segmented(
            m,
            a.x + 178.,
            y,
            &[
                ("Favorites", Action::Recent(false), !m.recent),
                ("Recent", Action::Recent(true), m.recent),
            ],
        );
        self.button(
            m,
            [a.end() - 285., y - 22., 125., 44.],
            Action::Refresh,
            "Refresh",
            false,
        );
        self.button(
            m,
            [a.end() - 148., y - 22., 148., 44.],
            Action::Add,
            "+  Add server",
            false,
        );
        let card = Area {
            bottom: a.bottom - 116.,
            ..a
        };
        let rh = card.rows(m, 64., 50.);
        let width = (a.w - 116.) / 100.;
        let name = a.x + 72.;
        let map = name + width * 34.;
        let mode = name + width * 62.;
        let tick = name + width * 73.;
        let players = name + width * 86.;
        let ping = a.end() - 64.;
        let height = (m.visible.min(m.count()) as f32 * rh + 62.).max(156.);
        self.panel([a.x, a.top, a.w, height], PAPER);
        for (text, tx) in [("SERVER", name), ("MAP", map), ("MODE", mode)] {
            self.text(Small, text, tx, a.top + 26., SLATE);
        }
        for (text, tx) in [("TICKRATE", tick), ("PLAYERS", players), ("PING", ping)] {
            self.center(Small, text, tx, a.top + 26., SLATE);
        }
        let rows = m.count();
        if rows == 0 {
            self.center(
                Label,
                if m.recent {
                    "No servers visited yet"
                } else {
                    "No favorites yet"
                },
                a.x + a.w * 0.5,
                a.top + 96.,
                DULL,
            );
        }
        for i in m.offset..(m.offset + m.visible).min(rows) {
            let y = a.top + 50. + rh * (i - m.offset) as f32;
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
            let title = reply.map_or(row.name.as_str(), |r| r.info.name.as_str());
            self.text(
                Label,
                self.fit(
                    Label,
                    if title.is_empty() {
                        "Carve server"
                    } else {
                        title
                    },
                    map - name - 22.,
                ),
                name,
                cy - 10.,
                col,
            );
            self.text(
                Mono,
                self.fit(Mono, &row.address.to_string(), map - name - 22.),
                name,
                cy + 13.,
                DULL,
            );
            if let Some(reply) = reply {
                let v = reply.info;
                self.text(
                    Body,
                    self.fit(Body, &v.map, mode - map - 23.),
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
                self.center(
                    Mono,
                    &format!("{} / {}", v.players, v.capacity),
                    players,
                    cy,
                    WHITE,
                );
                let ms = reply.ping.as_secs_f64() * 1000.;
                let value = if ms < 1. {
                    "<1 ms".into()
                } else {
                    format!("{ms:.0} ms")
                };
                self.center(Body, &value, ping, cy, if ms < 80. { MINT } else { GOLD });
            } else {
                self.text(
                    Body,
                    if m.pending {
                        "Checking…"
                    } else {
                        "No response"
                    },
                    map,
                    cy,
                    SLATE,
                );
                for tx in [tick, players, ping] {
                    self.center(Body, "—", tx, cy, SLATE);
                }
            }
        }
        self.scrollbar(m, card, a.top + 51.);
        let y = (a.top + height + 17.).min(a.bottom - 91.);
        if let Some(row) = m.endpoints().get(m.selected) {
            let v = m.reply(row.address);
            let desc = if let Some(r) = v {
                let p = r.info.physics;
                format!(
                    "Air acceleration {}     •     Autobhop {}     •     Ramp fix {}",
                    p.air_accel,
                    on(p.autobhop),
                    on(p.ramp_fix)
                )
            } else {
                "Check the address or refresh to try again.".to_string()
            };
            let title = v.map_or(row.name.as_str(), |r| r.info.name.as_str());
            self.panel([a.x, y, a.w, 91.], [12, 32, 46, 246]);
            self.text(
                Label,
                self.fit(
                    Label,
                    if title.is_empty() {
                        "Carve server"
                    } else {
                        title
                    },
                    a.w - 250.,
                ),
                a.x + 30.,
                y + 31.,
                WHITE,
            );
            self.text(
                Body,
                self.fit(Body, &desc, a.w - 250.),
                a.x + 30.,
                y + 61.,
                DULL,
            );
            self.button(
                m,
                [a.end() - 212., y + 20., 189., 51.],
                Action::Go,
                "Connect",
                true,
            );
        } else {
            self.button(
                m,
                [a.x, y + 8., 242., 52.],
                Action::Open(Page::Connect),
                "Direct connect",
                true,
            );
        }
        self.footer(
            m,
            a,
            "↑ ↓  Select     Enter  Connect     F  Toggle favorite     F5  Refresh",
        );
    }

    fn direct(&mut self, m: &mut Lobby, a: Area) {
        let [w, h] = self.size;
        let x = (w * 0.082).clamp(a.x, a.x + 96.);
        let y = h * 0.495;
        let width = (w * 0.416).clamp(496., 650.);
        let left = x + 36.;
        let inside = width - 72.;
        self.panel([x, y - 158., width, 358.], PAPER);
        self.text(Title, "Direct connect", left, y - 103., WHITE);
        self.text(Body, "Server IP and port", left, y - 42., DULL);
        let value = m.direct;
        self.field(m, [left, y - 17., inside, 55.], &value, "127.0.0.1:27025");
        let favorite = address(&m.direct).ok().is_some_and(|a| m.favorite(a));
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
        let (s, c) = if let Some((s, err)) = &m.note {
            (&**s, if *err { ALERT } else { MINT })
        } else {
            ("The server map must be in your local library.", DULL)
        };
        self.text(Body, self.fit(Body, s, inside), left, y + 158., c);
        let at = self.cap(x, h - 45., "ENTER");
        self.text(Body, "Connect", at, h - 45., DULL);
        let at = self.cap(at + 105., h - 45., "CTRL + F");
        self.text(Body, "Toggle favorite", at, h - 45., DULL);
    }

    fn settings(&mut self, m: &mut Lobby, a: Area) {
        let binds = m.page == Page::Binds;
        let y = 137.;
        use crate::lobby::Section;
        let outer = a;
        let mut a = a;
        if binds {
            self.text(Label, "Key bindings", a.x, y, WHITE);
            self.button(
                m,
                [a.end() - 170., y - 20., 170., 40.],
                Action::Defaults,
                "Reset WASD",
                false,
            );
        } else {
            let mut l = a.x;
            for section in Section::ALL {
                let text = section.label();
                let width = self.width(Body, text) + 32.;
                let rect = [l, y - 18., width, 36.];
                let hot = self.hit(m, rect, Action::Section(section));
                if m.section == section || hot {
                    self.rect(rect, 8., if hot { RAISED } else { ACTIVE });
                }
                self.center(
                    Body,
                    text,
                    l + width / 2.,
                    y,
                    if m.section == section { MINT } else { DULL },
                );
                l += width + 6.;
            }
            if m.section == Section::Controls {
                self.button(
                    m,
                    [a.end() - 180., y - 20., 180., 40.],
                    Action::Open(Page::Binds),
                    "Key bindings",
                    true,
                );
            }
            if m.section == Section::Hud {
                a.w -= 256.;
                let left = a.end() + 16.;
                let x = left + 120.;
                let cy = a.top + 128.;
                self.panel([left, a.top, 240., 244.], PAPER);
                self.center(Small, "CROSSHAIR", x, a.top + 26., DULL);
                self.rect([left + 12., a.top + 51., 216., 154.], 8., theme::SURFACE_HI);
                let r = m.options.profile.data.hud.options.reticle;
                if m.options.crosshair && r.style != crate::config::Sight::Off {
                    self.reticle(r, [x, cy], 2.);
                } else {
                    self.center(Body, "Off", x, cy, SLATE);
                }
                self.center(Small, "2× preview", x, a.top + 224., DULL);
                if m.in_game {
                    self.button(
                        m,
                        [left, a.top + 258., 240., 42.],
                        Action::Studio,
                        "HUD Studio",
                        true,
                    );
                } else {
                    self.center(Small, "HUD Studio opens in play", x, a.top + 279., DULL);
                }
            }
        }
        let rh = a.rows(m, 44., 48.);
        self.panel([a.x, a.top, a.w, a.bottom - a.top], PAPER);
        let tx = a.x + 32.;
        let right = a.end() - 36.;
        let mid = a.x + a.w * 0.31;
        self.text(
            Small,
            if binds { "ACTION" } else { "SETTING" },
            tx,
            a.top + 25.,
            SLATE,
        );
        self.text(
            Small,
            if binds { "COMMAND" } else { "DETAILS" },
            mid,
            a.top + 25.,
            SLATE,
        );
        self.right(
            Small,
            if binds { "KEY" } else { "VALUE" },
            right,
            a.top + 25.,
            SLATE,
        );
        for i in m.offset..(m.offset + m.visible).min(m.count()) {
            let y = a.top + 48. + rh * (i - m.offset) as f32;
            let cy = y + (rh - 3.) * 0.5;
            let action = if binds {
                Action::Bind(i)
            } else {
                Action::Setting(i)
            };
            let col = self.row_highlight(m, [a.x + 10., y, a.w - 27., rh - 3.], action, i);
            if binds {
                let row = &m.rows[i];
                self.text(Body, &row.label, tx, cy, col);
                if matches!(row.cmd.as_str(), "+left" | "+right") {
                    self.text(Body, "Surf only · disabled in Bhop", mid, cy, GOLD);
                } else {
                    self.text(Mono, self.fit(Mono, &row.cmd, 0.40 * a.w), mid, cy, DULL);
                }
                let active = m.capture == Some(i);
                let label = if active {
                    "Press a key…"
                } else {
                    row.key_name.as_str()
                };
                let len = (self.width(Body, label) + 27.).max(48.);
                self.rect(
                    [right - len, cy - 14., len, 28.],
                    5.,
                    if active { MINT } else { UNDER },
                );
                self.center(
                    Body,
                    label,
                    right - len * 0.5,
                    cy,
                    if active { INK } else { WHITE },
                );
            } else {
                let s = m.section.fields()[i];
                self.text(Body, s.label(), tx, cy, col);
                let hint = match s {
                    Setting::Name if m.in_game => "Takes effect on the next join",
                    Setting::Textures | Setting::Limit if m.in_game => {
                        "Takes effect on the next map"
                    }
                    _ => s.hint(),
                };
                self.text(
                    Body,
                    self.fit(
                        Body,
                        hint,
                        if s.range().is_some() {
                            0.33 * a.w
                        } else {
                            0.43 * a.w
                        },
                    ),
                    mid,
                    cy,
                    DULL,
                );
                let active = m.edit == Some(s);
                let val = if active { m.value } else { s.value(&m.options) };
                let len = self.width(Mono, &val).min(a.w * 0.24);
                if active {
                    self.rect([right - len - 10., cy - 16., len + 20., 32.], 6., UNDER);
                    if m.highlighted() {
                        self.rect([right - len, cy - 11., len, 22.], 2., ACTIVE);
                    }
                    self.rect([right + 3., cy - 10., 2., 20.], 0., MINT);
                }
                if !active && let Some((lo, hi, _)) = s.range() {
                    let width = (a.w * 0.16).min(170.);
                    let x = right - width - 95.;
                    let mut muted = false;
                    if let Setting::Volume(channel) = s {
                        muted = channel.muted(m.options.profile.data.audio);
                        let button = [x - 80., cy - 13., 68., 26.];
                        let hot = self.hit(m, button, Action::Mute(channel));
                        self.rect(button, 5., if hot { RAISED } else { UNDER });
                        self.center(
                            Small,
                            if muted { "Unmute" } else { "Mute" },
                            x - 46.,
                            cy,
                            if muted { MINT } else { WHITE },
                        );
                    }
                    let fraction =
                        ((val.parse::<f32>().unwrap_or(lo) - lo) / (hi - lo)).clamp(0., 1.);
                    let hot = self.hit(m, [x, cy - 15., width, 30.], Action::Slider(s));
                    self.rect([x, cy - 2., width, 4.], 2., SLATE);
                    if fraction > 0. {
                        self.rect(
                            [x, cy - 2., width * fraction, 4.],
                            2.,
                            if muted { DULL } else { MINT },
                        );
                    }
                    self.rect(
                        [x + width * fraction - 5., cy - 7., 10., 14.],
                        5.,
                        if hot { MINT } else { WHITE },
                    );
                }
                let font = if s.toggle() { Body } else { Mono };
                self.right(
                    font,
                    self.fit(font, &val, a.w * 0.24),
                    right,
                    cy,
                    if s.toggle() && val.as_str() != "Off" {
                        MINT
                    } else {
                        WHITE
                    },
                );
            }
        }
        self.scrollbar(m, a, a.top + 50.);
        if let Some(i) = m.capture
            && m.conflict.is_some()
        {
            if m.rows.get(i).is_some_and(|r| r.key.is_some()) {
                self.button(
                    m,
                    [a.end() - 396., a.footer - 19., 122., 38.],
                    Action::Conflict(true),
                    "S   Swap",
                    false,
                );
            }
            self.button(
                m,
                [a.end() - 264., a.footer - 19., 130., 38.],
                Action::Conflict(false),
                "R   Replace",
                false,
            );
            self.button(
                m,
                [a.end() - 124., a.footer - 19., 124., 38.],
                Action::Back,
                "Esc   Cancel",
                false,
            );
            if let Some((msg, _)) = &m.note {
                self.text(Body, self.fit(Body, msg, a.w - 430.), a.x, a.footer, GOLD);
            }
            return;
        }
        let help = if m.capture.is_some() {
            "Press a key, chord, mouse button or wheel     Delete  Clear     Esc  Cancel"
        } else if m.edit.is_some() {
            "Enter  Save     Esc  Cancel"
        } else if binds {
            "Enter  Rebind     Choose Swap or Replace on conflicts"
        } else {
            "Enter  Edit or toggle     B  Key bindings"
        };
        self.footer(m, outer, help);
    }
}
