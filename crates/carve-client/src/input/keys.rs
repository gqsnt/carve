use KeyCode::*;
use winit::{event::MouseButton, keyboard::KeyCode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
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

impl Key {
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
        let Key::Code(k) = self else {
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
