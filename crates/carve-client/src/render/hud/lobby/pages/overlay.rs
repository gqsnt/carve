use super::*;
use crate::lobby::{BrowseAction, Tab};
use carve_net::menu::{Choice, Kind};
use carve_plugins::Stance;
use carve_sim::Style;

impl Canvas<'_> {
    pub(in crate::render::hud::lobby) fn pages(&mut self, m: &mut Menu<'_>) {
        self.halo = false;
        let a = Area::new(self.size);
        if let Some((intent, _)) = m.room_confirm {
            use crate::interface::Intent;
            let (title, action) = match intent {
                Intent::Browse(carve_net::browse::Ask::Solo(_)) => {
                    ("Change room map?", "Set Room Map")
                }
                Intent::Browse(carve_net::browse::Ask::Leave) => {
                    ("Close Solo Room?", "Close Solo Room")
                }
                Intent::Disconnect => ("Close room and disconnect?", "Disconnect"),
                Intent::Quit => ("Close room and quit?", "Quit"),
                _ => ("Leaving closes your Solo Room", "Continue"),
            };
            let x = (self.size[0] - 510.) * 0.5;
            let y = (self.size[1] - 188.) * 0.5;
            self.rect([0., 0., self.size[0], self.size[1]], 0., [0, 6, 16, 130]);
            self.panel([x, y, 510., 188.], PAPER);
            self.text(Label, title, x + 25., y + 40., WHITE);
            self.text(
                Body,
                "Your run, checkpoints and saved ghosts will be cleared.",
                x + 25.,
                y + 79.,
                DULL,
            );
            self.button(
                m,
                [x + 25., y + 120., 209., 42.],
                Action::Confirm(false),
                "Esc   Cancel",
                false,
            );
            self.button(
                m,
                [x + 248., y + 120., 237., 42.],
                Action::Confirm(true),
                action,
                true,
            );
            return;
        }
        if let Some(tool) = m.tool() {
            self.tool_hud(m, tool);
            if m.palette.is_some() {
                self.quick(m);
            }
            return;
        }
        let y = a.top - 116.;
        let left = a.x - 27.;
        let width = a.w + 54.;
        let top = y - 35.;
        self.panel(
            [left, top, width, a.footer + 32. - top],
            if m.has_session() {
                [8, 23, 40, 218]
            } else {
                PAPER
            },
        );
        self.rect(
            [left + 1., top + 1., width - 2., 69.],
            12.,
            [7, 20, 35, 165],
        );
        self.rect([left, y + 34., width, 1.], 0., LINE);
        self.mark(a.x + 10., y);
        self.text(Time, "carve", a.x + 32., y, WHITE);
        self.hit(m, [a.x, y - 28., 111., 56.], Action::Open(Page::Home));
        let mut x = a.x + 136.;
        for tab in Tab::ALL {
            let label = tab.label();
            let tw = self.width(Label, label);
            let current = if m.page == Page::Ranks && !m.live.current_hub {
                tab == Tab::Local
            } else {
                m.page.tab() == tab
            };
            let hot = self.hit(
                m,
                [x - 16., y - 32., tw + 32., 64.],
                Action::Open(tab.page()),
            );
            if current {
                self.rect([x - 9., y + 32., tw + 18., 3.], 1., MINT);
            }
            self.text(
                Label,
                label,
                x,
                y,
                if current {
                    MINT
                } else if hot {
                    WHITE
                } else {
                    DULL
                },
            );
            x += tw + 39.;
        }
        let end = a.end();
        if m.has_session() || m.live.current_hub {
            let pill = [x, y - 23., (end - 224. - x).min(325.), 46.];
            let session = if m.live.current_hub {
                Page::Home
            } else {
                Page::Maps
            };
            let hot = self.hit(m, pill, Action::Open(session));
            self.rect(pill, 23., if hot { ACTIVE } else { [16, 46, 54, 255] });
            self.rect([x + 14., y - 4., 8., 8.], 4., MINT);
            let name = if m.live.current_hub {
                let ch = if m.live.solo() {
                    "Solo Room"
                } else {
                    m.live
                        .worlds
                        .iter()
                        .find(|d| d.current)
                        .map_or("Hub Lobby", |d| d.row.label.as_str())
                };
                caption!("{} · {ch}", m.live.name)
            } else {
                caption!("Local")
            };
            self.text(
                Small,
                self.fit(Small, &name, pill[2] - 43.),
                x + 30.,
                y - 9.,
                WHITE,
            );
            self.text(
                Small,
                self.fit(
                    Small,
                    m.live.map.as_deref().unwrap_or("No channel"),
                    pill[2] - 43.,
                ),
                x + 30.,
                y + 10.,
                MINT,
            );
        }
        self.button(
            m,
            [end - 210., y - 18., 94., 36.],
            Action::Palette,
            "Ctrl + K",
            false,
        );
        let quit = !m.has_session()
            && !m.live.current_hub
            && m.page == Page::Home
            && m.root()
            && m.directory == Directory::Hubs;
        let direct = m.page == Page::Ranks && m.browse.direct && m.has_session();
        let action = if quit {
            Action::Quit
        } else if direct {
            Action::Resume
        } else {
            Action::Back
        };
        let hot = self.hit(m, [end - 113., y - 21., 118., 42.], action);
        let label = if quit {
            "Quit"
        } else if m.has_session() && (m.root() || direct) {
            "Esc  Resume"
        } else {
            "Esc  Back"
        };
        self.right(
            Body,
            label,
            end,
            y,
            if hot {
                WHITE
            } else if quit {
                ALERT
            } else {
                DULL
            },
        );
        match m.page {
            _ if m.directory_page() => self.servers(m, a),
            Page::Home => self.destinations(m, a),
            Page::Maps => self.maps(m, a),
            Page::Connect => self.direct(m, a),
            Page::Settings | Page::Binds => self.settings(m, a),
            Page::Ranks | Page::Practice if !m.has_session() && !m.live.current_hub => {
                self.no_course(m, a)
            }
            Page::Ranks if m.live.sheet.is_none() => self.record_page(m, a),
            Page::HubMaps if m.live.sheet.is_none() => self.hub_maps(m, a),
            Page::Practice => self.practice(m, a),
            _ => self.table_page(m, a),
        }
        if m.palette.is_some() {
            self.quick(m);
        }
    }
    pub(super) fn workspace(&mut self, m: &mut Menu<'_>, a: Area) {
        let y = a.top - 41.;
        self.chip(
            m,
            [a.x, y - 18., 119., 36.],
            Action::Directory(Directory::Hubs),
            "← All Hubs",
            false,
        );
        self.text(
            Label,
            self.fit(Label, &m.live.name, a.w - 520.),
            a.x + 138.,
            y - 11.,
            WHITE,
        );
        self.text(
            Small,
            &caption!("{} online", m.live.online),
            a.x + 138.,
            y + 12.,
            DULL,
        );
        if m.has_session() && m.live.status.is_some() {
            self.chip(
                m,
                [a.end() - 314., y - 18., 177., 36.],
                Action::Browse(BrowseAction::Leave),
                m.live.leave_label(),
                false,
            );
        }
        self.button(
            m,
            [a.end() - 127., y - 18., 127., 36.],
            Action::Disconnect,
            "Disconnect",
            false,
        );
        self.chip(
            m,
            [a.x, a.top, 119., 36.],
            Action::Open(Page::Home),
            "Channels",
            m.page == Page::Home,
        );
        self.chip(
            m,
            [a.x + 123., a.top, 94., 36.],
            Action::Open(Page::HubMaps),
            "Maps",
            m.page == Page::HubMaps,
        );
    }
    fn destinations(&mut self, m: &mut Menu<'_>, mut a: Area) {
        self.workspace(m, a);
        a.top += 54.;
        if m.live.solo()
            && let Some(map) = m.live.map
        {
            self.panel([a.x, a.top, a.w - 17., 69.], [16, 49, 58, 225]);
            self.text(Label, "Solo Room", a.x + 21., a.top + 22., MINT);
            self.text(Small, "Playing", a.x + 21., a.top + 48., MINT);
            self.text(
                Mono,
                self.fit(Mono, &map, a.w * 0.33),
                a.x + a.w * 0.32,
                a.top + 34.,
                WHITE,
            );
            self.button(
                m,
                [a.end() - 292., a.top + 16., 145., 36.],
                Action::Open(Page::HubMaps),
                "Change Map",
                false,
            );
            self.button(
                m,
                [a.end() - 137., a.top + 16., 94., 36.],
                Action::Browse(BrowseAction::Leave),
                "Close",
                false,
            );
            a.top += 78.;
        }
        let rh = a.rows(m, 76., 0.).min(92.);
        for i in m.out.offset..(m.out.offset + m.out.visible).min(m.count()) {
            let item = &m.source.live.worlds[i];
            let row = &item.row;
            let y = a.top + rh * (i - m.out.offset) as f32;
            let action = item.to.map_or(Action::Choose(i), Action::World);
            let r = [a.x, y, a.w - 17., rh - 9.];
            let hot = self.hit(m, r, action);
            self.panel(
                r,
                if item.current {
                    [16, 49, 58, 225]
                } else if hot || i == m.out.selected {
                    RAISED
                } else {
                    UNDER
                },
            );
            let x = a.x + 21.;
            let cy = y + (rh - 9.) * 0.5;
            self.text(
                Label,
                self.fit(Label, &row.label, a.w * 0.35),
                x,
                cy - 13.,
                if item.current { MINT } else { WHITE },
            );
            let tier = row.tier.map_or_else(|| caption!("—"), |t| caption!("T{t}"));
            self.text(
                Small,
                &caption!("{tier}  ·  {} online", row.players),
                x,
                cy + 13.,
                DULL,
            );
            self.text(
                Mono,
                self.fit(Mono, row.map.as_deref().unwrap_or("—"), a.w * 0.42),
                a.x + a.w * 0.38,
                cy,
                WHITE,
            );
            if item.current {
                self.right(Body, "Playing", a.end() - 48., cy, MINT);
            } else if item.to.is_some() {
                self.button(
                    m,
                    [a.end() - 132., cy - 18., 89., 36.],
                    action,
                    "Join",
                    false,
                );
            }
        }
        self.scrollbar(m, a, a.top);
        self.footer(m, a, "↑ ↓   Select     Enter   Join");
    }
    fn no_course(&mut self, m: &mut Menu<'_>, a: Area) {
        let x = a.x + a.w * 0.5;
        let y = 0.46 * self.size[1];
        self.panel([x - 295., y - 112., 590., 248.], PAPER);
        self.center(
            Time,
            if m.page == Page::Ranks {
                "Course records"
            } else {
                "Practice tools"
            },
            x,
            y - 58.,
            WHITE,
        );
        self.center(
            Body,
            "Open a local map or join a server to get started.",
            x,
            y - 10.,
            DULL,
        );
        self.button(
            m,
            [x - 230., y + 43., 215., 46.],
            Action::Open(Page::Maps),
            "Local maps",
            true,
        );
        self.button(
            m,
            [x + 15., y + 43., 215., 46.],
            Action::Open(Page::Connect),
            "Direct connect",
            false,
        );
    }

    fn table_page(&mut self, m: &mut Menu<'_>, mut a: Area) {
        let kind = m.page.table().unwrap_or(Kind::Records);
        let y = a.top - 46.;
        if kind == Kind::Records {
            self.text(Time, "Records", a.x, y, WHITE);
            self.text(
                Body,
                self.fit(Body, m.live.map.as_deref().unwrap_or_default(), a.w - 836.),
                a.x + 141.,
                y,
                DULL,
            );
            if let Some(t) = m.live.sheet.as_ref() {
                let b = t.board;
                let label = if b.track > 0 {
                    caption!("Bonus {}", b.track)
                } else if b.stage > 0 {
                    caption!("Stage {}", b.stage)
                } else {
                    caption!("Main")
                };
                for (idx, text) in [label.as_str(), b.style.label()].into_iter().enumerate() {
                    let x = a.end() - 546. + idx as f32 * 280.;
                    self.rect([x, y - 22., 266., 44.], 8., PAPER);
                    self.center(Body, text, x + 133., y, WHITE);
                    for forward in [true, false] {
                        self.button(
                            m,
                            [x + if forward { 223. } else { 5. }, y - 17., 38., 34.],
                            Action::Board {
                                style: idx == 1,
                                forward,
                            },
                            if forward { "→" } else { "←" },
                            false,
                        );
                    }
                }
            }
        } else if m.page.search_maps() {
            let mut x = a.x;
            for (page, text) in [(Page::HubMaps, "All maps"), (Page::Maps, "Local files")] {
                let w = self.width(Body, text) + 41.;
                let on = m.page == page;
                let r = [x, y - 20., w, 40.];
                let hot = self.hit(m, r, Action::Open(page));
                self.rect(
                    r,
                    7.,
                    if on {
                        ACTIVE
                    } else if hot {
                        RAISED
                    } else {
                        PAPER
                    },
                );
                self.center(Body, text, x + 0.5 * w, y, if on { MINT } else { DULL });
                x += w + 9.;
            }
            let search = m.live.query;
            self.field(
                m,
                [a.end() - 350., y - 22., 350., 44.],
                &search,
                "Search maps",
            );
        } else {
            self.text(
                Time,
                match kind {
                    Kind::Styles => "Movement style",
                    _ => "Map list",
                },
                a.x,
                y,
                WHITE,
            );
        }
        a.bottom = a.bottom.min(a.top + 554.);
        self.sheet_rows(m, a, kind);
        self.footer(m,a,match kind {
            Kind::Records=>"← →   Track     Ctrl + ← →   Style     ↑ ↓   Record     Enter   Watch     PgUp / PgDn   Page",
            _=>"↑ ↓   Select     Enter   Choose     PgUp / PgDn   Page     Esc   Close",
        });
    }

    fn sheet_rows(&mut self, m: &mut Menu<'_>, a: Area, kind: Kind) {
        let [x, y, w, h] = [a.x, a.top, a.w, a.bottom - a.top];
        self.panel([x, y, w, h], PAPER);
        let Some(sheet) = m.live.sheet.as_ref() else {
            self.center(
                Body,
                "Waiting for course data…",
                x + w * 0.5,
                y + h * 0.5,
                DULL,
            );
            return;
        };
        let records = kind == Kind::Records;
        let saves = kind == Kind::Saves;
        let (left, right) = match kind {
            Kind::Records => ("RANK      RUNNER", "TIME"),
            Kind::Saves => ("SLOT      STAGE", "SPEED     /     TIME"),
            Kind::Styles => ("STYLE", "STATUS"),
            _ => ("MAP", "STATUS"),
        };
        let end = x + w;
        let d = if records {
            x + w * 0.55
        } else if saves {
            end - 128.
        } else {
            end - 233.
        };
        self.text(Small, left, x + 32., y + 32., SLATE);
        self.right(Small, right, d, y + 32., SLATE);
        if sheet.rows.is_empty() {
            self.center(
                Label,
                match kind {
                    Kind::Saves => "No saved locations",
                    Kind::Records => "No finishes on this board",
                    _ => "No matches",
                },
                x + w * 0.5,
                y + h * 0.47,
                WHITE,
            );
            if saves {
                self.center(
                    Body,
                    "Save a position to return here at the same speed.",
                    x + w * 0.5,
                    y + h * 0.47 + 33.,
                    DULL,
                );
            }
        }
        let (page, pages, n) = (sheet.page, sheet.pages, sheet.rows.len());
        let rh = ((h - 127.) / 5.).clamp(34., 85.);
        m.out.visible = 5;
        for i in 0..n {
            let Ok(index) = u8::try_from(i) else {
                break;
            };
            let t = y + 58. + i as f32 * rh;
            let col = self.row_highlight(m, [x + 13., t, w - 26., rh - 4.], Action::Choose(i), i);
            let Some(s) = m.live.sheet.as_ref() else {
                break;
            };
            let row = s.rows[i];
            let cy = t + (rh - 4.) * 0.5;
            let mut l = x + 32.;
            if records {
                let rank = usize::from(page - 1) * carve_net::menu::ROWS + i + 1;
                self.text(
                    Mono,
                    &caption!("#{rank}"),
                    l,
                    cy,
                    if rank == 1 { GOLD } else { DULL },
                );
                l += 73.;
            }
            let name = s.maps.get(i).map_or(row.label.as_str(), |v| v.as_str());
            let room = d - l - self.width(Mono, &row.detail) - 42.;
            self.text(Label, self.fit(Label, name, room), l, cy, col);
            self.right(Mono, &row.detail, d, cy, if records { WHITE } else { DULL });
            if records {
                self.button(
                    m,
                    [end - 189., cy - 17., 158., 34.],
                    Action::Ask(Choice::Watch(index)),
                    "Watch replay",
                    false,
                );
            } else {
                let action = match kind {
                    Kind::Saves => "Load",
                    Kind::Styles => "Apply",
                    Kind::Maps if m.options.connect.is_none() => "Play local",
                    Kind::Maps => "Nominate",
                    _ => "Select",
                };
                self.right(Body, action, end - 36., cy, MINT);
            }
        }
        let foot = a.bottom - 35.;
        if records {
            self.button(
                m,
                [x + 22., foot - 17., 163., 34.],
                Action::Ask(Choice::Alternate),
                PR_BUTTON,
                false,
            );
        }
        if page > 1 {
            self.button(
                m,
                [end - 237., foot - 17., 60., 34.],
                Action::Ask(Choice::Previous),
                "←",
                false,
            );
        }
        self.center(Mono, &caption!("{page} / {pages}"), end - 127., foot, DULL);
        if page < pages {
            self.button(
                m,
                [end - 77., foot - 17., 54., 34.],
                Action::Ask(Choice::Next),
                "→",
                false,
            );
        }
    }
    fn practice(&mut self, m: &mut Menu<'_>, a: Area) {
        let y = 137.;
        self.text(Time, "Practice", a.x, y, WHITE);
        self.text(
            Body,
            self.fit(Body, m.live.map.as_deref().unwrap_or_default(), a.w - 570.),
            a.x + 149.,
            y,
            DULL,
        );
        let practicing = m.live.stance == Stance::Practice;
        self.button(
            m,
            [a.end() - 236., y - 22., 236., 44.],
            Action::Command("!p"),
            if practicing {
                "Return to run"
            } else {
                "Enter practice"
            },
            true,
        );
        let width = (a.w * 0.365).max(412.);
        let left = Area {
            w: a.w - width - 19.,
            ..a
        };
        let top = a.top;
        let x = left.end() + 19.;
        let inner = width - 48.;
        let l = x + 24.;
        self.panel([x, top, width, a.bottom - top], PAPER);
        self.text(Small, "MOVEMENT STYLE", l, top + 33., DULL);
        let col = (inner - 16.) / 3.;
        for (i, s) in Style::ALL.into_iter().enumerate() {
            let rect = [
                l + (col + 8.) * (i % 3) as f32,
                top + 56. + (i / 3) as f32 * 46.,
                col,
                38.,
            ];
            let hot = self.hit(m, rect, Action::Style(s));
            let on = m.live.style == s;
            self.rect(
                rect,
                7.,
                if on {
                    ACTIVE
                } else if hot {
                    RAISED
                } else {
                    UNDER
                },
            );
            self.center(
                Body,
                s.label(),
                rect[0] + col * 0.5,
                rect[1] + 19.,
                if on { MINT } else { WHITE },
            );
        }
        let step = ((a.bottom - top - 300.) / 4.).clamp(34., 56.);
        for (i, (label, on, action)) in [
            ("Noclip", m.live.noclip, Action::Command("!noclip")),
            ("Show zones   ·   F8", m.options.zones, Action::Zones),
            ("Hide players", m.live.hidden, Action::Command("!hide")),
        ]
        .into_iter()
        .enumerate()
        {
            let t = top + 177. + step * i as f32;
            let hot = self.hit(m, [l, t - step * 0.5, inner, step], action);
            self.text(Body, label, l, t, if hot { MINT } else { WHITE });
            self.rect(
                [l + inner - 39., t - 11., 39., 22.],
                11.,
                if on { MINT } else { RAISED },
            );
            self.rect(
                [l + inner - if on { 20. } else { 36. }, t - 8., 16., 16.],
                8.,
                if on { INK } else { DULL },
            );
        }
        let t = top + 185. + 3. * step;
        self.text(Small, "LOADOUT", l, t, DULL);
        let col = (inner - 16.) / 3.;
        for (i, (cmd, name)) in [
            ("!knife", "Knife"),
            ("!scout", "Scout"),
            ("!glock", "Glock"),
            ("!usp", "USP"),
            ("!drop", "Empty"),
            ("!lastinv", "Last"),
        ]
        .into_iter()
        .enumerate()
        {
            let rect = [
                l + (col + 8.) * (i % 3) as f32,
                t + 24. + (i / 3) as f32 * 44.,
                col,
                36.,
            ];
            let hot = self.hit(m, rect, Action::Command(cmd));
            let on = m.live.tool.label().eq_ignore_ascii_case(name);
            self.rect(
                rect,
                7.,
                if on {
                    ACTIVE
                } else if hot {
                    RAISED
                } else {
                    UNDER
                },
            );
            self.center(
                Body,
                name,
                rect[0] + col * 0.5,
                rect[1] + 18.,
                if on { MINT } else { WHITE },
            );
        }
        self.sheet_rows(
            m,
            Area {
                top: top + 75.,
                ..left
            },
            Kind::Saves,
        );
        self.text(Label, "Saved locations", left.x, top + 30., WHITE);
        self.button(
            m,
            [left.end() - 173., top + 9., 173., 42.],
            Action::Command("!save"),
            "Save location",
            false,
        );
        self.footer(
            m,
            a,
            "Loading a save or using noclip puts you in unranked practice.",
        );
    }

    fn quick(&mut self, m: &mut Menu<'_>) {
        let Some(p) = m.palette.as_deref() else {
            return;
        };
        let [w, h] = self.size;
        let width = (w - 82.).min(732.);
        let rows = p.results.len().min(9);
        let start = p.selected.saturating_sub(8);
        let rh = ((h - 220.) / 9.).clamp(32., 50.);
        let height = 154. + rows.max(1) as f32 * rh;
        let x = (w - width) * 0.5;
        let y = (h - height) * 0.35;
        self.rect([0., 0., w, h], 0., theme::alpha(theme::BACKDROP, 209));
        self.panel([x, y, width, height], theme::SURFACE);
        self.ring(x + 38., y + 40., 9., 2., MINT);
        self.line([x + 44., y + 47.], [x + 50., y + 53.], 2., MINT);
        let text = self.fit(Label, &p.query, width - 170.);
        if text.is_empty() {
            self.text(
                Label,
                "Search maps, settings and actions",
                x + 71.,
                y + 42.,
                SLATE,
            );
        } else {
            self.text(Label, text, x + 71., y + 42., WHITE);
        }
        self.rect(
            [x + 69. + self.width(Label, text), y + 31., 2., 22.],
            1.,
            MINT,
        );
        self.cap(x + width - 73., y + 42., "ESC");
        self.rect([x + 18., y + 82., width - 36., 1.], 0., LINE);
        m.out.hits.clear();
        if rows == 0 {
            self.center(Body, "No matching actions", w * 0.5, y + 115., DULL);
        }
        for i in 0..rows {
            let Some(p) = m.palette.as_deref() else {
                break;
            };
            let idx = start + i;
            let r = p.results[idx];
            let selected = p.selected == idx;
            let t = y + 95. + rh * i as f32;
            let rect = [x + 14., t, width - 28., rh - 3.];
            let hot = self.hit(m, rect, Action::Quick(idx));
            if selected || hot {
                self.rect(rect, 7., if selected { ACTIVE } else { RAISED });
            }
            let cy = t + (rh - 3.) * 0.5;
            self.text(
                Body,
                self.fit(Body, &r.label, width - 294.),
                x + 37.,
                cy,
                if selected { MINT } else { WHITE },
            );
            self.right(Small, r.group, x + width - 82., cy, DULL);
            if selected {
                self.arrow(x + width - 44., cy, 14., MINT);
            }
        }
        self.text(
            Small,
            "↑ ↓   Choose      Enter   Open      Esc   Dismiss",
            x + 34.,
            y + height - 29.,
            DULL,
        );
    }
}
