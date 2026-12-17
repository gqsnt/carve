use super::{Screen, Session};
use anyhow::Result;
use carve_client::{
    input::{Event, Key},
    interface::{Intent, Panel},
    render::hud::{Scrub, WorldPage, menu_item, plugin_item, world_item},
};
use winit::{
    dpi::PhysicalPosition,
    event::{KeyEvent, MouseButton, MouseScrollDelta},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorGrabMode, CursorIcon, Fullscreen},
};

impl Session {
    pub fn focus(&mut self, focused: bool) {
        if self.focused && !focused {
            // Held keys cannot survive an app switch. Local practice pauses,
            // remote play keeps sending neutral input.
            if let Screen::Game(p) = &mut self.screen {
                p.ui.open(&mut p.game, Panel::Menu);
            }
            self.ctrl = false;
        }
        self.focused = focused;
        self.grab();
    }
    pub fn grab(&mut self) {
        let w = &self.display.window;
        let capture = self.focused
            && matches!(&self.screen,Screen::Game(p) if p.ui.panel==Panel::Play && !p.ui.studio.active && !(p.game.controls.scores && p.ui.worlds_open && p.game.hub().is_some()) && p.game.menu().is_none() && p.game.view.playback.is_none());
        if self.captured != capture {
            if capture {
                // Locked gives unbounded device deltas. X11 only supports
                // confinement, with motion supplied separately by XI2.
                if let Screen::Game(p) = &mut self.screen {
                    match w
                        .set_cursor_grab(CursorGrabMode::Locked)
                        .or_else(|_| w.set_cursor_grab(CursorGrabMode::Confined))
                    {
                        Ok(()) => {
                            p.ui.pointer_error = false;
                            self.captured = true;
                        }
                        Err(e) => {
                            eprintln!("mouse capture unavailable  {e}");
                            p.ui.pointer_error = true;
                            p.ui.open(&mut p.game, Panel::Menu);
                        }
                    }
                }
            } else {
                if let Err(e) = w.set_cursor_grab(CursorGrabMode::None) {
                    eprintln!("mouse release  {e}");
                }
                self.captured = false;
                w.set_cursor(CursorIcon::Default);
            }
            w.set_cursor_visible(!self.captured);
            self.pointed = None;
            self.cursor_pos = None;
        }
        let editing = self.focused
            && match &self.screen {
                Screen::Game(p) if !self.lobby.in_game => {
                    matches!(p.ui.panel, Panel::Console | Panel::Chat)
                }
                _ => self.lobby.editing(),
            };
        if self.editing != editing {
            w.set_ime_allowed(editing);
            self.editing = editing;
        }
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
        match intent {
            Intent::Quit => return Ok(true),
            Intent::Disconnect => self.home()?,
            Intent::Settings => {
                if let Screen::Game(p) = &mut self.screen {
                    self.lobby.overlay(p, carve_client::options::Page::Settings);
                    println!("Settings opened  tick {}", p.game.ticks);
                    self.pointed = None;
                }
            }
            Intent::Pause => {
                if let Screen::Game(p) = &mut self.screen {
                    self.lobby.back_to_game(p);
                    self.frame_period = super::frame_period(self.lobby.options.fps);
                    self.display.window.set_cursor(CursorIcon::Default);
                    self.pointed = None;
                    println!(
                        "Applied settings  tick {}  {:?}  sensitivity {}  {} fps",
                        p.game.ticks,
                        p.game.controls.bindings.labels(),
                        p.game.controls.bindings.sensitivity,
                        self.lobby.options.fps
                    );
                }
            }
            Intent::Resume => {
                if let Screen::Game(p) = &mut self.screen {
                    if p.paused() && p.game.network().is_none() {
                        // The last idle wait belongs to the pause, even if a
                        // key woke the loop between simulation deadlines.
                        self.last_tick = std::time::Instant::now();
                    }
                    p.ui.open(&mut p.game, Panel::Play);
                }
            }
            Intent::Fullscreen => {
                self.lobby.options.fullscreen = !self.lobby.options.fullscreen;
                self.fullscreen();
            }
            Intent::Map(name) => match self.lobby.options.select_local(&name) {
                Ok(()) => self.load(name.to_string())?,
                Err(err) => match &mut self.screen {
                    Screen::Game(p) => p.ui.message(&err.to_string()),
                    Screen::Menu(_) => self.lobby.error(err),
                },
            },
            Intent::Link(link) => {
                self.lobby.options.path = None;
                self.lobby.options.connect = link.address.literal();
                self.lobby.options.commands.clear();
                self.lobby.options.link = Some(link);
                self.load(link.address.to_string())?;
            }
            Intent::Connect(addr) => {
                self.lobby.options.select_remote(addr);
                self.load(addr.to_string())?;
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
                && self.editing
                && let Some(s) = e.text
            {
                self.insert(&s);
            }
            return Intent::None;
        };
        if self.lobby.in_game || matches!(self.screen, Screen::Menu(_)) {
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
        let game = &mut p.game;
        let ui = &mut p.ui;
        if ui.studio.active {
            if down && self.focused && !e.repeat {
                match k {
                    F7 | Enter | NumpadEnter => {
                        let prefs = ui.mode_hud;
                        match self.lobby.options.profile.update(|c| {
                            if game.mode() == carve_sim::Mode::Bhop {
                                c.hud.bhop = prefs
                            } else {
                                c.hud.surf = prefs
                            }
                            Ok(())
                        }) {
                            Ok(()) => {
                                ui.close_studio(true);
                                ui.message("HUD layout saved");
                            }
                            Err(e) => ui.message(&e.to_string()),
                        }
                    }
                    Home => ui.mode_hud.layout = Default::default(),
                    Escape => ui.close_studio(false),
                    _ => {}
                }
            }
            return Intent::None;
        }
        if down
            && self.focused
            && !e.repeat
            // F7 alone belongs to the runner's bindings (usually !mapsleft).
            && k == F7
            && self.ctrl
            && ui.panel == Panel::Play
            && game.menu().is_none()
            && game.view.playback.is_none()
        {
            game.controls.clear();
            ui.edit_hud();
            return Intent::None;
        }
        if self.focused
            && down
            && !e.repeat
            && game.controls.scores
            && ui.panel == Panel::Play
            && !ui.worlds_open
            && matches!(k, PageUp | PageDown)
        {
            game.turn_scores(k == PageDown);
            return Intent::None;
        }
        if self.focused
            && down
            && !e.repeat
            && game.controls.scores
            && let Some(page) = WorldPage::new(game, ui.world_page)
            && ui.panel == Panel::Play
        {
            if k == F2 {
                ui.worlds_open = !ui.worlds_open;
                ui.world_page = 0;
                return Intent::None;
            }
            if ui.worlds_open && matches!(k, PageDown | PageUp) {
                ui.world_page = page.turn(k == PageDown);
                return Intent::None;
            }
            if ui.worlds_open
                && k != Escape
                && let Some(n) = ui.menu_keypress(k, true, false, false)
            {
                if let Some(to) = page.select(usize::from(n) - 1)
                    && let Err(e) = game.navigate(to)
                {
                    ui.message(&e.to_string())
                }
                return Intent::None;
            }
        }
        if down
            && game.menu().is_some()
            && let Some(n) = ui.menu_keypress(k, self.focused, e.repeat, game.controls.scores)
        {
            if let Err(e) = game.select(n) {
                ui.message(&e.to_string());
            }
            return Intent::None;
        }
        if down
            && self.focused
            && ui.panel == Panel::Play
            && !game.controls.scores
            && game.menu().is_none()
            && game.view.playback.is_some()
            && let Some(action) = Scrub::key(k)
        {
            if !e.repeat || matches!(action, Scrub::Step | Scrub::Back) {
                action.apply(game)
            }
            return Intent::None;
        }
        if down && !e.repeat {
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
        match ui.panel {
            Panel::Play if !e.repeat => {
                let event = match k {
                    Escape if down => Some(Event::Pause),
                    Enter | NumpadEnter if down => Some(Event::Chat),
                    Backquote if down && game.controls.bindings.action(Key::Code(k)).is_none() => {
                        Some(Event::Console)
                    }
                    _ => game.controls.key(Key::Code(k), down),
                };
                if let Some(event) = event {
                    ui.event(game, event);
                }
            }
            Panel::Menu if down && !e.repeat => return ui.menu_key(game, k),
            Panel::Chat | Panel::Console if down && k == Tab => {
                if !e.repeat {
                    ui.complete(
                        self.lobby.maps.files(),
                        &self.lobby.options.profile.data,
                        Some((game.mode(), game.features())),
                    );
                }
            }
            Panel::Chat | Panel::Console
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
            Screen::Game(p) if !self.lobby.in_game => p.ui.text.insert(text),
            _ => self.lobby.insert(text),
        }
    }

    pub fn cursor(&mut self, p: PhysicalPosition<f64>) {
        if self.captured {
            return;
        }
        self.cursor_pos = Some(p);
        let [w, h] = match &self.screen {
            Screen::Game(play) if play.ui.panel == Panel::Menu || play.ui.studio.active => {
                play.hud.logical
            }
            Screen::Game(_) => return,
            Screen::Menu(hud) => hud.logical,
        };
        let s = self.display.window.inner_size();
        let x = p.x as f32 * w / s.width.max(1) as f32;
        let y = p.y as f32 * h / s.height.max(1) as f32;
        match &mut self.screen {
            Screen::Game(play) if play.ui.studio.active => {
                let width = play.ui.options.safe_zone.width([w, h]);
                play.ui
                    .studio
                    .drag(&mut play.ui.mode_hud.layout, [width, h], [x, y]);
            }
            Screen::Game(play) if !self.lobby.in_game => {
                self.pointed = menu_item([w, h], x, y);
                if let Some(i) = self.pointed {
                    play.ui.menu = i;
                }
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
        if !self.captured
            && down
            && let Some(p) = self.cursor_pos
        {
            self.cursor(p);
        }
        if self.lobby.in_game || matches!(self.screen, Screen::Menu(_)) {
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
        if ui.studio.active {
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
                    if let Some(key) = carve_client::interface::studio::Studio::switch([w, h], at) {
                        ui.studio_toggle(key);
                    } else {
                        ui.studio.press(&play.hud.boxes, ui.mode_hud.layout, at);
                    }
                } else {
                    ui.studio.release();
                }
            }
            return Intent::None;
        }
        if !self.captured
            && self.focused
            && down
            && button == MouseButton::Left
            && matches!(ui.panel, Panel::Play | Panel::Chat)
            && (ui.panel == Panel::Chat || ui.hud || game.controls.scores)
            && let Some(p) = self.cursor_pos
        {
            let size = play.hud.logical;
            let s = self.display.window.inner_size();
            let point = [
                p.x as f32 * size[0] / s.width.max(1) as f32,
                p.y as f32 * size[1] / s.height.max(1) as f32,
            ];
            if ui.panel == Panel::Chat {
                if ui.chat.click(size, point) {
                    ui.text.scroll = 0;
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
            if game.controls.scores {
                if ui.worlds_open
                    && let Some(page) = WorldPage::new(game, ui.world_page)
                    && let Some(nav) = world_item(size, point, page)
                    && let Err(e) = game.navigate(nav)
                {
                    ui.message(&e.to_string())
                }
                return Intent::None;
            }
            if let Some(menu) = game.menu() {
                if let Some(digit) = plugin_item(size, point)
                    && menu.allows(digit)
                    && let Err(e) = game.select(digit)
                {
                    ui.message(&e.to_string());
                }
            } else if let Some(t) = game.view.playback
                && let Some(action) = Scrub::hit(size, point, t)
            {
                action.apply(game);
            }
        } else if self.captured {
            if let Some(event) = game.controls.key(Key::Mouse(button), down) {
                ui.event(game, event);
            }
        } else if down
            && button == MouseButton::Left
            && ui.panel == Panel::Menu
            && let Some(i) = self.pointed
        {
            ui.menu = i;
            return ui.select(game);
        }
        Intent::None
    }

    pub fn scroll(&mut self, delta: MouseScrollDelta) {
        let y = match delta {
            MouseScrollDelta::LineDelta(_, y) => y as f64,
            MouseScrollDelta::PixelDelta(p) => p.y,
        };
        match &mut self.screen {
            _ if self.lobby.in_game => self.lobby.scroll(y),
            Screen::Menu(_) => self.lobby.scroll(y),
            Screen::Game(p) if p.ui.studio.active => {
                p.ui.studio.scale(&mut p.ui.mode_hud.layout, y)
            }
            Screen::Game(p)
                if p.ui.panel == Panel::Play
                    && p.game.controls.scores
                    && p.ui.worlds_open
                    && y != 0. =>
            {
                if let Some(page) = WorldPage::new(&p.game, p.ui.world_page) {
                    p.ui.world_page = page.turn(y < 0.);
                }
            }
            Screen::Game(p) if self.captured => {
                if let Some(e) = p.game.controls.wheel(y) {
                    p.ui.event(&mut p.game, e);
                }
            }
            Screen::Game(p) if matches!(p.ui.panel, Panel::Console | Panel::Chat) && y != 0. => {
                p.ui.text.scroll_lines(if y > 0. { 1 } else { -1 });
            }
            _ => (),
        }
    }
}
