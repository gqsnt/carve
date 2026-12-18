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
    pub results: arrayvec::ArrayVec<Match, 9>,
    pub selected: usize,
    resume: bool,
}
impl Palette {
    fn add(&mut self, group: &'static str, label: &str, action: Action) {
        let Some(score) = fuzzy(&self.query, label) else {
            return;
        };
        let index = self.results.partition_point(|r| r.score <= score);
        if index >= self.results.capacity() {
            return;
        }
        let Ok(label) = Text::from(label) else {
            return;
        };
        if self.results.is_full() {
            self.results.pop();
        }
        self.results.insert(
            index,
            Match {
                group,
                label,
                action,
                score,
            },
        );
    }
}
impl Lobby {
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
        if self.in_game {
            p.add("Run", "Restart", Action::Command("!r"));
            p.add("Replay", "Watch WR", Action::Command("!spec wr"));
            p.add("Ranks", "World records", Action::Open(Page::Ranks));
            p.add("Practice", "Toggle zones", Action::Zones);
            p.add("Practice", "Noclip", Action::Command("!noclip"));
            p.add("Practice", "Toggle practice", Action::Command("!p"));
            p.add("Settings", "HUD Studio", Action::Studio);
            p.add("Session", "Disconnect", Action::Disconnect);
            if self.live.entitled {
                p.add("Rooms", "Create private room", Action::RoomMaps(false));
            }
            if self.live.extension {
                p.add(
                    "Play",
                    "Event controls",
                    Action::Open(Page::Sheet(carve_net::menu::Kind::Extension)),
                );
            }
            for d in &self.live.worlds {
                if let Some(to) = d.to {
                    p.add("Channel", &d.row.label, Action::World(to));
                }
            }
            for style in carve_sim::Style::ALL {
                p.add("Style", style.label(), Action::Style(style));
            }
        }
        p.add("Play", "Local maps", Action::Open(Page::Maps));
        p.add("Play", "Direct connect", Action::Open(Page::Connect));
        p.add("Play", "Favorites", Action::Open(Page::Favorites));
        p.add("Settings", "Key bindings", Action::Open(Page::Binds));
        for section in Section::ALL {
            p.add("Settings", section.label(), Action::Section(section));
            for (i, f) in section.fields().iter().enumerate() {
                p.add(section.label(), f.label(), Action::Preference(section, i));
            }
        }
        for (i, item) in self.maps.files().iter().enumerate() {
            p.add("Map", &item.name, Action::Local(i));
        }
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
