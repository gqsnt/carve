use super::{Screen, Session};
use anyhow::Result;
use carve_client::{
    input::{Controls, Event, InputOwner, Key},
    interface::{ClientModal, Intent, ModalInput},
    options::Page,
    render::hud::{ScoreAction, Scrub},
};
use winit::{
    dpi::PhysicalPosition,
    event::{KeyEvent, MouseButton, MouseScrollDelta},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorGrabMode, CursorIcon, Fullscreen},
};

fn play_key(
    controls: &mut Controls,
    stance: carve_plugins::Stance,
    chord: Key,
    k: KeyCode,
    unbound: bool,
) -> Option<Event> {
    use KeyCode::*;
    match k {
        Escape => Some(Event::Pause),
        Enter | NumpadEnter if unbound => Some(Event::Chat),
        Backquote if unbound => Some(Event::Console),
        _ => controls.play_press(chord, stance),
    }
}

#[test]
fn watch_navigation_does_not_exit_spectate() {
    use KeyCode::{Backspace, Escape};
    use carve_plugins::Stance;
    let mut controls = Controls::default();
    controls.route(InputOwner::Watch);
    for (code, expected) in [(Escape, Some(Event::Pause)), (Backspace, None)] {
        assert_eq!(Scrub::key(code), None);
        assert_eq!(
            play_key(&mut controls, Stance::Spectate, Key::code(code), code, true),
            expected
        );
    }
    assert_eq!(controls.watch_binding(Key::mouse(MouseButton::Back)), None);
    assert_eq!(controls.owner, InputOwner::Watch);
}

fn pause_on_blur(no_blur_pause: bool, stance: carve_plugins::Stance) -> bool {
    !no_blur_pause || stance != carve_plugins::Stance::Spectate
}

fn zone_scroll_intercept(locked: bool, mode: ModalInput, y: f64) -> bool {
    locked && mode == ModalInput::Captured && y != 0.
}

fn zone_resume_resets_tick(paused: bool, modal: ClientModal) -> bool {
    paused || modal != ClientModal::Play
}

#[test]
fn blur_only_opts_out_during_spectate() {
    use carve_plugins::Stance::*;
    for stance in [Run, Practice, Spectate] {
        assert!(pause_on_blur(false, stance));
        assert_eq!(pause_on_blur(true, stance), stance != Spectate);
    }
}

#[test]
fn zone_scroll_and_pause_resume_guards() {
    assert!(!zone_scroll_intercept(false, ModalInput::Captured, 1.));
    assert!(!zone_scroll_intercept(true, ModalInput::Pointer, 1.));
    assert!(!zone_scroll_intercept(true, ModalInput::Captured, 0.));
    assert!(zone_scroll_intercept(true, ModalInput::Captured, 1.));
    assert!(zone_scroll_intercept(true, ModalInput::Captured, -1.));
    assert!(zone_resume_resets_tick(true, ClientModal::Lobby));
    assert!(zone_resume_resets_tick(false, ClientModal::Console));
    assert!(!zone_resume_resets_tick(false, ClientModal::Play));
}

impl Session {
    pub fn focus(&mut self, focused: bool) {
        if self.focused && !focused {
            // Held keys cannot survive an app switch. Local practice pauses,
            // remote play keeps sending neutral input.
            if let Screen::Game(p) = &mut self.screen {
                Scrub::cancel(&mut p.ui);
                p.ui.protection.cancel();
                p.game.controls.clear();
                if !p.paused() && pause_on_blur(self.lobby.options.no_blur_pause, p.game.stance()) {
                    self.lobby.overlay(p, Page::Home);
                }
            }
            self.ctrl = false;
            self.lobby.modifiers = 0;
        }
        self.focused = focused;
        self.grab();
    }
    pub fn grab(&mut self) {
        let w = &self.display.window;
        let owner = match &self.screen {
            Screen::Game(p) => p.game.controls.owner,
            Screen::Menu(_) => InputOwner::Overlay,
        };
        let mut next = self
            .screen
            .modal()
            .input(self.focused, owner, self.lobby.editing());
        if matches!(&self.screen,Screen::Game(p) if p.game.controls.score_cursor()) {
            next = ModalInput::Pointer;
        }
        if (self.input_mode == ModalInput::Captured) != (next == ModalInput::Captured) {
            if next == ModalInput::Captured {
                // Locked gives unbounded device deltas. X11 only supports
                // confinement, with motion supplied separately by XI2.
                if let Screen::Game(p) = &mut self.screen {
                    match w
                        .set_cursor_grab(CursorGrabMode::Locked)
                        .or_else(|_| w.set_cursor_grab(CursorGrabMode::Confined))
                    {
                        Ok(()) => {
                            p.ui.pointer_error = false;
                        }
                        Err(e) => {
                            eprintln!("mouse capture unavailable  {e}");
                            next = ModalInput::Pointer;
                            p.ui.pointer_error = true;
                            p.game.controls.clear();
                            self.lobby.overlay(p, Page::Home);
                        }
                    }
                }
            } else {
                if let Err(e) = w.set_cursor_grab(CursorGrabMode::None) {
                    eprintln!("mouse release  {e}");
                }

                w.set_cursor(CursorIcon::Default);
            }
            self.cursor_pos = None;
        }
        // Visibility can change with the view or timeline. Pointer lock is
        // still decided exclusively by the local input owner above.
        let watching = match &self.screen {
            Screen::Game(p) if p.game.controls.owner == InputOwner::Watch => {
                !p.game.controls.scores
                    && p.game.view.hud.watching.is_some()
                    && !Scrub::visible(&p.game, &p.ui)
            }
            _ => false,
        };
        let hidden = next == ModalInput::Captured || (self.focused && watching);
        if hidden != self.cursor_hidden {
            w.set_cursor_visible(!hidden);
            self.cursor_hidden = hidden;
        }
        if (self.input_mode == ModalInput::Text) != (next == ModalInput::Text) {
            w.set_ime_allowed(next == ModalInput::Text);
        }
        self.input_mode = next;
    }

    pub fn fullscreen(&self) {
        self.display.window.set_fullscreen(
            self.lobby
                .options
                .fullscreen
                .then_some(Fullscreen::Borderless(None)),
        );
    }
    pub fn intent(&mut self, intent: Intent) -> Result<bool> {
        if intent.protected() {
            self.lobby.accept_palette();
        }
        if intent.transfer_request()
            || matches!(intent, Intent::Browse(carve_net::browse::Ask::Leave))
        {
            self.requested_room = None;
            self.requested_watch = None;
            if matches!(self.retry, Some(super::RetryIntent::Transfer(_))) {
                self.retry = None;
            }
        }
        match intent {
            Intent::Ssj(carve_client::config::SsjCommand::Open) => {
                if self.screen.modal() == ClientModal::Lobby && self.lobby.page == Page::Ssj {
                    if self.lobby.has_session() {
                        return self.intent(Intent::Resume);
                    }
                    self.lobby.open(Page::Home);
                } else if let Screen::Game(p) = &mut self.screen {
                    if p.paused() {
                        self.lobby.open(Page::Ssj);
                    } else {
                        self.lobby.overlay(p, Page::Ssj);
                    }
                } else {
                    self.lobby.open(Page::Ssj);
                }
            }
            Intent::Ssj(cmd) => {
                let profile = &mut self.lobby.options.profile;
                let reply = cmd.apply(profile);
                if let Screen::Game(p) = &mut self.screen {
                    match reply.and_then(|line| p.game.set_ssj(profile.data.ssj).map(|()| line)) {
                        Ok(line) => p.ui.message(&line),
                        Err(e) => p.ui.message(&e.to_string()),
                    }
                    if p.ui.modal() == ClientModal::Chat {
                        return self.intent(Intent::Resume);
                    }
                } else {
                    self.lobby.open_console(true);
                    match reply {
                        Ok(line) => self.lobby.console.message(&line),
                        Err(e) => self.lobby.console.message(&e.to_string()),
                    }
                }
            }
            Intent::CancelLoad(scope) => self.cancel_load(scope)?,
            Intent::Retry => self.retry_load()?,
            Intent::Quit => return Ok(true),
            Intent::Disconnect => self.home()?,
            Intent::Settings | Intent::Overlay | Intent::Palette => {
                let page = if intent == Intent::Settings {
                    Page::Settings
                } else {
                    Page::Home
                };
                let resume = self.screen.modal() != ClientModal::Lobby;
                if let Screen::Game(p) = &mut self.screen {
                    if p.paused() {
                        self.lobby.open(page);
                    } else {
                        self.lobby.overlay(p, page);
                    }
                    if intent == Intent::Palette {
                        self.lobby.live.sync(&p.game, &p.ui);
                        self.lobby.palette(resume);
                    }
                } else {
                    self.lobby.open(page);
                }
            }
            Intent::Zones => {
                self.lobby.options.zones ^= true;
                self.intent(Intent::Resume)?;
            }
            Intent::Console => {
                self.intent(Intent::Resume)?;
                if let Screen::Game(p) = &mut self.screen {
                    p.ui.open(&mut p.game, ClientModal::Console);
                }
            }
            Intent::Pause | Intent::Resume | Intent::Studio => {
                if let Screen::Game(p) = &mut self.screen {
                    if p.paused() && p.game.can_pause() {
                        self.last_tick = std::time::Instant::now();
                    }
                    if p.paused() {
                        self.lobby.back_to_game(p);
                        self.frame_period = super::frame_period(self.lobby.options.fps);
                        self.display.window.set_cursor(CursorIcon::Default);
                    }
                    let modal = if intent == Intent::Studio {
                        ClientModal::Studio
                    } else {
                        ClientModal::Play
                    };
                    if intent == Intent::Resume {
                        self.lobby.resume(&mut p.ui, &mut p.game);
                    } else {
                        p.ui.open(&mut p.game, modal);
                    }
                }
            }
            Intent::Browse(ask) => {
                let request = self.lobby.browse.request(ask);
                let result = if let Some(remote) = &mut self.visitor {
                    remote.browse(request)
                } else if let Screen::Game(p) = &mut self.screen {
                    p.game.browse(request)
                } else {
                    anyhow::bail!("missing Hub session")
                };
                if let Err(e) = result {
                    self.lobby.error(e)
                } else if let carve_net::browse::Ask::Solo(map) = ask {
                    self.requested_room = Some(super::loads::RoomRequest {
                        serial: request.serial,
                        map,
                        attempt: self.attempt(),
                        sent: std::time::Instant::now(),
                    });
                } else if intent.watch()
                    && let Screen::Game(p) = &mut self.screen
                {
                    p.ui.dispatched(&intent);
                    self.lobby.watch_requested(p.game.view.view_epoch);
                }
            }
            Intent::Panel(line) => {
                if let Screen::Game(p) = &mut self.screen {
                    if let Err(e) = p.game.request_table(&line) {
                        self.lobby.error(e);
                    } else {
                        p.ui.dispatched(&intent);
                        if intent.watch() {
                            self.lobby.watch_requested(p.game.view.view_epoch);
                        }
                    }
                }
            }
            Intent::Command(_) | Intent::Navigate(_) | Intent::Ask(..) => {
                if let Some(visitor) = &mut self.visitor
                    && let Intent::Navigate(to) = intent
                {
                    match visitor.navigate(to) {
                        Err(e) => self.lobby.error(e),
                        Ok(()) => {
                            if let carve_net::world::Navigate::Watch(target) = to {
                                self.requested_watch = Some(super::loads::WatchRequest {
                                    target,
                                    attempt: 0,
                                    sent: std::time::Instant::now(),
                                });
                            }
                        }
                    }
                }
                if let Screen::Game(p) = &mut self.screen {
                    let stance = p.game.stance();
                    let owner = intent.command_owner(stance);
                    let arm_practice = intent.enters_practice_from_spectate(stance);
                    match intent {
                        Intent::Command(line) => {
                            if p.ui.edit_zone(&mut p.game, &line) {
                                let was_paused = p.paused();
                                if zone_resume_resets_tick(was_paused, p.ui.modal()) {
                                    self.last_tick = std::time::Instant::now();
                                }
                                if was_paused {
                                    self.lobby.back_to_game(p);
                                    self.frame_period = super::frame_period(self.lobby.options.fps);
                                    self.display.window.set_cursor(CursorIcon::Default);
                                }
                                p.ui.open(&mut p.game, ClientModal::Play);
                                self.grab();
                                return Ok(false);
                            }
                            if let Some(page) = Page::from_command(&line) {
                                if !p.paused() {
                                    self.lobby.overlay(p, page);
                                }
                                self.lobby.table_command(page, line);
                                self.grab();
                                return Ok(false);
                            }
                            if !p.game.enqueue(&line) {
                                p.ui.message("Command queue is full");
                                return Ok(false);
                            }
                        }
                        Intent::Ask(ask, _) => {
                            use carve_net::menu::Choice;
                            if let Err(e) = p.game.ask(ask)
                                && ask.choice != Choice::Close
                            {
                                self.lobby.error(e);
                                return Ok(false);
                            }
                            if matches!(
                                ask.choice,
                                Choice::Board(_) | Choice::Next | Choice::Previous
                            ) {
                                self.lobby.live.previous = Some(ask.generation);
                                self.lobby.live.sheet = None;
                                self.lobby.note = None;
                                return Ok(false);
                            }
                        }
                        Intent::Navigate(to) => {
                            if let Err(e) = p.game.navigate(to) {
                                p.ui.message(&e.to_string());
                                return Ok(false);
                            }
                            if let carve_net::world::Navigate::Watch(target) = to {
                                self.requested_watch = Some(super::loads::WatchRequest {
                                    target,
                                    attempt: p.game.attempt(),
                                    sent: std::time::Instant::now(),
                                });
                            }
                        }
                        _ => {}
                    }
                    p.ui.dispatched(&intent);
                    p.ui.request_camera(&p.game, intent);
                    if p.paused() {
                        self.lobby.back_to_game(p);
                        self.frame_period = super::frame_period(self.lobby.options.fps);
                    }
                    if p.ui.modal() != ClientModal::Console || owner.is_some() {
                        if p.ui.modal() != ClientModal::Play {
                            self.last_tick = std::time::Instant::now();
                            p.ui.open(&mut p.game, ClientModal::Play);
                        }
                        if let Some(owner) = owner {
                            p.game.controls.route(owner);
                            if arm_practice {
                                p.game
                                    .controls
                                    .arm_practice_reclaim(std::time::Instant::now());
                            }
                        } else if p.game.stance() == carve_plugins::Stance::Spectate {
                            p.game.controls.route(InputOwner::Watch);
                        }
                    }
                }
            }
            Intent::Fullscreen => {
                self.lobby.options.fullscreen = !self.lobby.options.fullscreen;
                self.fullscreen();
            }
            Intent::Map(name) => match self.lobby.options.select_local(&name) {
                Ok(()) => self.load(name.to_string())?,
                Err(err) => match &mut self.screen {
                    Screen::Game(p) if p.paused() => self.lobby.error(err),
                    Screen::Game(p) => p.ui.message(&err.to_string()),
                    Screen::Menu(_) => self.lobby.error(err),
                },
            },
            Intent::Link(link) => {
                self.lobby.set_dialog(None);
                if let Screen::Game(p) = &self.screen
                    && self
                        .link_attempt
                        .take()
                        .is_some_and(|g| g != p.game.attempt())
                {
                    self.lobby
                        .error("Invitation expired when the attempt changed");
                    return Ok(false);
                }
                if link.route == carve_client::link::Route::Hub && self.lobby.same_hub(link.address)
                {
                    self.lobby.open(Page::Home);
                } else {
                    self.lobby.options.path = None;
                    self.lobby.options.connect = link.address.literal();
                    self.lobby.options.commands.clear();
                    self.lobby.options.link = Some(link);
                    if link.route == carve_client::link::Route::Hub {
                        self.load_with(
                            format!("Resolving… {}", link.address),
                            super::Entry::Lobby,
                        )?;
                    } else {
                        self.load(link.address.to_string())?;
                    }
                }
            }
            Intent::Connect(addr) => {
                if self.lobby.options.connect == Some(addr) && self.lobby.live.current_hub {
                    self.lobby.open(Page::Home);
                } else {
                    self.lobby.options.select_remote(addr);
                    self.load_with(addr.to_string(), super::Entry::Lobby)?;
                }
            }
            Intent::None => (),
        }
        self.display.sync(self.lobby.options.vsync);
        self.grab();
        Ok(false)
    }

    pub fn key(&mut self, e: KeyEvent) -> Intent {
        use KeyCode::*;
        let down = e.state.is_pressed();
        let PhysicalKey::Code(k) = e.physical_key else {
            if down
                && self.input_mode == ModalInput::Text
                && let Some(s) = e.text
            {
                self.insert(&s);
            }
            return Intent::None;
        };
        let key = Key::code(k);
        let chord = key.chord(self.lobby.modifiers & !key.modifier());
        if !down && let Screen::Game(p) = &mut self.screen {
            p.ui.protection
                .release(key.button, std::time::Instant::now());
            p.game.controls.key(key, false);
            Scrub::reconcile(&p.game, &mut p.ui);
            p.ui.protection
                .score_state(p.game.controls.scores, p.game.view.world_epoch);
        }
        if self.screen.modal() == ClientModal::Lobby {
            if !down {
                self.lobby.release_modifier(key);
                return Intent::None;
            }
            if down
                && (!e.repeat
                    || matches!(k, ArrowUp | ArrowDown | PageUp | PageDown | Backspace)
                    || self.lobby.editing()
                        && !matches!(k, Enter | NumpadEnter | Backquote | Escape | Tab | F11))
            {
                return self.lobby.key(k, e.text.as_deref(), self.ctrl);
            }
            return Intent::None;
        }
        let Screen::Game(p) = &mut self.screen else {
            return Intent::None;
        };
        if !down {
            return Intent::None;
        }
        let game = &mut p.game;
        let ui = &mut p.ui;
        if game.stance() != carve_plugins::Stance::Spectate && ui.zone_key(game, k) {
            return Intent::None;
        }
        if matches!(ui.modal(), ClientModal::Console | ClientModal::Chat) && self.ctrl && k == KeyH
        {
            if !e.repeat {
                match self.lobby.cycle_height(ui.modal()) {
                    Ok(h) if ui.modal() == ClientModal::Chat => ui.options.chat_height = h,
                    Ok(h) => ui.options.console_height = h,
                    Err(e) => ui.message(&e.to_string()),
                }
            }
            return Intent::None;
        }
        if ui.in_studio() {
            let rebound = game.controls.bindings.action(chord) == Some("hudstudio");
            return ui.studio_key(k, rebound, e.repeat, &mut self.lobby.options.profile);
        }
        if ui.modal() == ClientModal::Play {
            if self.ctrl && !e.repeat && k == KeyK {
                return Intent::Palette;
            }
            if game.controls.scores
                && game.view.playback.is_none()
                && !e.repeat
                && matches!(k, PageUp | PageDown)
            {
                p.hud.turn_scores(game, k == PageDown);
                return Intent::None;
            }
            if game.stance() == carve_plugins::Stance::Spectate
                && let Some(action) = Scrub::shortcut(game, k)
            {
                return if !e.repeat || matches!(action, Scrub::Step | Scrub::Back) {
                    action.intent(game)
                } else {
                    Intent::None
                };
            }
        }
        let unbound = game.controls.bindings.action(chord).is_none()
            && game.controls.bindings.action(key).is_none();
        if ui.modal() == ClientModal::Play && !e.repeat && unbound {
            match k {
                F8 => {
                    ui.zones = !ui.zones;
                    return Intent::None;
                }
                F11 => return Intent::Fullscreen,
                F12 => {
                    ui.debug = !ui.debug;
                    return Intent::None;
                }
                _ => {}
            }
        }
        match ui.modal() {
            ClientModal::Play if !e.repeat => {
                let stance = game.stance();
                let event = play_key(&mut game.controls, stance, chord, k, unbound);
                if let Some(event) = event {
                    return ui.event(game, event);
                }
            }
            ClientModal::Lobby if k == Escape => return Intent::Resume,
            ClientModal::Chat | ClientModal::Console if down && k == Tab => {
                if !e.repeat {
                    ui.complete(
                        self.lobby.maps.files(),
                        &self.lobby.options.profile.data,
                        Some((game.mode(), game.features())),
                    );
                }
            }
            ClientModal::Chat | ClientModal::Console
                if down
                    && (!e.repeat || !matches!(k, Escape | Backquote | NumpadEnter | Enter)) =>
            {
                return ui.editor_key(game, k, e.text.as_deref(), self.ctrl);
            }
            _ => {}
        }
        Intent::None
    }

    pub fn insert(&mut self, text: &str) {
        match &mut self.screen {
            Screen::Game(p) if !p.paused() => p.ui.text.insert(text),
            _ => self.lobby.insert(text),
        }
    }

    pub fn cursor(&mut self, p: PhysicalPosition<f64>) {
        if self.input_mode == ModalInput::Captured {
            return;
        }
        self.cursor_pos = Some(p);
        let [w, h] = match &self.screen {
            Screen::Game(play)
                if play.ui.modal() == ClientModal::Lobby
                    || play.ui.in_studio()
                    || play.ui.modal() == ClientModal::Play
                        && play.game.controls.owner == InputOwner::Watch =>
            {
                play.hud.logical
            }
            Screen::Game(_) => return,
            Screen::Menu(hud) => hud.logical,
        };
        let s = self.display.window.inner_size();
        let x = p.x as f32 * w / s.width.max(1) as f32;
        let y = p.y as f32 * h / s.height.max(1) as f32;
        match &mut self.screen {
            Screen::Game(play) if play.ui.in_studio() => {
                play.ui.studio_drag([w, h], [x, y]);
            }
            Screen::Game(p) if !p.paused() => {
                Scrub::drag(&p.game, &mut p.ui, [w, h], x);
            }
            _ => {
                if self.lobby.pointer(x, y) {
                    self.dirty = true;
                    self.display
                        .window
                        .set_cursor(if self.lobby.hover.is_some() {
                            CursorIcon::Pointer
                        } else {
                            CursorIcon::Default
                        });
                }
            }
        }
    }
    pub fn button(&mut self, button: MouseButton, down: bool) -> Intent {
        if !down {
            self.lobby.release();
        }
        if !down && let Screen::Game(p) = &mut self.screen {
            if button == MouseButton::Left {
                Scrub::release(&mut p.ui);
            }
            let key = Key::mouse(button);
            p.ui.protection
                .release(key.button, std::time::Instant::now());
            p.game.controls.key(key, false);
            Scrub::reconcile(&p.game, &mut p.ui);
            p.ui.protection
                .score_state(p.game.controls.scores, p.game.view.world_epoch);
        }
        if self.input_mode != ModalInput::Captured
            && down
            && let Some(p) = self.cursor_pos
        {
            self.cursor(p);
        }
        if self.screen.modal() == ClientModal::Lobby {
            return if down {
                self.lobby.click(button)
            } else {
                Intent::None
            };
        }
        let Screen::Game(play) = &mut self.screen else {
            return Intent::None;
        };
        let game = &mut play.game;
        let ui = &mut play.ui;
        if ui.modal() == ClientModal::Play
            && game.controls.scores
            && down
            && matches!(button, MouseButton::Left | MouseButton::Right)
            && (button == MouseButton::Right || !game.controls.score_cursor())
        {
            if button == MouseButton::Right && game.controls.owner == InputOwner::Peek {
                game.controls.score_pointer = true;
            }
            self.grab();
            return Intent::None;
        }
        if down
            && button == MouseButton::Left
            && self.input_mode == ModalInput::Captured
            && ui.zone_click(game)
        {
            return Intent::None;
        }
        if ui.in_studio() {
            if button == MouseButton::Left {
                if down
                    && self.focused
                    && let Some(p) = self.cursor_pos
                {
                    let [w, h] = play.hud.logical;
                    let s = self.display.window.inner_size();
                    let at = [
                        p.x as f32 * w / s.width.max(1) as f32,
                        p.y as f32 * h / s.height.max(1) as f32,
                    ];
                    return ui.studio_press(
                        [w, h],
                        &play.hud.boxes,
                        at,
                        &mut self.lobby.options.profile,
                    );
                } else {
                    ui.studio.release();
                }
            }
            return Intent::None;
        }
        if self.input_mode != ModalInput::Captured
            && self.focused
            && down
            && button == MouseButton::Left
            && matches!(ui.modal(), ClientModal::Play | ClientModal::Chat)
            && (ui.modal() == ClientModal::Chat || !ui.cinema() || game.controls.scores)
            && let Some(p) = self.cursor_pos
        {
            let size = play.hud.logical;
            let s = self.display.window.inner_size();
            let point = [
                p.x as f32 * size[0] / s.width.max(1) as f32,
                p.y as f32 * size[1] / s.height.max(1) as f32,
            ];
            if ui.modal() == ClientModal::Chat {
                let g = carve_client::chat::Geometry::chat(size, ui.options.chat_height);
                if g.submit(point) {
                    return ui.editor_key(game, KeyCode::Enter, None, false);
                }
                if ui.chat.click(g, point) {
                    ui.text.reset_scroll();
                    let profile = &mut self.lobby.options.profile;
                    if let Err(e) = profile.update(|c| {
                        c.chat = ui.chat.cfg.clone();
                        Ok(())
                    }) {
                        ui.chat.cfg = profile.data.chat.clone();
                        ui.message(&e.to_string());
                    }
                    if let Err(e) = ui.chat.refresh(game) {
                        ui.message(&e.to_string())
                    }
                }
                return Intent::None;
            }
            if game.controls.owner == InputOwner::Watch
                && let Some(action) = Scrub::hit(game, ui, size, point)
            {
                return action.press(game, ui);
            }
            if game.controls.scores {
                if let Some(action) = play.hud.score_click(game, point) {
                    return match action {
                        ScoreAction::Spec(id) => command(&format!("!spec live {id}")),
                        ScoreAction::Follow => command("!follow"),
                        ScoreAction::Vote {
                            election_id,
                            extend,
                            choice,
                        } => command(&format!(
                            "!vote {} {choice} {election_id}",
                            if extend { "extend" } else { "map" }
                        )),
                    };
                }
                return Intent::None;
            }
        }
        if self.input_mode == ModalInput::Captured
            && down
            && let Some(event) = game
                .controls
                .key(Key::mouse(button).chord(self.lobby.modifiers), true)
        {
            return ui.event(game, event);
        } else if down && game.controls.owner == InputOwner::Watch {
            let chord = Key::mouse(button).chord(self.lobby.modifiers);
            if game.stance() != carve_plugins::Stance::Spectate {
                let event = game.controls.play_press(chord, game.stance());
                if game.controls.owner == InputOwner::Watch && button == MouseButton::Left {
                    game.controls.route(InputOwner::Play);
                }
                if let Some(event) = event {
                    return ui.event(game, event);
                }
            } else if let Some(event) = game.controls.watch_binding(chord) {
                return ui.event(game, event);
            }
        }
        Intent::None
    }

    pub fn scroll(&mut self, delta: MouseScrollDelta) -> Intent {
        let y = match delta {
            MouseScrollDelta::LineDelta(_, y) => y as f64,
            MouseScrollDelta::PixelDelta(p) => p.y,
        };
        match &mut self.screen {
            Screen::Game(p) if p.paused() => self.lobby.scroll(y),
            Screen::Menu(_) => self.lobby.scroll(y),
            Screen::Game(p) if p.ui.in_studio() => p.ui.studio.scale(&mut p.ui.mode_hud.layout, y),
            Screen::Game(p) if zone_scroll_intercept(p.ui.zone.locked(), self.input_mode, y) => {
                p.ui.zone_key(
                    &mut p.game,
                    if y > 0. {
                        KeyCode::NumpadAdd
                    } else {
                        KeyCode::NumpadSubtract
                    },
                );
            }
            Screen::Game(p) if p.game.controls.owner == InputOwner::Watch && y != 0. => {
                if p.game.stance() != carve_plugins::Stance::Spectate {
                    if let Some(e) =
                        p.game
                            .controls
                            .play_wheel(y, self.lobby.modifiers, p.game.stance())
                    {
                        return p.ui.event(&mut p.game, e);
                    }
                } else {
                    let key = if y > 0. {
                        Key::WHEEL_UP
                    } else {
                        Key::WHEEL_DOWN
                    };
                    if let Some(e) = p
                        .game
                        .controls
                        .watch_binding(key.chord(self.lobby.modifiers))
                    {
                        return p.ui.event(&mut p.game, e);
                    }
                }
            }
            Screen::Game(p)
                if self.input_mode == ModalInput::Captured
                    || p.game.controls.owner == InputOwner::Peek =>
            {
                if let Some(e) = p.game.controls.wheel_chord(y, self.lobby.modifiers) {
                    return p.ui.event(&mut p.game, e);
                }
            }
            Screen::Game(p)
                if matches!(p.ui.modal(), ClientModal::Console | ClientModal::Chat) && y != 0. =>
            {
                p.ui.text.wheel(match delta {
                    MouseScrollDelta::LineDelta(_, lines) => f64::from(lines),
                    MouseScrollDelta::PixelDelta(px) => px.y / 23.,
                });
            }
            _ => (),
        }
        Intent::None
    }
}

fn command(line: &str) -> Intent {
    carve_net::Text::from(line).map_or(Intent::None, Intent::Command)
}

#[test]
fn tab_never_consumes_live_escape() {
    use KeyCode::{Escape, Tab};
    let mut c = Controls::default();
    c.key(Key::code(Tab), true);
    assert!(c.scores && c.owner == InputOwner::Peek);
    for bound in [true, false] {
        assert_eq!(
            play_key(
                &mut c,
                carve_plugins::Stance::Run,
                Key::code(Escape),
                Escape,
                bound
            ),
            Some(Event::Pause)
        );
    }
}
