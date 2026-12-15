use super::{Action, Bindings, Key};
use anyhow::{Result, ensure};
use carve_sim::buttons::*;
use std::{fs::File, io::Read, path::Path};

#[derive(Debug, Default, Clone, Copy)]
pub struct Imported {
    pub binds: u32,
    pub ignored_binds: u32,
    pub settings: u32,
    pub ignored_lines: u32,
}

fn token(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if let Some(v) = s.strip_prefix('"') {
        return v.split_once('"');
    }
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    (end != 0).then(|| s.split_at(end))
}

fn action(value: &str) -> Option<Action> {
    let s = value.to_ascii_lowercase();
    let flag = match s.as_str() {
        "+forward" => FORWARD,
        "+back" => BACK,
        "+moveleft" => LEFT,
        "+moveright" => RIGHT,
        "+jump" => JUMP,
        "+duck" => DUCK,
        "+use" => USE,
        "+speed" | "+walk" => SPEED,
        "+showscores" => return Some(Action::Scores),
        "messagemode" | "messagemode2" => return Some(Action::Chat),
        "toggleconsole" => return Some(Action::Console),
        "pause" => return Some(Action::Pause),
        _ => {
            let plugin = s
                .strip_prefix("say ")
                .unwrap_or(&s)
                .trim_start_matches(['!', '/']);
            let plugin = plugin.strip_prefix("sm_").unwrap_or(plugin);
            let name = plugin.split_ascii_whitespace().next()?;
            if !matches!(
                name,
                "r" | "restart"
                    | "m"
                    | "main"
                    | "b"
                    | "bonus"
                    | "s"
                    | "stage"
                    | "end"
                    | "practice"
                    | "p"
                    | "noclip"
                    | "n"
                    | "save"
                    | "saveloc"
                    | "tele"
                    | "teleprev"
                    | "telenext"
                    | "next"
                    | "prev"
                    | "clearsaves"
                    | "wr"
                    | "pb"
                    | "pr"
                    | "ghost"
                    | "bot"
                    | "mapsleft"
                    | "style"
                    | "styles"
                    | "help"
                    | "commands"
            ) {
                return None;
            }
            return Some(Action::Command(format!("!{plugin}")));
        }
    };
    Some(Action::Hold(flag))
}

impl Bindings {
    /// Interpret a small data format. No includes, aliases, command chains
    /// or filesystem actions. Unsupported duplicate binds leave the last
    /// recognized assignment intact.
    pub fn read(&mut self, path: &Path) -> Result<Imported> {
        let mut bytes = vec![];
        File::open(path)?.take(262145).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 262144, "input cfg larger than 256 KiB");
        self.import(&String::from_utf8_lossy(&bytes))
    }
    pub fn import(&mut self, text: &str) -> Result<Imported> {
        ensure!(text.len() <= 262144, "cfg size");
        let mut report = Imported::default();
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.split("//").next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.contains(';')
                || line.len() > 1024
                || line.chars().any(|c| c.is_control() && c != '\t')
            {
                report.ignored_lines += 1;
                continue;
            }
            let Some((op, rest)) = token(line) else {
                report.ignored_lines += 1;
                continue;
            };
            let rest = rest.trim();
            let value = || token(rest).and_then(|(v, t)| t.trim().is_empty().then_some(v));
            let number = || value()?.parse::<f32>().ok().filter(|v| v.is_finite());
            match op.to_ascii_lowercase().as_str() {
                "bind" => {
                    let pair = token(rest).and_then(|(k, s)| {
                        let key = Key::parse(k)?;
                        let s = s.trim();
                        let name = if s.starts_with('"') {
                            let (v, t) = token(s)?;
                            if !t.trim().is_empty() {
                                return None;
                            }
                            v
                        } else {
                            s
                        };
                        Some((key, action(name)?))
                    });
                    if let Some((key, a)) = pair {
                        self.set(key, a);
                        report.binds += 1;
                    } else {
                        report.ignored_binds += 1;
                    }
                }
                "unbind" => {
                    if let Some(k) = value().and_then(Key::parse) {
                        self.entries.retain(|e| e.key != k);
                    }
                }
                "unbindall" if rest.is_empty() => self.entries.clear(),
                "sensitivity" => {
                    if let Some(v) = number().filter(|v| (0.001..=100.).contains(v)) {
                        self.sensitivity = v;
                        report.settings += 1;
                    } else {
                        report.ignored_lines += 1;
                    }
                }
                "m_yaw" | "m_pitch" => {
                    if let Some(v) = number().filter(|v| (0.00001..=1.).contains(&v.abs())) {
                        if op.eq_ignore_ascii_case("m_yaw") {
                            self.yaw = v;
                        } else {
                            self.pitch = v;
                        }
                        report.settings += 1;
                    } else {
                        report.ignored_lines += 1;
                    }
                }
                _ => report.ignored_lines += 1,
            }
        }
        Ok(report)
    }
}
