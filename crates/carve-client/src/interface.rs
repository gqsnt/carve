//! Text entry never interprets map data or loads scripts. Server commands
//! are forwarded over exactly the same ordered channel as bound actions.
mod completion;
mod context;
pub(crate) use context::{LastFinish, ResultKind};
mod protect;
mod spectator;
pub(crate) mod zone_editor;
pub use protect::{Confirmation, Protection};
pub mod studio;
pub(crate) mod telemetry;
use crate::{game::Game, input::Event};
use anyhow::{Context, Result, ensure};
use carve_net::Text;
use std::net::SocketAddr;
use std::{collections::VecDeque, time::Duration};
use winit::keyboard::KeyCode;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientModal {
    #[default]
    Play,
    Lobby,
    Studio,
    Console,
    Chat,
}
/// One OS input mode at a time. Focus loss always disables both IME and grab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModalInput {
    #[default]
    Pointer,
    Captured,
    Text,
}

impl ClientModal {
    pub fn input(
        self,
        focused: bool,
        owner: crate::input::InputOwner,
        lobby_text: bool,
    ) -> ModalInput {
        if !focused {
            return ModalInput::Pointer;
        }
        match self {
            Self::Play if owner.captures() => ModalInput::Captured,
            Self::Chat | Self::Console => ModalInput::Text,
            Self::Lobby if lobby_text => ModalInput::Text,
            Self::Studio | Self::Lobby | Self::Play => ModalInput::Pointer,
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intent {
    #[default]
    None,
    CancelLoad(crate::loading::LoadScope),
    Retry,
    Resume,
    Overlay,
    Palette,
    Studio,
    Command(Text),
    Ssj(crate::config::SsjCommand),
    Navigate(carve_net::world::Navigate),
    Browse(carve_net::browse::Ask),
    Panel(Text),
    Ask(carve_net::menu::Ask, carve_net::menu::Kind),
    Zones,
    Console,
    Settings,
    Pause,
    Quit,
    Fullscreen,
    Disconnect,
    Map(Text),
    Connect(SocketAddr),
    Link(crate::link::Link),
}

impl Intent {
    pub(crate) fn connect(input: &str) -> Result<Self> {
        use crate::link::{Endpoint, Link, Route};
        Ok(match Endpoint::parse(input.trim())? {
            Endpoint::Ip(ip) => Self::Connect(ip),
            address => Self::Link(Link {
                address,
                route: Route::Hub,
            }),
        })
    }

    pub fn typed(line: Text) -> Self {
        crate::config::SsjCommand::parse(&line).map_or(Self::Command(line), Self::Ssj)
    }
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
    if let Some(cmd) = crate::config::SsjCommand::parse(line) {
        return Ok(Some(Intent::Ssj(cmd)));
    }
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
        "connect" => Intent::connect(args)?,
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
    motion: Option<(std::time::Instant, f32)>,
    wheel: f64,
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
            motion: None,
            wheel: 0.,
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
        self.reset_scroll();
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

    pub fn reset_scroll(&mut self) {
        self.motion = None;
        self.scroll = 0;
        self.wheel = 0.;
    }
    pub fn scrolling(&self) -> bool {
        self.motion
            .is_some_and(|(at, _)| at.elapsed() < Duration::from_millis(100))
    }
    pub fn scroll_offset(&self) -> f32 {
        let target = self.scroll as f32;
        let Some((at, from)) = self.motion else {
            return target;
        };
        let decay = (1. - at.elapsed().as_secs_f32() * 10.).clamp(0., 1.);
        target + (from - target) * decay * decay
    }
    pub fn wheel(&mut self, lines: f64) {
        if !lines.is_finite() {
            return;
        }
        self.wheel += lines;
        let delta = self.wheel.trunc();
        self.wheel -= delta;
        if delta != 0. {
            self.scroll_lines(delta as isize);
        }
    }
    pub fn scroll_lines(&mut self, delta: isize) {
        let next = self
            .scroll
            .saturating_add_signed(delta)
            .min(self.log.len().saturating_sub(1));
        if next != self.scroll {
            self.motion = Some((std::time::Instant::now(), self.scroll_offset()));
            self.scroll = next;
        }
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
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudView {
    #[default]
    Normal,
    Full,
    Clean,
}

impl HudView {
    pub(crate) fn cycle(self, reverse: bool) -> Self {
        use HudView::*;
        match (self, reverse) {
            (Normal, true) | (Clean, false) => Full,
            (Full, true) | (Normal, false) => Clean,
            (Clean, true) | (Full, false) => Normal,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SeekDrag {
    pub view: u32,
    pub world: u32,
    pub focus: Option<u64>,
    pub last: u32,
    pub tick: u32,
    pub pending: bool,
    pub held: bool,
}

struct WatchRequest {
    world: u32,
    epoch: u32,
    started: std::time::Instant,
    replay: bool,
    target: Option<carve_net::SessionId>,
    denied: bool,
}

pub struct Interface {
    watch_request: Option<WatchRequest>,
    pub(crate) seek: Option<SeekDrag>,
    pub protection: Protection,
    pub studio: studio::Studio,
    pub(crate) modal: ClientModal,
    /// Effective layout (or Studio draft). Resolve on transitions, never per quad.
    pub mode_hud: crate::config::ModeHud,
    mode: carve_sim::Mode,
    watching: bool,
    pub(crate) hud_view: HudView,
    play_hud: crate::config::ModeHud,
    watch_hud: crate::config::ModeHud,
    pub crosshair: bool,
    pub zones: bool,
    pub zone: zone_editor::Editor,
    pub debug: bool,
    pub fps: f32,
    pub draws: usize,
    pub text: TextPane,
    pub pointer_error: bool,
    pub chat: crate::chat::Chat,
    pub split_time: Duration,
    pub options: crate::config::HudOptions,
    pub(crate) flow: telemetry::Flow,
    pub(crate) finish: context::Context,
    pub(crate) hints: [String; 3],
    pub(crate) practice_hints: [String; 4],
    pub(crate) diagnostics: telemetry::Diagnostics,
    last_notice: Option<u32>,
    last_ssj: u64,
    replay: bool,
    last_split: u64,
}
impl Default for Interface {
    fn default() -> Self {
        Self {
            seek: None,
            protection: Default::default(),
            hints: Default::default(),
            practice_hints: Default::default(),
            studio: Default::default(),
            modal: ClientModal::Play,
            mode_hud: Default::default(),
            mode: carve_sim::Mode::Surf,
            watching: false,
            watch_request: None,
            hud_view: HudView::Normal,
            play_hud: Default::default(),
            watch_hud: crate::config::ModeHud::normal(carve_sim::Mode::Surf, true),
            crosshair: true,
            zones: false,
            zone: Default::default(),
            debug: false,
            fps: 0.,
            draws: 0,
            text: TextPane::default(),
            pointer_error: false,
            chat: Default::default(),
            split_time: Duration::ZERO,
            options: Default::default(),
            flow: Default::default(),
            finish: Default::default(),
            diagnostics: Default::default(),
            last_notice: None,
            last_ssj: 0,
            replay: false,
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
    pub fn modal(&self) -> ClientModal {
        self.modal
    }
    pub fn in_studio(&self) -> bool {
        self.modal == ClientModal::Studio
    }
    pub fn message(&mut self, line: &str) {
        self.tagged(line, Default::default())
    }
    pub fn tagged(&mut self, line: &str, span: carve_net::chat::Span) {
        self.notice(line, span, carve_net::NoticeTone::Plain);
    }
    fn notice(&mut self, line: &str, span: carve_net::chat::Span, tone: carve_net::NoticeTone) {
        if !line.is_empty()
            && let Ok(v) = Text::from(line)
        {
            self.append(crate::chat::Line {
                text: v,
                colors: Default::default(),
                tone,
                span,
                life: Duration::from_secs(5),
            });
        }
    }
    fn append(&mut self, line: crate::chat::Line) {
        if self.text.scroll > 0 {
            self.text.scroll = (self.text.scroll + 1).min(63);
            if let Some((_, from)) = &mut self.text.motion {
                *from = (*from + 1.).min(63.);
            }
        }
        push(&mut self.text.log, line, 64);
    }
    pub fn visible_lines(&self) -> impl Iterator<Item = &crate::chat::Line> {
        self.text
            .log
            .iter()
            .rev()
            .filter(|line| self.chat.shows(line))
    }
    /// Only filter the transient feed. The editor and scrollback retain
    /// the complete subscribed history, including hidden replies.
    pub fn recent(&self, running: bool) -> impl Iterator<Item = &crate::chat::Line> {
        self.visible_lines()
            .take_while(|line| !line.life.is_zero())
            .filter(move |line| {
                use carve_net::NoticeTone::*;
                if line.span.channel == crate::chat::LOCAL_SSJ {
                    return true;
                }
                if self.replay {
                    return matches!(line.tone, Critical | Error);
                }
                match line.tone {
                    Plain => !running || !self.options.calm_chat,
                    Reply => !running || !self.options.calm_commands,
                    Split | Finish | PB | WR => false,
                    Critical | Error | MapChange | Vote => true,
                }
            })
            .take(4)
    }

    pub(crate) fn set_profiles(&mut self, game: &Game, settings: crate::config::HudSettings) {
        self.options = settings.options;
        self.mode = game.mode();
        self.play_hud = settings.mode(self.mode);
        self.watch_hud = settings.watch(self.mode);
        self.observe_stance(game.view.hud.watching.is_some());
        self.resolve_hud();
    }

    fn observe_stance(&mut self, watching: bool) {
        if self.watching != watching {
            self.watching = watching;
            self.last_split = 0;
            self.split_time = Duration::ZERO;
            if !self.in_studio() {
                self.resolve_hud();
            }
        }
    }

    fn resolve_hud(&mut self) {
        let normal = if self.watching {
            self.watch_hud
        } else {
            self.play_hud
        };
        self.mode_hud = match self.hud_view {
            HudView::Full => normal.full(self.mode, self.watching),
            HudView::Normal | HudView::Clean => normal,
        };
    }

    pub fn set_view(&mut self, view: HudView) {
        self.hud_view = view;
        self.resolve_hud();
    }

    pub fn cycle_watch(&mut self, reverse: bool) {
        if self.modal == ClientModal::Play {
            self.set_view(self.hud_view.cycle(reverse));
        }
    }

    pub fn cinema(&self) -> bool {
        self.hud_view == HudView::Clean && !self.in_studio()
    }

    pub fn zones_visible(&self) -> bool {
        self.zones && !self.watching && !self.cinema()
    }

    pub(crate) fn needs_viewport(&self, scores: bool) -> bool {
        !self.cinema()
            || scores
            || self.modal != ClientModal::Play
            || self.protection.prompt(std::time::Instant::now()).is_some()
            || self.zone.active()
    }

    pub(crate) fn configure_hud(
        &mut self,
        game: &mut Game,
        settings: crate::config::HudSettings,
    ) -> Result<()> {
        self.set_profiles(game, settings);
        game.motion.accel = self.options.accel;
        self.flow = Default::default();
        self.finish = Default::default();
        self.finish.update(
            &game.view,
            game.run_status(),
            Duration::ZERO,
            self.modal == ClientModal::Play,
        );
        self.zone = Default::default();
        self.hints = game.controls.bindings.course_hints();
        self.practice_hints = game.controls.bindings.practice_hints();
        self.last_split = 0;
        self.split_time = Duration::ZERO;
        self.protection.cancel();
        self.flow.update(
            &game.motion,
            &game.view,
            game.controls.scores && self.modal == ClientModal::Play,
            Duration::ZERO,
        );
        Ok(())
    }
    pub(crate) fn speed_tint(&self) -> f32 {
        if self.mode_hud.speed_delta_color {
            self.flow.tint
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
        self.update_zone(game, delta);
        let view = &game.view;
        self.observe_stance(view.hud.watching.is_some());
        self.finish.update(
            view,
            game.run_status(),
            delta,
            self.modal == ClientModal::Play,
        );
        if self.debug && self.diagnostics.revision != game.motion.cadence.revision {
            self.diagnostics = telemetry::Diagnostics {
                revision: game.motion.cadence.revision,
                ticks: game.ticks,
                stalls: game.stalls,
                draws: self.draws,
                fps: self.fps,
                network: game.network(),
            };
        }
        self.flow.update(
            &game.motion,
            view,
            game.controls.scores && self.modal == ClientModal::Play,
            delta,
        );
        while let Some(event) = game.notice_after(self.last_notice) {
            self.last_notice = Some(event.line.id);
            if let Some(request) = &mut self.watch_request
                && (event.tone == carve_net::NoticeTone::Error
                    || event.line.text.starts_with("Replay unavailable")
                    || event.line.text.starts_with("Playback cancelled")
                    || event.line.text.starts_with("Playback unavailable"))
            {
                request.denied = true;
            }
            self.zone
                .notice(&event.line.text, event.tone, game.zones_generation());
            self.notice(&event.line.text, event.span, event.tone);
        }
        self.replay = view.playback.is_some();
        let mut last = self.last_ssj;
        for line in game.ssj_lines(&mut last) {
            self.append(line);
        }
        self.last_ssj = last;
        self.split(view.hud.split_ns, view.hud.elapsed_ns, delta);
    }
    fn split(&mut self, split: u64, elapsed: u64, delta: Duration) {
        self.split_time = self.split_time.saturating_sub(delta);
        if split != self.last_split {
            self.last_split = split;
            let age = elapsed.saturating_sub(split);
            self.split_time = if self.last_split == 0 {
                Duration::ZERO
            } else {
                Duration::from_millis(1200).saturating_sub(Duration::from_nanos(age))
            };
        }
    }
    pub fn dispatched(&mut self, intent: &Intent) {
        if matches!(
            intent,
            Intent::Command(_) | Intent::Panel(_) | Intent::Browse(_) | Intent::Navigate(_)
        ) {
            self.seek = None;
        }
        if intent.resets_finish() {
            self.finish.dismiss();
        }
    }

    /// Only a local intent can reclaim the pointer after a delayed camera
    /// update. Moving or editing chat in the meantime is not a cancellation.
    pub fn request_camera(&mut self, game: &Game, intent: Intent) {
        if intent.back(game.stance()) || intent.protected() {
            self.watch_request = None;
        }
        if intent.watch() && !intent.back(game.stance()) {
            let target = match intent {
                Intent::Navigate(carve_net::world::Navigate::Watch(id)) => Some(id),
                _ => None,
            };
            let replay = intent.command().is_some_and(|c| {
                use carve_plugins::command::Action;
                matches!(c.action, Action::Replay | Action::Ghost)
                    || c.action == Action::Spectate
                        && (c.args.is_empty()
                            || c.args
                                .trim()
                                .split_once(' ')
                                .is_some_and(|(kind, _)| matches!(kind, "record" | "report")))
                    || carve_plugins::ReplayTarget::parse(c.args).is_some()
            }) || matches!(intent, Intent::Browse(_) | Intent::Ask(..));
            self.wait_for_camera(game, std::time::Instant::now(), replay, target);
        }
    }

    pub(crate) fn wait_for_camera(
        &mut self,
        game: &Game,
        started: std::time::Instant,
        replay: bool,
        target: Option<carve_net::SessionId>,
    ) {
        self.watch_request = Some(WatchRequest {
            world: game.view.world_epoch,
            epoch: game.view.view_epoch,
            started,
            replay,
            target,
            denied: false,
        });
    }

    pub(crate) fn reconcile_camera(&mut self, game: &mut Game) {
        use crate::input::InputOwner;
        let Some(request) = &self.watch_request else {
            return;
        };
        let v = &game.view;
        let expired = request.denied
            || request.world != v.world_epoch
            || request.started.elapsed() >= Duration::from_secs(8);
        if !expired && v.view_epoch == request.epoch {
            return;
        }
        let matched = !expired
            && v.hud.watching.is_some()
            && request.target.is_none_or(|id| v.focus == Some(id))
            && request.replay == v.playback.is_some();
        self.watch_request = None;
        if self.modal == ClientModal::Play {
            if matched && game.controls.owner != InputOwner::Watch {
                game.controls.route(InputOwner::Watch);
            } else if v.hud.watching.is_none() && game.controls.owner == InputOwner::Watch {
                game.controls.route(InputOwner::Play);
            }
        }
    }

    pub fn arrive(&mut self, game: &mut Game) {
        self.watch_request = None;
        self.chat.invalidate();
        self.open(game, ClientModal::Play);
        game.controls
            .arrive(game.stance() == carve_plugins::Stance::Spectate);
    }

    pub fn open(&mut self, game: &mut Game, modal: ClientModal) {
        let watching = game.stance() == carve_plugins::Stance::Spectate;
        game.motion
            .pause(&game.view, modal == ClientModal::Lobby && game.can_pause());
        self.reduce(&mut game.controls, modal, watching);
    }

    fn reduce(
        &mut self,
        controls: &mut crate::input::Controls,
        modal: ClientModal,
        watching: bool,
    ) {
        use crate::input::InputOwner;
        if modal != ClientModal::Play {
            self.finish.dismiss();
        }
        self.seek = None;
        self.close_studio(false);
        self.chat.filters_open = false;
        self.protection.cancel();
        self.text.clear_input();
        controls.route(match modal {
            ClientModal::Play if watching => InputOwner::Watch,
            ClientModal::Play => InputOwner::Play,
            ClientModal::Lobby | ClientModal::Studio => InputOwner::Overlay,
            ClientModal::Console | ClientModal::Chat => InputOwner::Typing,
        });
        if modal == ClientModal::Studio {
            self.edit_hud();
        } else {
            self.modal = modal;
        }
    }

    pub fn event(&mut self, game: &mut Game, event: Event) -> Intent {
        match event {
            Event::Command(text) => return Intent::typed(text),
            Event::Console => self.open(game, ClientModal::Console),
            Event::Chat => self.open(game, ClientModal::Chat),
            Event::Pause => return Intent::Overlay,
            Event::Studio => return Intent::Studio,
            Event::WatchView { reverse } => self.cycle_watch(reverse),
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
                let chat = self.modal == ClientModal::Chat;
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
                            self.set_view(if self.cinema() {
                                HudView::Normal
                            } else {
                                HudView::Clean
                            });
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
                    if !self.options.calm_commands
                        || !matches!(command, "r" | "!r" | "/r" | "!restart")
                    {
                        self.notice(command, Default::default(), carve_net::NoticeTone::Reply);
                    }
                }
                return Intent::typed(line);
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
    fn split_toast_accounts_for_late_packets_and_does_not_rearm_on_repeats() {
        let mut ui = Interface::default();
        let t = 21_500_000_000;
        ui.split(t, t, Duration::ZERO);
        assert_eq!(ui.split_time, Duration::from_millis(1200));
        ui.split(t, t, Duration::from_millis(1199));
        assert_eq!(ui.split_time, Duration::from_millis(1));
        ui.split(t, t, Duration::from_millis(1));
        assert!(ui.split_time.is_zero());
        ui.split(2 * t, 2 * t + 450_000_000, Duration::ZERO);
        assert_eq!(ui.split_time, Duration::from_millis(750));
        ui.split(0, 0, Duration::ZERO);
        assert!(ui.split_time.is_zero());
        ui.split(t, t + 1_200_000_000, Duration::ZERO);
        assert!(ui.split_time.is_zero());
    }
    #[test]
    fn calm_does_not_destroy_history_or_hide_critical_events() {
        use carve_net::NoticeTone::*;
        let mut ui = Interface::default();
        for _ in 0..10 {
            ui.notice("Main", Default::default(), Reply);
        }
        ui.notice("Hello", Default::default(), Plain);
        assert_eq!(ui.recent(true).count(), 0);
        assert_eq!(ui.visible_lines().count(), 11);
        assert_eq!(ui.recent(false).count(), 4);
        ui.options.calm_chat = false;
        assert_eq!(ui.recent(true).count(), 1);
        ui.options.calm_commands = false;
        assert_eq!(ui.recent(true).count(), 4);
        ui.options.calm_chat = true;
        ui.options.calm_commands = true;
        for tone in [Split, Split, Finish, PB, WR] {
            ui.notice("result", Default::default(), tone);
        }
        assert_eq!(ui.recent(true).count(), 0);
        for tone in [Error, Critical, Vote, MapChange] {
            ui.notice("important", Default::default(), tone);
        }
        assert_eq!(ui.recent(true).count(), 4);
        assert_eq!(ui.visible_lines().count(), 20);
        for _ in 0..4 {
            ui.text.wheel(0.25);
        }
        assert_eq!(ui.text.scroll, 1);
        assert!((0.0..=1.0).contains(&ui.text.scroll_offset()));
        ui.text.wheel(-1.);
        assert_eq!(ui.text.scroll, 0);
        ui.text.wheel(f64::NAN);
        assert_eq!(ui.text.scroll, 0);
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

    #[test]
    fn client_modal_is_exclusive_and_reduces_capture_ime_and_focus_together() {
        use crate::input::{Controls, InputOwner};
        use ClientModal::*;
        let all = [Play, Lobby, Studio, Console, Chat];
        let mut controls = Controls::default();
        let mut ui = Interface::default();
        for watching in [true, false] {
            for from in all {
                for to in all {
                    ui.reduce(&mut controls, from, watching);
                    ui.text.insert("draft");
                    ui.reduce(&mut controls, to, watching);
                    assert_eq!(ui.modal(), to);
                    assert_eq!(ui.in_studio(), to == Studio);
                    assert!(ui.text.input.is_empty());
                    let (owner, input) = match to {
                        Play if watching => (InputOwner::Watch, ModalInput::Pointer),
                        Play => (InputOwner::Play, ModalInput::Captured),
                        Chat | Console => (InputOwner::Typing, ModalInput::Text),
                        Studio | Lobby => (InputOwner::Overlay, ModalInput::Pointer),
                    };
                    assert_eq!(controls.owner, owner);
                    assert_eq!(to.input(true, owner, false), input);
                    assert_eq!(
                        to.input(true, owner, true),
                        if to == Lobby { ModalInput::Text } else { input }
                    );
                    assert_eq!(to.input(false, owner, true), ModalInput::Pointer);
                }
            }
        }
    }
}

#[test]
fn calm_and_replay_transient_feed_keep_local_jumps_and_rejections() {
    use carve_net::{
        NoticeTone::*,
        chat::{Span, WORLD},
    };
    let mut ui = Interface::default();
    ui.options.calm_chat = true;
    ui.options.calm_commands = true;
    let local = Span {
        channel: crate::chat::LOCAL_SSJ,
        ..Default::default()
    };
    ui.tagged("J6 · 900 u/s", local);
    ui.tagged(
        "world",
        Span {
            channel: WORLD,
            ..Default::default()
        },
    );
    ui.notice("command", Default::default(), Reply);
    assert_eq!(ui.recent(true).count(), 1);
    ui.notice("ignored vote", Default::default(), Vote);
    ui.notice("cannot practice", Default::default(), Error);
    ui.notice("critical", Default::default(), Critical);
    ui.replay = true;
    assert_eq!(
        ui.recent(false).map(|l| l.as_str()).collect::<Vec<_>>(),
        ["critical", "cannot practice", "J6 · 900 u/s"]
    );
    assert_eq!(ui.visible_lines().count(), 6);
}

#[test]
fn ssj_commands_never_enter_the_session_queue() -> Result<()> {
    use crate::{
        config::{Profile, SsjCommand as Cmd, Trigger},
        input::Key,
    };
    let mut profile = Profile::load(None, false)?;
    let mut g = Game::local(
        crate::test_level::cinema(carve_db::Sqlite::memory()?)?,
        Default::default(),
    )?;
    let mut ui = Interface::default();
    for modal in [ClientModal::Chat, ClientModal::Console] {
        ui.open(&mut g, modal);
        for (text, cmd) in [
            ("!ssj", Cmd::Open),
            ("!SSJ every", Cmd::Every),
            ("!ssj 1", Cmd::Jump(1)),
            ("!ssj 20", Cmd::Jump(20)),
            ("!ssj 0", Cmd::Usage),
            ("!ssj 21", Cmd::Usage),
            ("!ssj foo", Cmd::Usage),
            ("!ssj 2 3", Cmd::Usage),
            ("!ssjfoo", Cmd::Usage),
            ("!ssj off", Cmd::Off),
        ] {
            ui.text.insert(text);
            assert_eq!(
                ui.editor_key(&mut g, KeyCode::Enter, None, false),
                Intent::Ssj(cmd)
            );
            assert!(!g.enqueue(text));
            if cmd == Cmd::Open {
                continue;
            }
            let before = profile.data.ssj;
            let response = cmd.apply(&mut profile)?;
            let cfg = profile.data.ssj;
            match cmd {
                Cmd::Every => assert_eq!(cfg.trigger, Trigger::Every),
                Cmd::Jump(n) => assert_eq!((cfg.trigger, cfg.jump), (Trigger::Jump, n)),
                Cmd::Usage => {
                    assert!(response.starts_with("Use !ssj"));
                    assert_eq!(cfg, before);
                }
                Cmd::Off => assert_eq!(cfg.trigger, Trigger::Off),
                Cmd::Open => {}
            }
            ui.message(&response);
            assert_eq!(
                ui.text.log.back().unwrap().span.channel,
                carve_net::chat::SYSTEM
            );
        }
    }
    let key = Key::code(KeyCode::KeyJ);
    g.controls.bindings.rebind(None, Some(key), "!ssj")?;
    ui.open(&mut g, ClientModal::Play);
    let bind = g.controls.key(key, true).context("no SSJ bind")?;
    assert_eq!(ui.event(&mut g, bind), Intent::Ssj(Cmd::Open));
    assert!(!carve_plugins::bindable("ssj"));
    Ok(())
}

#[test]
fn spectate_camera_requests_classify_bare_and_archived_replays() -> Result<()> {
    let g = Game::local(
        crate::test_level::cinema(carve_db::Sqlite::memory()?)?,
        Default::default(),
    )?;
    for (intent, expected) in [
        (Intent::Command(Text::from("!spec")?), true),
        (Intent::Command(Text::from("!spec record 42")?), true),
        (Intent::Command(Text::from("!spec report 7")?), true),
        (Intent::Command(Text::from("!spec wr")?), true),
        (Intent::Command(Text::from("!spec alice")?), false),
        (
            Intent::Navigate(carve_net::world::Navigate::Watch(carve_net::SessionId(9))),
            false,
        ),
    ] {
        let mut ui = Interface::default();
        ui.request_camera(&g, intent);
        assert_eq!(
            ui.watch_request.as_ref().map(|w| w.replay),
            Some(expected),
            "{intent:?}"
        );
    }
    Ok(())
}
