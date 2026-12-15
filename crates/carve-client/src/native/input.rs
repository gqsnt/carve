use super::Session;
use carve_client::{
    input::{Event, Key},
    interface::{Intent, Panel},
    render::hud::menu_item,
};
use winit::{
    dpi::PhysicalPosition,
    event::{KeyEvent, MouseButton, MouseScrollDelta},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorGrabMode, Fullscreen},
};

impl Session {
    pub fn focus(&mut self, focused: bool) {
        if self.focused && !focused {
            // Never replay keys held across an app switch. Local practice
            // pauses and remote play keeps sending neutral input.
            self.play.ui.open(&mut self.play.game, Panel::Menu);
        }
        self.focused = focused;
        self.grab();
    }
    pub fn grab(&mut self) {
        let window = &self.display.window;
        let ui = &mut self.play.ui;
        let capture = self.focused && ui.panel == Panel::Play;
        if self.captured != capture {
            if capture {
                // Locked gives unbounded device deltas. X11 only supports
                // confinement, with motion supplied separately by XI2.
                match window
                    .set_cursor_grab(CursorGrabMode::Locked)
                    .or_else(|_| window.set_cursor_grab(CursorGrabMode::Confined))
                {
                    Ok(()) => {
                        ui.pointer_error = false;
                        self.captured = true;
                    }
                    Err(e) => {
                        eprintln!("mouse capture unavailable  {e}");
                        ui.pointer_error = true;
                        ui.open(&mut self.play.game, Panel::Menu);
                    }
                }
            } else {
                if let Err(e) = window.set_cursor_grab(CursorGrabMode::None) {
                    eprintln!("mouse release  {e}");
                }
                self.captured = false;
            }
            window.set_cursor_visible(!self.captured);
            self.pointed = None;
        }
        let editing = self.focused && matches!(ui.panel, Panel::Console | Panel::Chat);
        if self.editing != editing {
            window.set_ime_allowed(editing);
            self.editing = editing;
        }
    }

    pub fn intent(&mut self, intent: Intent) -> bool {
        match intent {
            Intent::Quit => return true,
            Intent::Resume => self.play.ui.open(&mut self.play.game, Panel::Play),
            Intent::Fullscreen => {
                let w = &self.display.window;
                let mode = w
                    .fullscreen()
                    .is_none()
                    .then_some(Fullscreen::Borderless(None));
                w.set_fullscreen(mode);
            }
            Intent::None => {}
        }
        self.grab();
        false
    }

    pub fn key(&mut self, e: KeyEvent) -> Intent {
        use KeyCode::*;
        let game = &mut self.play.game;
        let ui = &mut self.play.ui;
        let down = e.state.is_pressed();
        let PhysicalKey::Code(k) = e.physical_key else {
            if down
                && self.editing
                && let Some(s) = e.text
            {
                ui.insert(&s);
            }
            return Intent::None;
        };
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
        if self.play.ui.panel != Panel::Menu {
            return;
        }
        let [w, h] = self.play.hud.logical;
        let s = self.display.window.inner_size();
        let x = p.x as f32 * w / s.width.max(1) as f32;
        let y = p.y as f32 * h / s.height.max(1) as f32;
        self.pointed = menu_item([w, h], x, y);
        if let Some(i) = self.pointed {
            self.play.ui.menu = i;
        }
    }

    pub fn button(&mut self, button: MouseButton, down: bool) -> Intent {
        let game = &mut self.play.game;
        let ui = &mut self.play.ui;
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
        let game = &mut self.play.game;
        if let Some(e) = game.controls.wheel(y) {
            self.play.ui.event(game, e);
            self.grab();
        }
    }
}
