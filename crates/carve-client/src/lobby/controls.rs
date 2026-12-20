use super::*;
use crate::interface::client_command;
use winit::{event::MouseButton, keyboard::KeyCode};

impl Lobby {
    pub fn editing(&self) -> bool {
        self.loading.is_none()
            && self.question.is_none()
            && self.room_confirm.is_none()
            && self.map_issue.is_none()
            && (self.palette.is_some()
                || self.bind_focus
                || self.page.search_maps()
                || self.page == Page::Ranks && self.live.sheet.is_none()
                || self.console.modal == ClientModal::Console
                || self.edit.is_some()
                || matches!(self.page, Page::Maps | Page::Connect))
    }
    pub fn highlighted(&self) -> bool {
        self.replace
    }

    fn result(&mut self, out: Result<()>) -> Intent {
        if let Err(e) = out {
            self.error(e);
        }
        Intent::None
    }
    fn capture_key(&mut self, key: Option<Key>) -> Intent {
        self.held_modifier = None;
        let out = self.bind_key(key.map(|key| key.chord(self.modifiers & !key.modifier())));
        self.result(out)
    }
    pub fn release_modifier(&mut self, key: Key) {
        if self.held_modifier == Some(key) && self.capture.is_some() {
            self.held_modifier = None;
        }
    }
    pub fn release(&mut self) {
        self.drag = None;
    }

    pub(super) fn slide(&mut self) -> Result<()> {
        use std::fmt::Write;
        if let Some((field, x, w)) = self.drag
            && let Some((low, high, scale)) = field.range()
        {
            let raw = low + ((self.pointer_x - x) / w).clamp(0., 1.) * (high - low);
            let value = (raw * scale).round() / scale;
            if field.value(&self.options).parse::<f32>().ok() != Some(value) {
                self.value.clear();
                write!(self.value, "{value}")?;
                self.apply_setting(field)?;
            }
        }
        Ok(())
    }
    pub fn pointer(&mut self, x: f32, y: f32) -> bool {
        self.pointer_x = x;
        if self.drag.is_some() {
            if let Err(e) = self.slide() {
                self.error(e);
                self.drag = None;
            }
            return true;
        }
        let next = if self.console.modal == ClientModal::Console
            || self.capture.is_some() && self.conflict.is_none()
            || self.loading.is_some()
        {
            None
        } else {
            self.hits
                .iter()
                .rev()
                .find(|h| {
                    h.contains(x, y)
                        && (self.conflict.is_none()
                            || matches!(h.action, Action::Conflict(_) | Action::Back))
                })
                .map(|h| h.action)
        };
        let changed = next != self.hover;
        self.hover = next;
        changed
    }
    pub fn click(&mut self, button: MouseButton) -> Intent {
        if self.loading.is_some() {
            return Intent::None;
        }
        if self.map_issue.is_some() {
            if button == MouseButton::Back
                || (button == MouseButton::Left && self.hover == Some(Action::Back))
            {
                return self.action(Action::Back);
            }
            return Intent::None;
        }
        if (self.room_confirm.is_some() || self.clear_checkpoints) && button == MouseButton::Back {
            return self.action(Action::Confirm(false));
        }
        if (self.question.is_some() || self.room_confirm.is_some() || self.clear_checkpoints)
            && button != MouseButton::Left
        {
            return Intent::None;
        }
        if self.reset_confirm && button == MouseButton::Left {
            return if self.hover == Some(Action::Defaults) {
                self.action(Action::Defaults)
            } else {
                self.back()
            };
        }
        if self.palette.is_some() {
            return if let (MouseButton::Left, Some(Action::Quick(i))) = (button, self.hover) {
                self.action(Action::Quick(i))
            } else {
                self.palette_key(KeyCode::Escape, None, false)
            };
        }
        if self.conflict.is_some() {
            return if let (MouseButton::Left, Some(action)) = (button, self.hover) {
                if action == Action::Back {
                    self.back()
                } else {
                    self.action(action)
                }
            } else {
                Intent::None
            };
        }
        if self.capture.is_some() {
            return self.capture_key(Some(Key::mouse(button)));
        }
        if self.console.modal == ClientModal::Console {
            if button == MouseButton::Left {
                self.console.modal = ClientModal::Play;
            }
            return Intent::None;
        }
        if button == MouseButton::Back {
            return self.back();
        }
        if button == MouseButton::Left {
            if let Some(field) = self.edit {
                let out = self.apply_setting(field);
                if out.is_err() {
                    return self.result(out);
                }
            }
            if let Some(a) = self.hover {
                return self.action(a);
            }
        }
        Intent::None
    }
    pub fn scroll(&mut self, delta: f64) {
        if !delta.is_finite()
            || delta == 0.
            || self.room_confirm.is_some()
            || self.loading.is_some()
            || self.map_issue.is_some()
        {
            return;
        }
        if self.palette.is_some() {
            self.palette_key(
                if delta > 0. {
                    KeyCode::ArrowUp
                } else {
                    KeyCode::ArrowDown
                },
                None,
                false,
            );
        } else if self.console.modal == ClientModal::Console {
            self.console.text.wheel(delta);
        } else if self.capture.is_some() && self.conflict.is_none() {
            self.capture_key(Some(if delta > 0. {
                Key::WHEEL_UP
            } else {
                Key::WHEEL_DOWN
            }));
        } else if self.edit.is_none() {
            let n = if delta > 0. { -1 } else { 1 };
            if self.page == Page::Home || self.count() < self.visible {
                self.shift(n);
            } else {
                self.offset = self
                    .offset
                    .saturating_add_signed(n * 3)
                    .min(self.count().saturating_sub(self.visible));
                self.selected = self
                    .selected
                    .clamp(self.offset, self.offset + self.visible.saturating_sub(1));
                self.bound();
                self.last_click = None;
            }
        }
    }

    fn back(&mut self) -> Intent {
        self.note = None;
        if self.reset_confirm {
            self.reset_confirm = false;
            return Intent::None;
        }
        if self.bind_focus {
            self.bind_focus = false;
            return Intent::None;
        }
        self.conflict = None;
        self.held_modifier = None;
        if self.edit.take().is_some() || self.capture.take().is_some() {
            self.replace = false;
            return Intent::None;
        }
        if self.page == Page::Ranks {
            self.browse.jump.clear();
            if self.browse.direct && self.has_session() {
                return Intent::Resume;
            }
        }
        if self.page == Page::Maps && !self.search.is_empty() {
            return self.action(Action::Clear);
        }
        self.action(Action::Back)
    }

    fn console_key(&mut self, k: KeyCode, s: Option<&str>, ctrl: bool) -> Intent {
        use KeyCode::*;
        match k {
            Escape | Backquote => {
                self.console.modal = ClientModal::Play;
                self.console.text.clear_input();
            }
            Tab => self
                .console
                .complete(self.maps.files(), &self.options.profile.data, None),
            Enter | NumpadEnter => {
                let raw = self.console.text.input;
                if raw.is_empty() {
                    self.console.modal = ClientModal::Play;
                } else {
                    self.console.text.remember(raw);
                    if self.live.current_hub && Page::from_command(&raw) == Some(Page::HubMaps) {
                        self.table_command(Page::HubMaps, raw);
                        return Intent::None;
                    }
                    match client_command(&raw) {
                        Ok(Some(cmd)) => {
                            self.console.modal = ClientModal::Play;
                            return cmd;
                        }
                        Ok(None) if raw.trim() == "clear" => self.console.text.log.clear(),
                        Ok(None) => self
                            .console
                            .message("Use map <name>, connect <ip:port>, disconnect or quit"),
                        Err(e) => self.console.message(&e.to_string()),
                    }
                }
            }
            _ => self.console.text.text_key(k, s, ctrl),
        }
        Intent::None
    }

    fn field(&mut self) -> Option<&mut Text> {
        if let Some(p) = self.palette.as_mut() {
            Some(&mut p.query)
        } else if self.bind_focus {
            Some(&mut self.bind_query)
        } else if self.page == Page::Ranks && self.live.sheet.is_none() {
            Some(&mut self.browse.jump)
        } else if self.page.search_maps() {
            Some(&mut self.live.query)
        } else if self.edit.is_some() {
            Some(&mut self.value)
        } else if self.page == Page::Maps {
            Some(&mut self.search)
        } else if self.page == Page::Connect {
            Some(&mut self.direct)
        } else {
            None
        }
    }

    pub(super) fn text_change(&mut self, s: &str, backspace: bool) {
        let replace = self.replace;
        self.replace = false;
        let Some(field) = self.field() else { return };
        if replace {
            field.clear();
        }
        if backspace {
            field.pop();
        }
        for c in s.chars().filter(|c| !c.is_control()) {
            if field.try_push(c).is_err() {
                break;
            }
        }
        self.note = None;
        if self.palette.is_some() {
            self.search_palette();
        } else if self.bind_focus {
            self.selected = 0;
            self.offset = 0;
            self.rebuild_binds();
        } else if self.page.search_maps() {
            self.request_table();
        } else if self.page == Page::Connect {
            self.refresh();
        } else if self.page == Page::Maps {
            self.filter_maps();
        }
    }

    pub fn insert(&mut self, s: &str) {
        if self.loading.is_some() || self.map_issue.is_some() || self.room_confirm.is_some() {
            return;
        }
        if self.console.modal == ClientModal::Console {
            self.console.text.insert(s);
        } else {
            self.text_change(s, false);
        }
    }

    pub fn key(&mut self, k: KeyCode, text: Option<&str>, ctrl: bool) -> Intent {
        use KeyCode::*;
        if self.map_issue.is_some() {
            return if matches!(k, Escape | Enter | NumpadEnter) {
                self.action(Action::Back)
            } else {
                Intent::None
            };
        }
        if self.question.is_some() || self.room_confirm.is_some() || self.clear_checkpoints {
            return match k {
                Enter | NumpadEnter => self.action(Action::Confirm(true)),
                Escape => self.action(Action::Confirm(false)),
                _ => Intent::None,
            };
        }
        if self.loading.is_some() {
            return if k == Escape {
                Intent::Disconnect
            } else {
                Intent::None
            };
        }
        if self.console.modal == ClientModal::Console {
            if ctrl && k == KeyH {
                if let Err(e) = self.cycle_height(ClientModal::Console) {
                    self.error(e);
                }
                return Intent::None;
            }
            return self.console_key(k, text, ctrl);
        }
        if self.reset_confirm {
            return match k {
                Escape => self.back(),
                Enter | NumpadEnter => self.action(Action::Defaults),
                _ => Intent::None,
            };
        }
        if self.conflict.is_some() {
            return match k {
                Escape => self.back(),
                KeyS => self.action(Action::Conflict(true)),
                KeyR => self.action(Action::Conflict(false)),
                _ => Intent::None,
            };
        }
        if self.capture.is_some() {
            let key = Key::code(k);
            if key.modifier() != 0 {
                self.held_modifier = Some(key);
                return Intent::None;
            }
            return match k {
                Escape => self.back(),
                Delete | Backspace if self.modifiers == 0 => self.capture_key(None),
                _ => self.capture_key(Some(Key::code(k))),
            };
        }
        if self.palette.is_some() {
            return self.palette_key(k, text, ctrl);
        }
        if self.edit.is_none() && !self.bind_focus && !self.editing() {
            let code = Key::code(k);
            let chord = code.chord(self.modifiers & !code.modifier());
            match self.options.binds.action(chord) {
                Some("hudview") => {
                    self.options.hud_view = self.options.hud_view.cycle(false);
                    return Intent::None;
                }
                Some("hudstudio") if self.has_session() => return Intent::Studio,
                None if k == F8 => {
                    let out = self.apply_setting(Setting::Zones);
                    return self.result(out);
                }
                None if k == F12 => {
                    let out = self.apply_setting(Setting::Stats);
                    return self.result(out);
                }
                _ => {}
            }
        }
        if ctrl && k == KeyK {
            self.palette(false);
            return Intent::None;
        }
        if k == Escape {
            return self.back();
        }
        if k == Backquote {
            return self.action(Action::Console);
        }
        if k == F11 && !self.editing() {
            return Intent::Fullscreen;
        }
        if self.editing() {
            if ctrl && k == KeyA {
                self.replace = true;
                return Intent::None;
            }
            if matches!(k, Backspace | Delete) {
                self.text_change("", true);
                return Intent::None;
            }
            if let Some(field) = self.edit {
                if matches!(k, Enter | NumpadEnter | Tab) {
                    let result = self.apply_setting(field);
                    return self.result(result);
                }
                if let Some(s) = text
                    && !ctrl
                {
                    self.insert(s);
                }
                return Intent::None;
            }
        }
        if self.page == Page::Binds {
            if self.bind_focus
                && matches!(
                    k,
                    ArrowUp | ArrowDown | PageUp | PageDown | Enter | NumpadEnter | Tab
                )
            {
                self.bind_focus = false;
                if matches!(k, Enter | NumpadEnter | Tab) {
                    return Intent::None;
                }
            } else if !self.bind_focus
                && matches!(k, Delete | Backspace)
                && self.selected < self.count()
            {
                self.action(Action::Bind(self.selected));
                return self.capture_key(None);
            } else if !self.bind_focus
                && !ctrl
                && text.is_some_and(|s| s.chars().any(|v| !v.is_control()))
            {
                self.bind_focus = true;
            }
        }
        let a = match k {
            ArrowUp => {
                self.shift(-1);
                None
            }
            ArrowDown => {
                self.shift(1);
                None
            }
            PageUp | PageDown
                if self.live.sheet.is_none()
                    && matches!(self.page, Page::HubMaps | Page::Ranks) =>
            {
                Some(Action::Browse(BrowseAction::Next(k == PageDown)))
            }
            ArrowLeft | ArrowRight if self.page == Page::Ranks && self.live.sheet.is_none() => {
                Some(Action::Browse(BrowseAction::Cycle {
                    style: ctrl,
                    forward: k == ArrowRight,
                }))
            }
            F5 if matches!(self.page, Page::HubMaps | Page::Ranks) => Some(Action::Refresh),
            ArrowLeft | ArrowRight if self.tool() == Some(Tool::Checkpoints) => {
                Some(Action::Tool(ToolAction::Step(k == ArrowRight)))
            }
            Delete if self.tool() == Some(Tool::Checkpoints) => {
                Some(Action::Tool(ToolAction::Delete(self.selected)))
            }
            PageUp | PageDown if self.tool().is_some() => {
                self.shift(if k == PageDown {
                    self.visible as isize
                } else {
                    -(self.visible as isize)
                });
                None
            }
            PageUp if self.page.table().is_some() => Some(Action::Ask(Choice::Previous)),
            PageDown if self.page.table().is_some() => Some(Action::Ask(Choice::Next)),
            ArrowLeft | ArrowRight if self.page == Page::Ranks => Some(Action::Board {
                style: ctrl,
                forward: k == ArrowRight,
            }),
            PageUp => Some(Action::Scroll(-1)),
            PageDown => Some(Action::Scroll(1)),
            Home => {
                self.shift(-(self.count() as isize));
                None
            }
            End => {
                self.shift(self.count() as isize);
                None
            }
            Enter | NumpadEnter => Some(Action::Go),
            Tab => {
                let tab = self.page.tab() as usize;
                let next = super::Tab::ALL[(tab + 1) % super::Tab::ALL.len()].page();
                Some(Action::Open(next))
            }
            KeyP if self.page == Page::Home => Some(Action::Open(Page::Maps)),
            KeyF if self.directory_page() => Some(Action::Favorite(self.selected)),
            KeyC if self.page == Page::Home => Some(Action::Open(Page::Connect)),
            KeyS if self.page == Page::Home => Some(Action::Open(Page::Settings)),
            KeyQ if self.page == Page::Home => Some(Action::Quit),
            KeyB if self.page == Page::Settings => Some(Action::Open(Page::Binds)),
            F5 if self.directory_page() || matches!(self.page, Page::Maps | Page::Connect) => {
                Some(Action::Refresh)
            }
            ArrowRight | ArrowLeft if self.page == Page::Maps => {
                let next = match (self.filter, k == ArrowRight) {
                    (None, true) | (Some(Mode::Bhop), false) => Some(Mode::Surf),
                    (Some(Mode::Surf), true) | (None, false) => Some(Mode::Bhop),
                    _ => None,
                };
                Some(Action::Filter(next))
            }
            ArrowRight | ArrowLeft if self.directory_page() => {
                let idx = (self.directory as usize + if k == ArrowRight { 1 } else { 2 }) % 3;
                Some(Action::Directory(
                    [Directory::Hubs, Directory::Favorites, Directory::Recent][idx],
                ))
            }
            Insert | KeyA if self.page == Page::Favorites => Some(Action::Add),
            Delete | KeyF if self.page == Page::Favorites => Some(Action::Favorite(self.selected)),
            KeyF if self.page == Page::Connect && ctrl => Some(Action::ToggleFavorite),
            _ => {
                if !ctrl && let Some(s) = text {
                    self.insert(s);
                }
                None
            }
        };
        a.map_or(Intent::None, |a| self.action(a))
    }
}
