use super::*;
use carve_net::menu::fuzzy;
use winit::keyboard::KeyCode;

#[derive(Clone, Copy)]
pub struct Match {
    pub label: Text,
    pub group: &'static str,
    pub action: Action,
    score: usize,
}

#[derive(Default)]
pub struct Palette {
    pub query: Text,
    pub results: Vec<Match>,
    pub selected: usize,
    resume: bool,
}
impl Palette {
    fn add(&mut self, group: &'static str, label: &str, action: Action) {
        let Some(score) = fuzzy(&self.query, label) else {
            return;
        };
        let Ok(label) = Text::from(label) else { return };
        self.results.push(Match {
            group,
            label,
            action,
            score,
        });
    }
}
impl Lobby {
    pub fn accept_palette(&mut self) {
        if self.palette.take().is_some() {
            self.browse.close_palette();
            self.hover = None;
            self.hits.clear();
        }
    }

    pub fn palette(&mut self, resume: bool) {
        self.hover = None;
        self.hits.clear();
        self.edit = None;
        self.replace = false;
        self.palette = Some(Box::new(Palette {
            resume,
            ..Default::default()
        }));
        self.search_palette();
    }
    pub(super) fn search_palette(&mut self) {
        let Some(p) = &mut self.palette else {
            return;
        };
        p.results.clear();
        p.selected = 0;
        if self.live.map.is_some() {
            for (name, cmd) in [
                ("Maps  !maps", "!maps"),
                ("Current map WR  !wr", "!wr"),
                ("Ghosts  !ghost", "!ghost"),
                ("Checkpoints  !cp", "!cp"),
                ("SSJ  !ssj", "!ssj"),
                ("Style  !style", "!style"),
                ("Restart  !r", "!r"),
                ("Toggle practice  !p", "!p"),
            ] {
                p.add("Run", name, Action::Command(cmd));
            }
            p.add("Replay", "Watch WR", Action::Command("!spec wr"));

            p.add("Practice", "Toggle zones", Action::Zones);
            p.add("Practice", "Noclip", Action::Command("!noclip"));
            p.add(
                "Practice",
                "Noclip triggers",
                Action::Command("!noclip triggers"),
            );

            p.add("Settings", "HUD Studio", Action::Studio);
            p.add(
                "Session",
                if self.live.current_hub {
                    "Disconnect"
                } else {
                    "Leave Map"
                },
                Action::Disconnect,
            );
            for &style in self.live.styles() {
                p.add("Style", style.label(), Action::Style(style));
            }
        }
        if self.live.current_hub {
            if self.live.map.is_some() {
                p.add(
                    "Session",
                    self.live.leave_label(),
                    Action::Browse(BrowseAction::Leave),
                );
            } else {
                p.add("Hub", "Maps  !maps", Action::Open(Page::HubMaps));
                p.add("Session", "Disconnect", Action::Disconnect);
            }
            for d in &self.live.worlds {
                if let Some(to) = d.to {
                    p.add("Channel", &d.row.label, Action::World(to));
                }
            }
            self.browse.find_maps(&p.query);
            if let Some(matches) = &self.browse.matches {
                for (i, map) in matches.rows.iter().enumerate() {
                    p.add("Hub map", &map.map, Action::Browse(BrowseAction::Result(i)));
                }
            }
        }
        p.add("Play", "Hubs", Action::Open(Page::Home));
        for (i, e) in self.hubs.iter().enumerate() {
            p.add("Hub", &e.name, Action::Hub(i));
        }
        p.add("Play", "Local maps", Action::Open(Page::Maps));
        p.add("Play", "Direct connect", Action::Open(Page::Connect));
        p.add("Play", "Favorites", Action::Open(Page::Favorites));
        p.add("Settings", "Key bindings", Action::Open(Page::Binds));
        p.add("Session", "Quit", Action::Quit);
        for section in Section::ALL {
            p.add("Settings", section.label(), Action::Section(section));
            for (i, f) in section.fields(&self.options).iter().enumerate() {
                p.add(section.label(), f.label(), Action::Preference(section, i));
            }
        }
        for (i, item) in self.maps.files().iter().enumerate() {
            p.add("Local", &item.name, Action::Local(i));
        }
        p.results.sort_by_key(|r| r.score);
    }
    pub(super) fn palette_key(&mut self, k: KeyCode, text: Option<&str>, ctrl: bool) -> Intent {
        use KeyCode::*;
        let Some(p) = self.palette.as_mut() else {
            return Intent::None;
        };
        match k {
            Enter | NumpadEnter => {
                let i = p.selected;
                return self.action(Action::Quick(i));
            }
            PageUp => p.selected = p.selected.saturating_sub(8),
            PageDown => p.selected = (p.selected + 8).min(p.results.len().saturating_sub(1)),
            ArrowUp => {
                p.selected = p
                    .selected
                    .checked_sub(1)
                    .unwrap_or(p.results.len().saturating_sub(1))
            }
            ArrowDown => p.selected = (p.selected + 1) % p.results.len().max(1),
            Escape | KeyK if k == Escape || ctrl => {
                let resume = p.resume;
                self.palette = None;
                self.browse.close_palette();
                if self.page == Page::Ranks {
                    self.request_table();
                }
                self.hover = None;
                self.hits.clear();
                if resume {
                    return Intent::Resume;
                }
            }
            KeyA if ctrl => self.replace = true,
            Backspace | Delete => self.text_change("", true),
            _ => {
                if !ctrl && let Some(s) = text {
                    self.insert(s);
                }
            }
        }
        Intent::None
    }
}
