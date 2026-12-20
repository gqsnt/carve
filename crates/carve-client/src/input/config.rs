use super::{Action, Bindings, Key};
use anyhow::{Context, Result, ensure};
use carve_sim::buttons::*;
use std::collections::BTreeMap;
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
    if value.contains(';')
        || value.chars().any(char::is_control)
        || value.len() > carve_net::TEXT - 1
    {
        return None;
    }
    let s = value.trim().to_ascii_lowercase();
    if let Some(tool) = carve_sim::Equip::parse(&s) {
        return Some(Action::Select(tool));
    }
    let flag = match s.as_str() {
        "+attack" => ATTACK,
        "+left" => TURN_LEFT,
        "+right" => TURN_RIGHT,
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
        "hudview" | "watchview" => return Some(Action::WatchView),
        "hudstudio" => return Some(Action::Studio),
        _ => {
            let plugin = s
                .strip_prefix("say ")
                .unwrap_or(&s)
                .trim_start_matches(['!', '/']);
            let plugin = plugin.strip_prefix("sm_").unwrap_or(plugin);
            // Upgrade old profiles and CFG imports without reviving retired
            // commands in chat. Only rewrite the complete, argument-free bind.
            let plugin = match plugin {
                "pb" => "pr",
                "rival" => "ghost next",
                other => other,
            };
            let name = plugin.split_ascii_whitespace().next()?;
            if name != "ssj" && !carve_plugins::bindable(name) {
                return None;
            }
            return Some(Action::Command(format!("!{plugin}")));
        }
    };
    Some(Action::Hold(flag))
}

impl Action {
    pub(super) fn name(&self) -> &str {
        match self {
            Self::Hold(TURN_LEFT) => "+left",
            Self::Hold(TURN_RIGHT) => "+right",
            Self::Hold(FORWARD) => "+forward",
            Self::Hold(BACK) => "+back",
            Self::Hold(LEFT) => "+moveleft",
            Self::Hold(RIGHT) => "+moveright",
            Self::Hold(JUMP) => "+jump",
            Self::Hold(DUCK) => "+duck",
            Self::Select(tool) => tool.bind(),
            Self::Hold(ATTACK) => "+attack",
            Self::Hold(USE) => "+use",
            Self::Hold(SPEED) => "+speed",
            Self::Hold(_) => "",
            Self::Chat => "messagemode",
            Self::Console => "toggleconsole",
            Self::Scores => "+showscores",
            Self::Pause => "pause",
            Self::WatchView => "hudview",
            Self::Studio => "hudstudio",
            Self::Command(cmd) => cmd,
        }
    }
}

impl Bindings {
    pub fn diff(&self, before: &Self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        for (setting, a, b) in [
            ("sensitivity", before.sensitivity, self.sensitivity),
            ("m_yaw", before.yaw, self.yaw),
            ("m_pitch", before.pitch, self.pitch),
            ("cl_yawspeed", before.cl_yawspeed, self.cl_yawspeed),
        ] {
            if a != b {
                let _ = writeln!(out, "  {setting}  {a} -> {b}");
            }
        }
        let a = before.pairs();
        let b = self.pairs();
        let keys = a
            .keys()
            .chain(b.keys())
            .collect::<std::collections::BTreeSet<_>>();
        for key in keys {
            if a.get(key) != b.get(key) {
                let name = |s: Option<&String>| s.cloned().unwrap_or_else(|| "unbound".into());
                let _ = writeln!(out, "  {key}  {} -> {}", name(a.get(key)), name(b.get(key)));
            }
        }
        if out.is_empty() {
            out.push_str("  No binding or mouse changes.\n");
        }
        out
    }
    pub fn pairs(&self) -> BTreeMap<String, String> {
        self.entries
            .iter()
            .filter_map(|e| Some((e.key.token()?, e.action.name().into())))
            .collect()
    }
    pub fn set_pairs(&mut self, table: &BTreeMap<String, String>) -> Result<()> {
        ensure!(table.len() <= 256, "too many key bindings");
        let mut next = Self::default();
        next.entries.clear();
        for (name, cmd) in table {
            let key = Key::parse(name).with_context(|| format!("unknown key {name}"))?;
            ensure!(
                !next.entries.iter().any(|e| e.key == key),
                "duplicate key {name}"
            );
            let a = action(cmd).with_context(|| format!("invalid bind for {name}"))?;
            next.set(key, a);
        }
        self.entries = next.entries;
        Ok(())
    }

    pub fn action(&self, key: Key) -> Option<&str> {
        self.entries
            .iter()
            .find(|e| e.key == key)
            .map(|e| e.action.name())
    }

    pub fn rebind(&mut self, old: Option<Key>, new: Option<Key>, cmd: &str) -> Result<()> {
        let a = action(cmd).context("unknown binding")?;
        if let Some(new) = new {
            ensure!(new.token().is_some(), "unsupported key");
            self.set(new, a);
        }
        if old != new {
            self.entries.retain(|e| Some(e.key) != old);
        }
        Ok(())
    }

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
                "cl_yawspeed" => {
                    if let Some(v) = number().filter(|v| v.abs() <= 100_000.) {
                        self.cl_yawspeed = v;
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

#[test]
fn accepts_registered_player_aliases_and_numbered_routes_only() {
    for s in [
        "sm_sw",
        "!s3",
        "say !b19",
        "sm_rockthevote",
        "sm_spectate",
        "!style lg",
    ] {
        assert!(matches!(action(s), Some(Action::Command(_))), "{s}");
    }
    for s in [
        "sm_s3x",
        "sm_b1; quit",
        "sm_é",
        "!zone start",
        "changelevel test",
        "sm_sav",
    ] {
        assert!(action(s).is_none(), "{s}");
    }
}
