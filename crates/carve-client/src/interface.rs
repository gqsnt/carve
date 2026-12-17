//! Text entry never interprets map data or loads scripts. Server commands
//! are forwarded over exactly the same ordered channel as bound actions.
mod completion;
pub mod studio;
use crate::{game::Game, input::Event};
use anyhow::{Context, Result, ensure};
use carve_net::Text;
use std::net::SocketAddr;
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
    Settings,
    Pause,
    Quit,
    Fullscreen,
    Disconnect,
    Map(Text),
    Connect(SocketAddr),
    Link(crate::link::Link),
}

pub fn address(input: &str) -> Result<SocketAddr> {
    let address = input
        .trim()
        .parse()
        .context("Use an address like 127.0.0.1:27025")?;
    crate::config::Endpoint {
        address,
        name: String::new(),
    }
    .validate()?;
    Ok(address)
}

/// Local lifecycle commands are consumed here before the server sees any
/// console input. Chat text and plugin binds do not pass through this parser.
pub fn client_command(line: &str) -> Result<Option<Intent>> {
    let line = line.trim();
    let (cmd, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let args = args.trim();
    let intent = match cmd.to_ascii_lowercase().as_str() {
        "quit" | "exit" => {
            ensure!(args.is_empty(), "Use quit");
            Intent::Quit
        }
        "disconnect" => {
            ensure!(args.is_empty(), "Use disconnect");
            Intent::Disconnect
        }
        "map" => {
            let name = args
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(args);
            ensure!(carve_net::valid_stem(name), "Use map <name>");
            Intent::Map(Text::from(name).ok().context("Map name too long")?)
        }
        "connect" => Intent::Connect(address(args)?),
        "fullscreen" => Intent::Fullscreen,
        _ => return Ok(None),
    };
    Ok(Some(intent))
}

/// The lobby console, in-game console and chat use the same bounded
/// UTF-8 editor, IME caret, completion history and scrollback.
pub struct TextPane {
    pub(crate) input: Text,
    caret: usize,
    all: bool,
    cycle: Option<completion::Cycle>,
    draft: Text,
    pub scroll: usize,
    pub log: VecDeque<crate::chat::Line>,
    history: VecDeque<Text>,
    browsing: Option<usize>,
}
impl Default for TextPane {
    fn default() -> Self {
        Self {
            input: Text::new(),
            caret: 0,
            all: false,
            cycle: None,
            draft: Text::new(),
            scroll: 0,
            log: VecDeque::with_capacity(64),
            history: VecDeque::with_capacity(32),
            browsing: None,
        }
    }
}
impl TextPane {
    pub fn clear_input(&mut self) {
        self.input.clear();
        self.caret = 0;
        self.all = false;
        self.cycle = None;
        self.scroll = 0;
        self.browsing = None;
    }
    pub fn spans(&self) -> (&str, &str, bool) {
        let (before, after) = self.input.split_at(self.caret);
        (before, after, self.all)
    }
    pub fn insert(&mut self, text: &str) {
        if self.all {
            self.clear_input();
        }
        self.cycle = None;
        let old = self.input;
        self.input.truncate(self.caret);
        for c in text.chars().filter(|c| !c.is_control()) {
            if self.input.len() + c.len_utf8() + old.len() - self.caret > carve_net::TEXT - 4 {
                break;
            }
            let _ = self.input.try_push(c);
        }
        let suffix = &old[self.caret..];
        self.caret = self.input.len();
        let _ = self.input.try_push_str(suffix);
    }

    pub fn scroll_lines(&mut self, delta: isize) {
        self.scroll = self
            .scroll
            .saturating_add_signed(delta)
            .min(self.log.len().saturating_sub(1));
    }

    /// The caret is always on a UTF-8 scalar boundary, including after IME
    /// commits. Ctrl+A selects the entire line without exposing a clipboard.
    pub fn text_key(&mut self, key: KeyCode, text: Option<&str>, ctrl: bool) {
        use KeyCode::*;
        self.cycle = None;
        let old = self.caret;
        match key {
            KeyA if ctrl => {
                self.all = true;
                self.caret = self.input.len();
                return;
            }
            Backspace | Delete if self.all => self.clear_input(),
            Home | ArrowLeft if self.all || key == Home => self.caret = 0,
            End | ArrowRight if self.all || key == End => self.caret = self.input.len(),
            ArrowLeft | Backspace => {
                if let Some((i, _)) = self.input[..old].char_indices().next_back() {
                    self.caret = i;
                    if key == Backspace {
                        self.input.remove(i);
                    }
                }
            }
            ArrowRight | Delete => {
                if let Some(c) = self.input[old..].chars().next() {
                    if key == Delete {
                        self.input.remove(old);
                    } else {
                        self.caret += c.len_utf8();
                    }
                }
            }
            ArrowUp | ArrowDown => self.history(key),
            PageUp => self.scroll_lines(3),
            PageDown => self.scroll_lines(-3),
            _ => {
                if !ctrl && let Some(s) = text {
                    self.insert(s);
                }
                return;
            }
        }
        self.all = false;
    }
    pub fn history(&mut self, key: KeyCode) {
        use KeyCode::*;
        if self.browsing.is_none() {
            self.draft = self.input;
        }
        let prev = self.browsing.unwrap_or(self.history.len());
        let i = if key == ArrowUp {
            prev.saturating_sub(1)
        } else {
            (prev + 1).min(self.history.len())
        };
        self.browsing = Some(i);
        self.input = self.history.get(i).copied().unwrap_or(self.draft);
        self.caret = self.input.len();
    }
    pub fn remember(&mut self, raw: Text) {
        if self.history.back() != Some(&raw) {
            push(&mut self.history, raw, 32);
        }
        self.clear_input();
    }
}
/// Gain and loss arrive on simulation ticks. Integrate changes in horizontal
/// speed and ease the color at display rate, with no change to the readout.
#[derive(Default)]
struct SpeedTint {
    last: Option<f32>,
    epoch: (u32, u32, u32, u8),
    change: f32,
    color: f32,
}
impl SpeedTint {
    fn sample(&mut self, now: f32, delta: Duration, cut: bool) {
        let dt = delta.as_secs_f32();
        let prev = self.last.replace(now);
        if cut || dt > 0.25 || prev.is_none() {
            self.change = 0.;
            self.color = 0.;
            return;
        }
        let dv = now - prev.unwrap_or(now);
        self.change = (self.change * (0.11 / (0.11 + dt)) + dv / 28.).clamp(-1., 1.);
        self.color += (self.change - self.color) * (dt / (0.055 + dt));
    }
}

pub struct Interface {
    pub show_scores: bool,
    pub studio: studio::Studio,
    pub panel: Panel,
    pub hud: bool,
    pub mode_hud: crate::config::ModeHud,
    pub crosshair: bool,
    pub zones: bool,
    pub debug: bool,
    pub fps: f32,
    pub draws: usize,
    pub text: TextPane,
    pub menu: usize,
    pub pointer_error: bool,
    pub chat: crate::chat::Chat,
    pub split_time: Duration,
    speed: SpeedTint,
    last_notice: Option<u32>,
    last_split: u64,
}
impl Default for Interface {
    fn default() -> Self {
        Self {
            show_scores: false,
            studio: Default::default(),
            panel: Panel::Play,
            hud: true,
            mode_hud: Default::default(),
            crosshair: true,
            zones: false,
            debug: false,
            fps: 0.,
            draws: 0,
            text: TextPane::default(),
            menu: 0,
            pointer_error: false,
            chat: Default::default(),
            split_time: Duration::ZERO,
            speed: SpeedTint::default(),
            last_notice: None,
            last_split: 0,
        }
    }
}

fn push<T>(queue: &mut VecDeque<T>, line: T, limit: usize) {
    if queue.len() >= limit {
        queue.pop_front();
    }
    queue.push_back(line);
}
impl Interface {
    /// Never route a digit typed in chat, the console or the pause menu.
    pub fn menu_keypress(
        &self,
        key: KeyCode,
        focus: bool,
        repeated: bool,
        scores: bool,
    ) -> Option<u8> {
        use KeyCode::*;
        if !focus || repeated || scores || self.panel != Panel::Play {
            return None;
        }
        match key {
            Digit1 | Numpad1 => Some(1),
            Digit2 | Numpad2 => Some(2),
            Digit3 | Numpad3 => Some(3),
            Digit4 | Numpad4 => Some(4),
            Digit5 | Numpad5 => Some(5),
            Digit6 | Numpad6 => Some(6),
            Digit7 | Numpad7 => Some(7),
            Digit8 | Numpad8 => Some(8),
            Digit9 | Numpad9 | Escape => Some(9),
            _ => None,
        }
    }
    pub fn message(&mut self, line: &str) {
        self.tagged(line, Default::default())
    }
    pub fn tagged(&mut self, line: &str, span: carve_net::chat::Span) {
        if !line.is_empty()
            && let Ok(v) = Text::from(line)
        {
            if self.text.scroll > 0 {
                self.text.scroll = (self.text.scroll + 1).min(63);
            }
            push(
                &mut self.text.log,
                crate::chat::Line {
                    text: v,
                    span,
                    life: Duration::from_secs(5),
                },
                64,
            );
        }
    }
    pub fn visible_lines(&self) -> impl Iterator<Item = &crate::chat::Line> {
        self.text
            .log
            .iter()
            .rev()
            .filter(|line| self.chat.shows(line))
    }
    pub fn recent(&self) -> impl Iterator<Item = &crate::chat::Line> {
        self.visible_lines()
            .take_while(|line| !line.life.is_zero())
            .take(4)
    }

    pub(crate) fn speed_tint(&self) -> f32 {
        if self.mode_hud.speed_delta_color {
            self.speed.color
        } else {
            0.
        }
    }
    pub fn update(&mut self, game: &Game, delta: Duration) {
        for line in self
            .text
            .log
            .iter_mut()
            .rev()
            .take_while(|line| !line.life.is_zero())
        {
            line.life = line.life.saturating_sub(delta);
        }
        self.split_time = self.split_time.saturating_sub(delta);
        let view = &game.view;
        let watch = view.hud.watching;
        let key = (
            view.world_epoch,
            view.view_epoch,
            view.focus.map_or(0, |s| s.0),
            watch
                .and_then(|w| view.ghosts[usize::from(!w.world)])
                .map_or(0, |a| a.cut),
        );
        let cut = key != self.speed.epoch
            || (watch.is_none() && (game.last_step.teleported || game.last_step.block_reset));
        self.speed.epoch = key;
        let speed = watch.map_or_else(|| view.player.speed(), |b| b.speed as f32 * 0.01);
        self.speed.sample(speed, delta, cut);
        while let Some(line) = game.notice_after(self.last_notice) {
            self.last_notice = Some(line.id);
            self.tagged(&line.text, game.span(line.id));
        }
        if view.hud.split_ns != self.last_split {
            self.last_split = view.hud.split_ns;
            let age = view.hud.elapsed_ns.saturating_sub(view.hud.split_ns);
            self.split_time = if self.last_split == 0 {
                Duration::ZERO
            } else {
                Duration::from_secs(3).saturating_sub(Duration::from_nanos(age))
            };
        }
    }
    pub fn open(&mut self, game: &mut Game, panel: Panel) {
        self.close_studio(false);
        game.controls.clear();
        self.panel = panel;
        self.text.clear_input();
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
            4 => Intent::Settings,
            5 => Intent::Disconnect,
            6 => Intent::Quit,
            _ => Intent::None,
        }
    }
    pub fn menu_key(&mut self, game: &mut Game, key: KeyCode) -> Intent {
        use KeyCode::*;
        match key {
            ArrowUp => self.menu = (self.menu + 6) % 7,
            ArrowDown => self.menu = (self.menu + 1) % 7,
            Enter | NumpadEnter => return self.select(game),
            F1 => {
                game.enqueue("!r");
                return Intent::Resume;
            }
            KeyQ => return Intent::Quit,
            KeyD => return Intent::Disconnect,
            KeyS => return Intent::Settings,
            Backquote => self.open(game, Panel::Console),
            Escape | Pause => return Intent::Resume,
            _ => {}
        }
        Intent::None
    }
    pub fn editor_key(
        &mut self,
        game: &mut Game,
        key: KeyCode,
        text: Option<&str>,
        ctrl: bool,
    ) -> Intent {
        use KeyCode::*;
        match key {
            Escape | Backquote => return Intent::Resume,
            Enter | NumpadEnter => {
                if self.text.input.trim().is_empty() {
                    return Intent::Resume;
                }
                let raw = self.text.input;
                let command = raw.trim();
                let chat = self.panel == Panel::Chat;
                let mut line = Text::new();
                if chat && !command.starts_with(['!', '/']) {
                    let Some(prefix) = self.chat.active().send.prefix() else {
                        self.message("Use /pm name message for a private message");
                        return Intent::None;
                    };
                    let _ = line.try_push_str(prefix);
                }
                if line.try_push_str(command).is_err() {
                    self.message("Message too long");
                    return Intent::None;
                }
                self.text.remember(raw);
                if !chat {
                    match client_command(command) {
                        Ok(Some(intent)) => return intent,
                        Err(err) => {
                            self.message(&err.to_string());
                            return Intent::None;
                        }
                        Ok(None) => (),
                    }
                    match command {
                        "resume" => return Intent::Resume,
                        "settings" => return Intent::Settings,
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
                            self.text.log.clear();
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
            _ => self.text.text_key(key, text, ctrl),
        }
        Intent::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gameplay_menu_focus_and_repeat_guard() {
        let mut ui = Interface::default();
        for panel in [Panel::Chat, Panel::Console, Panel::Menu, Panel::Play] {
            ui.panel = panel;
            assert_eq!(
                ui.menu_keypress(KeyCode::Digit4, true, false, false),
                (panel == Panel::Play).then_some(4)
            );
            for (focus, repeat, scores) in [
                (false, false, false),
                (true, true, false),
                (true, false, true),
            ] {
                assert!(
                    ui.menu_keypress(KeyCode::Digit1, focus, repeat, scores)
                        .is_none()
                );
            }
        }
        assert_eq!(
            ui.menu_keypress(KeyCode::Escape, true, false, false),
            Some(9)
        );
    }
    #[test]
    fn lifecycle_commands_are_not_forwarded_as_chat() -> Result<()> {
        assert_eq!(client_command("quit")?, Some(Intent::Quit));
        assert_eq!(client_command("Disconnect")?, Some(Intent::Disconnect));
        assert_eq!(
            client_command("map \"surf_me\"")?,
            Some(Intent::Map(Text::from("surf_me").unwrap()))
        );
        assert_eq!(
            client_command("connect [::1]:27025")?,
            Some(Intent::Connect("[::1]:27025".parse()?))
        );
        assert!(client_command("map ../../bad").is_err());
        assert!(client_command("connect 127.0.0.1:0").is_err());
        assert!(client_command("say connect 127.0.0.1:1")?.is_none());
        assert!(client_command("!r")?.is_none());
        Ok(())
    }
    #[test]
    fn unicode_history_and_output_are_bounded() {
        let mut ui = Interface::default();
        for _ in 0..200 {
            ui.text.insert("é\n");
            ui.message("ok");
        }
        assert_eq!(ui.text.input.len(), 188);
        assert_eq!(ui.text.log.len(), 64);
        assert!(!ui.text.input.contains('\n'));
    }
}

#[test]
fn horizontal_tint_eases_at_render_rate_and_resets_on_camera_cuts() {
    for hz in [60., 144., 360.] {
        let mut ui = Interface::default();
        let dt = Duration::from_secs_f32(1. / hz);
        ui.speed.sample(700., dt, true);
        assert_eq!(ui.speed_tint(), 0.);
        for i in 1..=hz as u32 {
            ui.speed.sample(700. + 300. * i as f32 / hz, dt, false);
        }
        assert!((0.91..=1.).contains(&ui.speed_tint()));
        let positive = ui.speed_tint();
        ui.speed.sample(740., dt, false);
        assert!((0. ..positive).contains(&ui.speed_tint()));
        for _ in 0..(hz * 0.08) as u32 {
            ui.speed.sample(740., dt, false);
        }
        assert!(ui.speed_tint() < 0.);
        ui.mode_hud.speed_delta_color = false;
        assert_eq!(ui.speed_tint(), 0.);
        ui.mode_hud.speed_delta_color = true;
        ui.speed.sample(2500., dt, true);
        assert_eq!(ui.speed_tint(), 0.);
    }
}
