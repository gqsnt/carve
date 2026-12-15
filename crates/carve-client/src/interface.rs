//! Text entry never interprets map data or loads scripts. Server commands
//! are forwarded over exactly the same ordered channel as bound actions.
use crate::{game::Game, input::Event};
use carve_net::Text;
use std::{collections::VecDeque, time::Duration};
use winit::keyboard::KeyCode;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    #[default]
    Play,
    Menu,
    Console,
    Chat,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    #[default]
    None,
    Resume,
    Quit,
    Fullscreen,
}

pub struct Interface {
    pub panel: Panel,
    pub hud: bool,
    pub crosshair: bool,
    pub zones: bool,
    pub debug: bool,
    pub fps: f32,
    pub draws: usize,
    pub input: Text,
    pub log: VecDeque<Text>,
    pub menu: usize,
    pub pointer_error: bool,
    pub notice_time: Duration,
    pub split_time: Duration,
    last_notice: Option<u32>,
    last_split: u64,
    history: VecDeque<Text>,
    browsing: Option<usize>,
}
impl Default for Interface {
    fn default() -> Self {
        Self {
            panel: Panel::Play,
            hud: true,
            crosshair: true,
            zones: false,
            debug: false,
            fps: 0.,
            draws: 0,
            input: Text::new(),
            log: VecDeque::with_capacity(64),
            menu: 0,
            pointer_error: false,
            notice_time: Duration::ZERO,
            split_time: Duration::ZERO,
            last_notice: None,
            last_split: 0,
            history: VecDeque::with_capacity(32),
            browsing: None,
        }
    }
}

fn push(queue: &mut VecDeque<Text>, line: Text, limit: usize) {
    if queue.len() >= limit {
        queue.pop_front();
    }
    queue.push_back(line);
}
impl Interface {
    pub fn message(&mut self, line: &str) {
        if let Ok(v) = Text::from(line) {
            push(&mut self.log, v, 64);
            self.notice_time = Duration::from_secs(5);
        }
    }
    pub fn update(&mut self, game: &Game, delta: Duration) {
        self.notice_time = self.notice_time.saturating_sub(delta);
        self.split_time = self.split_time.saturating_sub(delta);
        let view = &game.view;
        if let Some(line) = view.notice
            && Some(line.id) != self.last_notice
        {
            self.last_notice = Some(line.id);
            self.message(&line.text);
        }
        if view.hud.split_ns != self.last_split {
            self.last_split = view.hud.split_ns;
            self.split_time = Duration::from_secs(3);
        }
    }
    pub fn open(&mut self, game: &mut Game, panel: Panel) {
        game.controls.clear();
        self.panel = panel;
        self.input.clear();
        self.browsing = None;
        self.menu = 0;
    }
    pub fn event(&mut self, game: &mut Game, event: Event) {
        match event {
            Event::Command(text) => {
                if !game.enqueue(&text) {
                    self.message("Command queue is full");
                }
            }
            Event::Console => self.open(game, Panel::Console),
            Event::Chat => self.open(game, Panel::Chat),
            Event::Pause => self.open(game, Panel::Menu),
        }
    }
    pub fn insert(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            if self.input.len() + c.len_utf8() > carve_net::TEXT - 4 {
                break;
            }
            let _ = self.input.try_push(c);
        }
    }
    pub fn select(&mut self, game: &mut Game) -> Intent {
        match self.menu {
            0 => Intent::Resume,
            1 => {
                game.enqueue("!r");
                Intent::Resume
            }
            2 => {
                self.zones = !self.zones;
                Intent::None
            }
            3 => {
                self.open(game, Panel::Console);
                Intent::None
            }
            4 => Intent::Quit,
            _ => Intent::None,
        }
    }
    pub fn menu_key(&mut self, game: &mut Game, key: KeyCode) -> Intent {
        use KeyCode::*;
        match key {
            ArrowUp => self.menu = (self.menu + 4) % 5,
            ArrowDown => self.menu = (self.menu + 1) % 5,
            Enter | NumpadEnter => return self.select(game),
            F1 => {
                game.enqueue("!r");
                return Intent::Resume;
            }
            KeyQ => return Intent::Quit,
            Backquote => self.open(game, Panel::Console),
            Escape | Pause => return Intent::Resume,
            _ => {}
        }
        Intent::None
    }
    pub fn editor_key(&mut self, game: &mut Game, key: KeyCode, text: Option<&str>) -> Intent {
        use KeyCode::*;
        match key {
            Escape | Backquote => return Intent::Resume,
            Backspace => {
                self.input.pop();
            }
            ArrowUp | ArrowDown => {
                let prev = self.browsing.unwrap_or(self.history.len());
                let i = if key == ArrowUp {
                    prev.saturating_sub(1)
                } else {
                    (prev + 1).min(self.history.len())
                };
                self.browsing = Some(i);
                self.input = self.history.get(i).copied().unwrap_or_default();
            }
            Enter | NumpadEnter => {
                if self.input.trim().is_empty() {
                    return Intent::Resume;
                }
                let raw = self.input;
                let command = raw.trim();
                let chat = self.panel == Panel::Chat;
                let mut line = Text::new();
                if chat && !command.starts_with(['!', '/']) {
                    let _ = line.try_push_str("say ");
                }
                if line.try_push_str(command).is_err() {
                    self.message("Message too long");
                    return Intent::None;
                }
                if self.history.back() != Some(&raw) {
                    push(&mut self.history, raw, 32);
                }
                self.input.clear();
                self.browsing = None;
                if !chat {
                    match command {
                        "quit" | "exit" => return Intent::Quit,
                        "resume" => return Intent::Resume,
                        "fullscreen" => return Intent::Fullscreen,
                        "zones" | "!zones" => {
                            self.zones = !self.zones;
                            return Intent::Resume;
                        }
                        "hud" => {
                            self.hud = !self.hud;
                            return Intent::Resume;
                        }
                        "stats" | "fps" => {
                            self.debug = !self.debug;
                            return Intent::Resume;
                        }
                        "clear" => {
                            self.log.clear();
                            return Intent::None;
                        }
                        _ => {}
                    }
                    if let Some(value) = command.strip_prefix("sensitivity ") {
                        if let Some(n) = value
                            .trim()
                            .parse::<f32>()
                            .ok()
                            .filter(|n| (0.001..=100.).contains(n))
                        {
                            game.controls.bindings.sensitivity = n;
                            self.message(command);
                        } else {
                            self.message("Use sensitivity 0.001 to 100");
                        }
                        return Intent::None;
                    }
                    self.message(command);
                }
                if !game.enqueue(&line) {
                    self.message("Command queue is full");
                    return Intent::None;
                }
                if chat {
                    return Intent::Resume;
                }
            }
            _ => {
                if let Some(text) = text {
                    self.insert(text);
                }
            }
        }
        Intent::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_history_and_output_are_bounded() {
        let mut ui = Interface::default();
        for _ in 0..200 {
            ui.insert("é\n");
            ui.message("ok");
        }
        assert_eq!(ui.input.len(), 188);
        assert_eq!(ui.log.len(), 64);
        assert!(!ui.input.contains('\n'));
    }
}
