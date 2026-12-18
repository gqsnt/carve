use KeyCode::*;
use winit::{event::MouseButton, keyboard::KeyCode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Code(KeyCode),
    Mouse(MouseButton),
    WheelUp,
    WheelDown,
}
const LETTERS: [KeyCode; 26] = [
    KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO, KeyP,
    KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
];
const NUMBERS: [KeyCode; 10] = [
    Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
];
const FUNCTION: [KeyCode; 12] = [F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12];
const NAMED: &[(&str, KeyCode)] = &[
    ("space", Space),
    ("intlbackslash", IntlBackslash),
    ("intlro", IntlRo),
    ("intlyen", IntlYen),
    ("contextmenu", ContextMenu),
    ("superleft", SuperLeft),
    ("superright", SuperRight),
    ("convert", Convert),
    ("kanamode", KanaMode),
    ("lang1", Lang1),
    ("lang2", Lang2),
    ("lang3", Lang3),
    ("lang4", Lang4),
    ("lang5", Lang5),
    ("nonconvert", NonConvert),
    ("help", Help),
    ("numlock", NumLock),
    ("numpadbackspace", NumpadBackspace),
    ("numpadclear", NumpadClear),
    ("numpadclearentry", NumpadClearEntry),
    ("numpadcomma", NumpadComma),
    ("numpadequal", NumpadEqual),
    ("numpadhash", NumpadHash),
    ("numpadmemoryadd", NumpadMemoryAdd),
    ("numpadmemoryclear", NumpadMemoryClear),
    ("numpadmemoryrecall", NumpadMemoryRecall),
    ("numpadmemorystore", NumpadMemoryStore),
    ("numpadmemorysubtract", NumpadMemorySubtract),
    ("numpadparenleft", NumpadParenLeft),
    ("numpadparenright", NumpadParenRight),
    ("numpadstar", NumpadStar),
    ("escape", Escape),
    ("fn", Fn),
    ("fnlock", FnLock),
    ("printscreen", PrintScreen),
    ("scrolllock", ScrollLock),
    ("browserback", BrowserBack),
    ("browserfavorites", BrowserFavorites),
    ("browserforward", BrowserForward),
    ("browserhome", BrowserHome),
    ("browserrefresh", BrowserRefresh),
    ("browsersearch", BrowserSearch),
    ("browserstop", BrowserStop),
    ("eject", Eject),
    ("launchapp1", LaunchApp1),
    ("launchapp2", LaunchApp2),
    ("launchmail", LaunchMail),
    ("mediaplaypause", MediaPlayPause),
    ("mediaselect", MediaSelect),
    ("mediastop", MediaStop),
    ("mediatracknext", MediaTrackNext),
    ("mediatrackprevious", MediaTrackPrevious),
    ("power", Power),
    ("sleep", Sleep),
    ("audiovolumedown", AudioVolumeDown),
    ("audiovolumemute", AudioVolumeMute),
    ("audiovolumeup", AudioVolumeUp),
    ("wakeup", WakeUp),
    ("meta", Meta),
    ("hyper", Hyper),
    ("turbo", Turbo),
    ("abort", Abort),
    ("resume", Resume),
    ("suspend", Suspend),
    ("again", Again),
    ("cut", Cut),
    ("find", Find),
    ("open", Open),
    ("paste", Paste),
    ("props", Props),
    ("select", Select),
    ("undo", Undo),
    ("hiragana", Hiragana),
    ("katakana", Katakana),
    ("f13", F13),
    ("f14", F14),
    ("f15", F15),
    ("f16", F16),
    ("f17", F17),
    ("f18", F18),
    ("f19", F19),
    ("f20", F20),
    ("f21", F21),
    ("f22", F22),
    ("f23", F23),
    ("f24", F24),
    ("f25", F25),
    ("f26", F26),
    ("f27", F27),
    ("f28", F28),
    ("f29", F29),
    ("f30", F30),
    ("f31", F31),
    ("f32", F32),
    ("f33", F33),
    ("f34", F34),
    ("f35", F35),
    ("ctrl", ControlLeft),
    ("rctrl", ControlRight),
    ("shift", ShiftLeft),
    ("rshift", ShiftRight),
    ("alt", AltLeft),
    ("ralt", AltRight),
    ("capslock", CapsLock),
    ("tab", Tab),
    ("enter", Enter),
    ("backspace", Backspace),
    ("pause", Pause),
    ("uparrow", ArrowUp),
    ("downarrow", ArrowDown),
    ("leftarrow", ArrowLeft),
    ("rightarrow", ArrowRight),
    ("ins", Insert),
    ("del", Delete),
    ("home", Home),
    ("end", End),
    ("pgup", PageUp),
    ("pgdn", PageDown),
    ("`", Backquote),
    ("-", Minus),
    ("=", Equal),
    ("[", BracketLeft),
    ("]", BracketRight),
    ("\\", Backslash),
    ("semicolon", Semicolon),
    ("'", Quote),
    (",", Comma),
    (".", Period),
    ("/", Slash),
    ("kp_ins", Numpad0),
    ("kp_end", Numpad1),
    ("kp_downarrow", Numpad2),
    ("kp_pgdn", Numpad3),
    ("kp_leftarrow", Numpad4),
    ("kp_5", Numpad5),
    ("kp_rightarrow", Numpad6),
    ("kp_home", Numpad7),
    ("kp_uparrow", Numpad8),
    ("kp_pgup", Numpad9),
    ("kp_enter", NumpadEnter),
    ("kp_del", NumpadDecimal),
    ("kp_plus", NumpadAdd),
    ("kp_minus", NumpadSubtract),
    ("kp_slash", NumpadDivide),
    ("kp_multiply", NumpadMultiply),
];
const MOUSE: &[(&str, MouseButton)] = &[
    ("mouse1", MouseButton::Left),
    ("mouse2", MouseButton::Right),
    ("mouse3", MouseButton::Middle),
    ("mouse4", MouseButton::Back),
    ("mouse5", MouseButton::Forward),
];

impl Button {
    pub fn parse(token: &str) -> Option<Self> {
        let name = token.to_ascii_lowercase();
        match name.as_bytes() {
            [b'a'..=b'z'] => {
                return Some(Self::Code(LETTERS[(name.as_bytes()[0] - b'a') as usize]));
            }
            [b'0'..=b'9'] => {
                return Some(Self::Code(NUMBERS[(name.as_bytes()[0] - b'0') as usize]));
            }
            b"mwheelup" => return Some(Self::WheelUp),
            b"mwheeldown" => return Some(Self::WheelDown),
            _ => {}
        }
        if let Some(i) = name
            .strip_prefix('f')
            .and_then(|d| d.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
        {
            return FUNCTION.get(i).copied().map(Self::Code);
        }
        if let Some((_, key)) = MOUSE.iter().find(|(k, _)| *k == name) {
            return Some(Self::Mouse(*key));
        }
        NAMED
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, code)| Self::Code(*code))
    }
    /// Round-tripping config name, independent of abbreviated keycaps.
    pub fn token(self) -> Option<String> {
        match self {
            Self::WheelUp => Some("mwheelup".into()),
            Self::WheelDown => Some("mwheeldown".into()),
            Self::Mouse(button) => MOUSE
                .iter()
                .find(|(_, b)| *b == button)
                .map(|(s, _)| (*s).to_owned()),
            Self::Code(k)
                if LETTERS.contains(&k) || NUMBERS.contains(&k) || FUNCTION.contains(&k) =>
            {
                Some(self.label().to_ascii_lowercase())
            }
            Self::Code(k) => NAMED
                .iter()
                .find(|(_, key)| *key == k)
                .map(|(s, _)| (*s).to_owned()),
        }
    }

    pub fn label(self) -> String {
        let Self::Code(k) = self else {
            return match self {
                Self::WheelUp => "WH+".into(),
                Self::WheelDown => "WH-".into(),
                _ => MOUSE
                    .iter()
                    .position(|&(_, key)| self == Self::Mouse(key))
                    .map_or_else(|| "M".into(), |n| format!("M{}", n + 1)),
            };
        };
        if let Some(n) = LETTERS.iter().position(|&code| code == k) {
            return char::from(b'A' + n as u8).to_string();
        }
        if let Some(n) = NUMBERS.iter().position(|&code| code == k) {
            return n.to_string();
        }
        if let Some(n) = FUNCTION.iter().position(|&code| code == k) {
            return format!("F{}", n + 1);
        }
        NAMED.iter().find(|(_, code)| *code == k).map_or_else(
            || "?".into(),
            |(name, _)| name.trim_end_matches("arrow").to_ascii_uppercase(),
        )
    }
}

/// Modifiers belong to the press. A release always matches its physical
/// button, even if the modifier was released first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub button: Button,
    mods: u8,
}

impl Key {
    pub const WHEEL_UP: Self = Self {
        button: Button::WheelUp,
        mods: 0,
    };
    pub const WHEEL_DOWN: Self = Self {
        button: Button::WheelDown,
        mods: 0,
    };
    pub fn code(code: KeyCode) -> Self {
        Self {
            button: Button::Code(code),
            mods: 0,
        }
    }
    pub fn mouse(button: MouseButton) -> Self {
        Self {
            button: Button::Mouse(button),
            mods: 0,
        }
    }
    pub fn chord(self, mods: u8) -> Self {
        Self {
            mods: mods & 15,
            ..self
        }
    }
    pub(super) fn without_shift(self) -> Self {
        self.chord(self.mods & !2)
    }

    pub fn modifier(self) -> u8 {
        match self.button {
            Button::Code(ControlLeft | ControlRight) => 1,
            Button::Code(ShiftLeft | ShiftRight) => 2,
            Button::Code(AltLeft | AltRight) => 4,
            Button::Code(SuperLeft | SuperRight) => 8,
            _ => 0,
        }
    }
    const MODS: [&'static str; 4] = ["ctrl", "shift", "alt", "super"];
    pub fn parse(token: &str) -> Option<Self> {
        let mut parts = token.rsplit('+');
        let button = Button::parse(parts.next()?)?;
        let mut mods = 0;
        for m in parts {
            let bit = 1 << Self::MODS.iter().position(|v| v.eq_ignore_ascii_case(m))?;
            if mods & bit != 0 {
                return None;
            }
            mods |= bit;
        }
        let key = Self { button, mods };
        (key.modifier() & mods == 0).then_some(key)
    }
    fn prefix(self) -> String {
        let mut s = String::new();
        for (i, word) in Self::MODS.iter().enumerate() {
            if self.mods & (1 << i) != 0 {
                s.push_str(word);
                s.push('+');
            }
        }
        s
    }
    pub fn token(self) -> Option<String> {
        Some(self.prefix() + &self.button.token()?)
    }
    pub fn label(self) -> String {
        self.prefix().to_ascii_uppercase() + &self.button.label()
    }
}
