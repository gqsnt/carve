use super::{Screen, Session};
use anyhow::Result;
use carve_client::{
    input::{Event, Key},
    interface::{Intent, Panel},
    render::hud::menu_item,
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
        let capture =
            self.focused && matches!(&self.screen,Screen::Game(p) if p.ui.panel==Panel::Play);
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
                Screen::Game(p) => matches!(p.ui.panel, Panel::Console | Panel::Chat),
                Screen::Menu(_) => self.lobby.editing(),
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
            Intent::Resume => {
                if let Screen::Game(p) = &mut self.screen {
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
                match &mut self.screen {
                    Screen::Game(p) => p.ui.insert(&s),
                    Screen::Menu(_) => self.lobby.insert(&s),
                }
            }
            return Intent::None;
        };
        let Screen::Game(p) = &mut self.screen else {
            if down
                && (!e.repeat
                    || matches!(k, ArrowUp | ArrowDown | PageUp | PageDown | Backspace)
                    || self.lobby.editing()
                        && !matches!(k, Enter | NumpadEnter | Backquote | Escape | Tab | F11))
            {
                return self.lobby.key(k, e.text.as_deref(), self.ctrl);
            }
            return Intent::None;
        };
        let game = &mut p.game;
        let ui = &mut p.ui;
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
            Panel::Chat | Panel::Console
                if down
                    && (!e.repeat || !matches!(k, Escape | Backquote | NumpadEnter | Enter)) =>
            {
                return ui.editor_key(game, k, e.text.as_deref());
            }
            _ => {}
        }
        Intent::None
    }

    pub fn cursor(&mut self, p: PhysicalPosition<f64>) {
        if self.captured {
            return;
        }
        self.cursor_pos = Some(p);
        let [w, h] = match &self.screen {
            Screen::Game(play) if play.ui.panel == Panel::Menu => play.hud.logical,
            Screen::Game(_) => return,
            Screen::Menu(hud) => hud.logical,
        };
        let s = self.display.window.inner_size();
        let x = p.x as f32 * w / s.width.max(1) as f32;
        let y = p.y as f32 * h / s.height.max(1) as f32;
        match &mut self.screen {
            Screen::Menu(_) => {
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
            Screen::Game(play) => {
                self.pointed = menu_item([w, h], x, y);
                if let Some(i) = self.pointed {
                    play.ui.menu = i;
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
        let Screen::Game(play) = &mut self.screen else {
            return if down {
                self.lobby.click(button)
            } else {
                Intent::None
            };
        };
        let game = &mut play.game;
        let ui = &mut play.ui;
        if self.captured {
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
            Screen::Menu(_) => self.lobby.scroll(y),
            Screen::Game(p) if self.captured => {
                if let Some(e) = p.game.controls.wheel(y) {
                    p.ui.event(&mut p.game, e);
                }
            }
            _ => (),
        }
    }
}
