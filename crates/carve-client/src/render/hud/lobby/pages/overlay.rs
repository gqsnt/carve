use super::*;
use crate::lobby::{Scope, Tab};
use carve_net::{
    menu::{Choice, Kind},
    world::{DirectoryState, Navigate, flags},
};
use carve_sim::{Style, game::Stance};

impl Canvas<'_> {
    pub(in crate::render::hud::lobby) fn pages(&mut self, m: &mut Lobby) {
        self.halo = false;
        let mut a = Area::new(self.size);
        let y = 45.;
        let [w, _] = self.size;
        self.rect([0., 0., w, 89.], 0., theme::alpha(theme::SURFACE, 220));
        self.rect([0., 88., w, 1.], 0., LINE);
        self.mark(a.x + 12., y);
        self.text(Time, "carve", a.x + 34., y, WHITE);
        self.hit(m, [a.x, y - 28., 120., 56.], Action::Open(Page::Home));
        let mut x = a.x + 165.;
        for tab in Tab::ALL {
            let text = tab.label();
            let width = self.width(Label, text);
            let hot = self.hit(
                m,
                [x - 16., y - 36., width + 32., 72.],
                Action::Open(tab.page()),
            );
            let current = m.page.tab() == tab;
            if current {
                self.rect([x - 3., 86., width + 6., 3.], 1., MINT);
            }
            self.text(
                Label,
                text,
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
            x += width + 47.;
        }
        let hot = self.hit(m, [a.end() - 322., y - 20., 173., 40.], Action::Palette);
        self.rect(
            [a.end() - 322., y - 20., 173., 40.],
            8.,
            if hot { RAISED } else { UNDER },
        );
        self.text(
            Body,
            "Search",
            a.end() - 308.,
            y,
            if hot { WHITE } else { DULL },
        );
        self.cap(a.end() - 231., y, "CTRL + K");
        let action = if m.in_game {
            Action::Resume
        } else if m.page == Page::Home {
            Action::Quit
        } else {
            Action::Back
        };
        let hot = self.hit(m, [a.end() - 132., y - 20., 132., 40.], action);
        if m.in_game || m.page != Page::Home {
            self.cap(a.end() - 118., y, "ESC");
        }
        self.right(
            Body,
            if m.in_game {
                "Resume"
            } else if m.page == Page::Home {
                "Quit"
            } else {
                "Back"
            },
            a.end() - 7.,
            y,
            if hot { MINT } else { WHITE },
        );
        if m.page.tab() == Tab::Play {
            self.play_nav(m, a);
            if matches!(
                m.page,
                Page::Maps
                    | Page::Favorites
                    | Page::HubMaps
                    | Page::Unfinished
                    | Page::RoomMaps
                    | Page::Sheet(_)
            ) {
                a.top += 64.;
            }
        }
        match m.page {
            Page::Home | Page::Rooms => self.destinations(m, a),
            Page::Maps => self.maps(m, a),
            Page::Favorites => self.servers(m, a),
            Page::Connect => self.direct(m, a),
            Page::Settings | Page::Binds => self.settings(m, a),
            Page::Ranks | Page::Practice if !m.in_game => self.no_course(m, a),
            Page::Practice => self.practice(m, a),
            _ => self.table_page(m, a),
        }
        if m.palette.is_some() {
            self.quick(m);
        }
        if let Some(progress) = m.live.hold {
            self.hold(progress);
        }
    }

    fn play_nav(&mut self, m: &mut Lobby, a: Area) {
        let mut x = a.x;
        for (page, label) in [
            (Page::Home, "Channels"),
            (Page::HubMaps, "Maps"),
            (Page::Rooms, "Rooms"),
            (Page::Maps, "Local"),
            (Page::Favorites, "Favorites"),
            (Page::Connect, "Direct connect"),
        ] {
            let on = m.page == page
                || matches!(
                    (m.page, page),
                    (Page::Unfinished, Page::HubMaps) | (Page::RoomMaps, Page::Rooms)
                );
            let w = self.width(Body, label) + 32.;
            let r = [x, 118., w, 38.];
            let hot = self.hit(
                m,
                r,
                Action::Open(if page == Page::HubMaps && !m.in_game {
                    Page::Maps
                } else {
                    page
                }),
            );
            if hot || on {
                self.rect(r, 8., if on { ACTIVE } else { RAISED });
            }
            self.center(Body, label, x + w * 0.5, 137., if on { MINT } else { DULL });
            x += w + 4.;
        }
        if m.live.extension {
            self.button(
                m,
                [a.end() - 153., 118., 153., 38.],
                Action::Open(Page::Sheet(Kind::Extension)),
                "Event controls",
                false,
            );
            return;
        }
        let tag = if m.live.current_hub && m.in_game {
            "HUB"
        } else if m.in_game {
            "SESSION"
        } else {
            "PLAYER"
        };
        let label = caption!("{tag}   /   {}", m.options.name);
        self.right(
            Small,
            self.fit(Small, &label, a.end() - x - 20.),
            a.end(),
            137.,
            DULL,
        );
    }
    fn destinations(&mut self, m: &mut Lobby, a: Area) {
        let rooms = m.page == Page::Rooms;
        let side = (a.w * 0.295).max(340.);
        let width = a.w - side - 20.;
        let y = a.top;
        let height = a.bottom - y;
        let left = a.x;
        let right = left + width;
        let list = Area { w: width, ..a };
        let count = m.count();
        let rh = a.rows(m, 74., 74.).min(88.);
        self.panel([left, y, width, height], PAPER);
        let offline = count == 0 && !rooms;
        let title = if rooms {
            "Rooms"
        } else if offline {
            "Play"
        } else {
            "Channels"
        };
        self.text(Time, title, left + 28., y + 37., WHITE);
        if !offline {
            let total = m
                .live
                .rows(rooms)
                .map(|(_, d)| u32::from(d.row.players))
                .sum::<u32>();
            self.right(
                Mono,
                &caption!("{total} playing"),
                right - 30.,
                y + 37.,
                DULL,
            );
        }
        if count == 0 && rooms {
            self.center(
                Label,
                "No visible rooms",
                left + width * 0.5,
                y + height * 0.47,
                WHITE,
            );
            self.center(
                Body,
                if m.live.current_hub {
                    "Public rooms and private invitations appear here."
                } else {
                    "Join a Hub to browse its rooms."
                },
                left + width * 0.5,
                y + height * 0.47 + 34.,
                DULL,
            );
        }
        if offline {
            let step = ((height - 136.) / 5.).clamp(46., 76.);
            for (i, (action, text)) in HOME.iter().enumerate() {
                let cy = y + 77. + (i as f32 + 0.5) * step;
                let r = [left + 16., cy - step / 2., width - 32., step - 6.];
                let hot = self.hit(m, r, *action);
                let on = hot || m.home == i;
                if on {
                    self.rect(r, 9., if hot { ACTIVE } else { RAISED });
                }
                let ink = if on { MINT } else { WHITE };
                self.symbol(i, left + 47., cy - 3., ink);
                self.text(Label, text, left + 84., cy - 3., ink);
                if i == 0 {
                    self.right(
                        Mono,
                        &caption!("{} maps", m.maps.files().len()),
                        right - 83.,
                        cy - 3.,
                        DULL,
                    );
                }
                self.arrow(right - 46., cy - 3., 13., if on { MINT } else { SLATE });
            }
            self.text(
                Body,
                "Connect to a Hub for live channels and private rooms.",
                left + 31.,
                a.bottom - 34.,
                DULL,
            );
        }
        for i in m.offset..(m.offset + m.visible).min(count) {
            let t = y + 74. + (i - m.offset) as f32 * rh;
            let cy = t + rh * 0.5 - 3.;
            let bounds = [left + 14., t, width - 32., rh - 6.];
            let Some((_, d)) = m.live.rows(rooms).nth(i) else {
                continue;
            };
            let action = if let Some(to) = d.to {
                Action::World(to)
            } else {
                Action::Choose(i)
            };
            let col = self.row_highlight(m, bounds, action, i);
            let Some((_, d)) = m.live.rows(rooms).nth(i) else {
                continue;
            };
            let row = &d.row;
            let (status, color) = if d.current {
                ("Here", MINT)
            } else if d.locked {
                ("Locked", GOLD)
            } else if row.flags & flags::WATCH_ONLY != 0 {
                ("Watch only", DULL)
            } else {
                match row.state {
                    DirectoryState::Active => ("Join", MINT),
                    DirectoryState::Dormant => ("Start", theme::SKY),
                    DirectoryState::Preparing => ("Preparing", DULL),
                    DirectoryState::Overtime => ("Overtime", GOLD),
                    DirectoryState::Draining => ("Closing", DULL),
                }
            };
            let tint = if d.locked { DULL } else { col };
            let x = left + 36.;
            self.rect([x, cy - 4., 8., 8.], 4., color);
            self.text(
                Label,
                self.fit(Label, &row.label, width - 360.),
                x + 23.,
                cy - 12.,
                tint,
            );
            let map = row.map.as_deref().unwrap_or("Map pending");
            let mut desc = caption!("{map}");
            if let Some(tier) = row.tier {
                desc = caption!("{map}   ·   T{tier}");
            }
            if row.state == DirectoryState::Dormant {
                desc = caption!("{desc}   ·   Dormant");
            } else if row.flags & flags::PRIVATE != 0 {
                desc = caption!("{desc}   ·   Private");
            }
            self.text(
                Body,
                self.fit(Body, &desc, width - 360.),
                x + 23.,
                cy + 13.,
                DULL,
            );
            self.right(
                Mono,
                &caption!("{} / {}", row.players, row.capacity),
                right - 191.,
                cy,
                WHITE,
            );
            self.rect(
                [right - 153., cy - 17., 117., 34.],
                8.,
                theme::alpha(color, 23),
            );
            self.center(Body, status, right - 94.5, cy, color);
        }
        self.scrollbar(m, list, y + 78.);
        let x = right + 20.;
        self.panel([x, y, side, height], PAPER);
        let x = x + 24.;
        let b = side - 48.;
        if rooms {
            self.room_tools(m, x, y, b);
        } else {
            self.text(
                Small,
                if m.in_game {
                    "CURRENT SESSION"
                } else {
                    "LOCAL LIBRARY"
                },
                x,
                y + 34.,
                MINT,
            );
            let title = if m.in_game {
                caption!("{}", m.live.map)
            } else {
                caption!("{} maps", m.maps.files().len())
            };
            self.text(Time, self.fit(Time, &title, b), x, y + 77., WHITE);
            let detail = if m.in_game {
                caption!("{:?}   ·   {}", m.live.stance, m.live.style.label())
            } else {
                caption!("{} saved servers", m.options.profile.data.favorites.len())
            };
            self.text(Body, &detail, x, y + 110., DULL);
            if m.in_game {
                let r = [x, y + 146., b, 46.];
                let hot = self.hit(m, r, Action::Resume);
                self.rect(r, 7., if hot { [157, 255, 225, 255] } else { MINT });
                self.text(Label, "Resume", x + 20., y + 169., theme::BADGE_INK);
                self.right(Mono, "ESC", x + b - 20., y + 169., theme::BADGE_INK);
                self.button(
                    m,
                    [x, y + 204., b, 44.],
                    Action::Command("!r"),
                    "Restart",
                    false,
                );
                self.button(
                    m,
                    [x, y + 260., b, 44.],
                    Action::Open(Page::Ranks),
                    "View records",
                    false,
                );
                self.button(
                    m,
                    [x, a.bottom - 70., b, 42.],
                    Action::Disconnect,
                    "Disconnect",
                    false,
                );
            } else {
                self.button(
                    m,
                    [x, y + 146., b, 46.],
                    Action::Open(Page::Maps),
                    "Browse maps",
                    true,
                );
                self.button(
                    m,
                    [x, y + 204., b, 44.],
                    Action::Open(Page::Connect),
                    "Direct connect",
                    false,
                );
            }
            let top = y + 343.;
            if !m.live.party.is_empty() && top + 64. < a.bottom - 78. {
                self.text(Small, "PARTY", x, top, MINT);
                for i in 0..m.live.party.len() {
                    let cy = top + 35. + 33. * i as f32;
                    if cy > a.bottom - 87. {
                        break;
                    }
                    let p = &m.live.party[i];
                    self.text(Body, self.fit(Body, &p.name, b - 90.), x, cy, WHITE);
                    if p.epoch != 0 && p.epoch != m.live.epoch {
                        let action = Action::World(Navigate::Join(p.session));
                        self.button(
                            m,
                            [x + b - 81., cy - 14., 81., 28.],
                            action,
                            "Follow",
                            false,
                        );
                    } else {
                        self.right(
                            Small,
                            if p.epoch == 0 { "Private" } else { "Here" },
                            x + b,
                            cy,
                            DULL,
                        );
                    }
                }
            }
        }
        self.footer(
            m,
            a,
            if rooms {
                "Only rooms you can see are listed."
            } else {
                "↑ ↓   Select     Enter   Open     Tab   Cycle tabs     `   Console"
            },
        );
    }
    fn room_tools(&mut self, m: &mut Lobby, x: f32, y: f32, w: f32) {
        self.text(Small, "PRIVATE ROOM", x, y + 34., MINT);
        if !m.live.entitled {
            self.text(Label, "Join by invitation", x, y + 88., WHITE);
            self.text(Body, "VIP access is needed to host.", x, y + 123., DULL);
            if m.live.current_hub {
                self.button(
                    m,
                    [x, y + 174., w, 44.],
                    Action::Command("!room accept"),
                    "Accept invite",
                    true,
                );
            } else {
                self.button(
                    m,
                    [x, y + 174., w, 44.],
                    Action::Open(Page::Connect),
                    "Direct connect",
                    true,
                );
            }
            return;
        }
        if !m.live.room_owner {
            self.text(Label, "Host a VIP room", x, y + 82., WHITE);
            self.text(
                Body,
                "Choose a certified map and access.",
                x,
                y + 116.,
                DULL,
            );
            self.button(
                m,
                [x, y + 150., w, 44.],
                Action::RoomMaps(false),
                "Create room",
                true,
            );
            self.button(
                m,
                [x, y + 208., w, 44.],
                Action::Command("!room accept"),
                "Accept invite",
                false,
            );
            return;
        }
        self.text(
            Label,
            if m.live.solo {
                "Your solo room"
            } else {
                "Your VIP room"
            },
            x,
            y + 81.,
            WHITE,
        );
        self.button(
            m,
            [x, y + 115., w, 40.],
            Action::RoomMaps(true),
            "Switch map",
            false,
        );
        if !m.live.solo {
            self.text(Small, "RECIPIENT", x, y + 197., DULL);
            let name = m.live.recipient;
            self.field(m, [x, y + 216., w - 96., 44.], &name, "Session #");
            self.button(
                m,
                [x + w - 87., y + 216., 87., 44.],
                Action::Invite,
                "Invite",
                false,
            );
            self.text(Body, "Invites expire after two minutes.", x, y + 284., DULL);
            if m.live.invite_ready {
                self.button(
                    m,
                    [x, y + 306., w, 42.],
                    Action::CopyInvite,
                    "Copy invite",
                    true,
                );
            }
        }
        self.button(
            m,
            [x, self.size[1] - 175., w, 42.],
            Action::Command("!room close"),
            "Close room",
            false,
        );
    }

    fn no_course(&mut self, m: &mut Lobby, a: Area) {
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

    fn table_page(&mut self, m: &mut Lobby, mut a: Area) {
        let kind = m.page.table().unwrap_or(Kind::Records);
        let y = a.top - 46.;
        if kind == Kind::Records {
            self.text(Time, "Records", a.x, y, WHITE);
            self.text(
                Body,
                self.fit(Body, &m.live.map, a.w - 836.),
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
            if kind == Kind::RoomMaps {
                self.text(
                    Label,
                    if m.live.switch_map {
                        "Switch map"
                    } else {
                        "Create room"
                    },
                    a.x,
                    y,
                    WHITE,
                );
                if !m.live.switch_map {
                    let mut x = a.x + 174.;
                    for scope in [Scope::Solo, Scope::Party, Scope::Invite] {
                        let label = scope.label();
                        let w = self.width(Body, label) + 40.;
                        let r = [x, y - 20., w, 40.];
                        let on = scope == m.live.scope;
                        let hot = self.hit(m, r, Action::Scope(scope));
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
                        self.center(Body, label, x + 0.5 * w, y, if on { MINT } else { DULL });
                        x += w + 9.;
                    }
                }
            } else {
                let mut x = a.x;
                for (page, text) in [
                    (Page::HubMaps, "All maps"),
                    (Page::Unfinished, "Unfinished by tier"),
                    (Page::Maps, "Local files"),
                ] {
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
                    Kind::Ssj => "Speed per jump",
                    Kind::Extension => "Event controls",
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
            Kind::RoomMaps if !m.live.switch_map=>"Choose a map to create your room. Friends join with an invite. Party members can enter directly with Friends & Party.",
            _=>"↑ ↓   Select     Enter   Choose     PgUp / PgDn   Page     Esc   Close",
        });
    }

    fn sheet_rows(&mut self, m: &mut Lobby, a: Area, kind: Kind) {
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
            Kind::Ssj => ("FREQUENCY", "MODE"),
            Kind::Extension => ("ACTION", ""),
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
                    Kind::Unfinished => "No unfinished maps found",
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
        m.visible = 5;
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
                    [end - 361., cy - 17., 158., 34.],
                    Action::Ask(Choice::Watch(index)),
                    "Watch replay",
                    false,
                );
                let active = same_board(m);
                if active {
                    self.button(
                        m,
                        [end - 188., cy - 17., 154., 34.],
                        Action::Ask(Choice::Race(index)),
                        "Race ghost",
                        false,
                    );
                } else {
                    self.center(Small, "Switch track or style", end - 112., cy, SLATE);
                }
            } else {
                let action = match kind {
                    Kind::Saves => "Load",
                    Kind::RoomMaps if m.live.switch_map => "Switch map",
                    Kind::RoomMaps => "Create room",
                    Kind::Styles | Kind::Ssj => "Apply",
                    Kind::Maps | Kind::Unfinished if m.options.connect.is_none() => "Play local",
                    Kind::Maps | Kind::Unfinished => "Nominate",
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
                "Personal best",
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
    fn practice(&mut self, m: &mut Lobby, a: Area) {
        let y = 137.;
        self.text(Time, "Practice", a.x, y, WHITE);
        self.text(
            Body,
            self.fit(Body, &m.live.map, a.w - 570.),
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

    fn quick(&mut self, m: &mut Lobby) {
        let Some(p) = m.palette.as_deref() else {
            return;
        };
        let [w, h] = self.size;
        let width = (w - 82.).min(732.);
        let rows = p.results.len();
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
        m.hits.clear();
        if rows == 0 {
            self.center(Body, "No matching actions", w * 0.5, y + 115., DULL);
        }
        for i in 0..rows {
            let Some(p) = m.palette.as_deref() else {
                break;
            };
            let r = p.results[i];
            let selected = p.selected == i;
            let t = y + 95. + rh * i as f32;
            let rect = [x + 14., t, width - 28., rh - 3.];
            let hot = self.hit(m, rect, Action::Quick(i));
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
fn same_board(m: &Lobby) -> bool {
    m.live
        .sheet
        .as_ref()
        .is_some_and(|s| s.board == m.live.origin)
}
