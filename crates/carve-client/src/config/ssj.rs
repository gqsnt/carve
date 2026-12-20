use serde::{Deserialize, Serialize};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Trigger {
    #[default]
    Off,
    Every,
    Jump,
}

/// Client-only chat reporting. The server sees a single opt-in bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ssj {
    pub trigger: Trigger,
    pub jump: u8,
    pub speed: bool,
    pub gain: bool,
    pub sync: bool,
    pub eff: bool,
    pub strafes: bool,
    pub height: bool,
    pub ticks: bool,
}

impl Default for Ssj {
    fn default() -> Self {
        Self {
            trigger: Trigger::Off,
            jump: 6,
            speed: true,
            gain: true,
            sync: true,
            eff: true,
            strafes: false,
            height: false,
            ticks: false,
        }
    }
}

impl Ssj {
    pub(super) fn is_default(&self) -> bool {
        *self == Self::default()
    }
    pub fn enabled(self) -> bool {
        self.trigger != Trigger::Off
            && (self.speed
                || self.gain
                || self.sync
                || self.eff
                || self.strafes
                || self.height
                || self.ticks)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SsjCommand {
    Open,
    Off,
    Every,
    Jump(u8),
    Usage,
}

impl SsjCommand {
    /// Consume the namespace locally even for malformed arguments.
    pub fn parse(line: &str) -> Option<Self> {
        let line = line.trim();
        let line = line.strip_prefix("say ").map_or(line, str::trim_start);
        let value = line.strip_prefix(['!', '/'])?;
        let (head, args) = value.split_at_checked(3)?;
        if !head.eq_ignore_ascii_case("ssj") {
            return None;
        }
        Some(if args.is_empty() {
            Self::Open
        } else if !args.starts_with(char::is_whitespace) {
            Self::Usage
        } else if args.trim().eq_ignore_ascii_case("off") {
            Self::Off
        } else if args.trim().eq_ignore_ascii_case("every") {
            Self::Every
        } else if args.trim().bytes().all(|c| c.is_ascii_digit())
            && let Ok(n @ 1..=20) = args.trim().parse::<u8>()
        {
            Self::Jump(n)
        } else {
            Self::Usage
        })
    }

    pub fn apply(self, profile: &mut super::Profile) -> anyhow::Result<carve_net::Text> {
        use std::fmt::Write;
        let mut reply = carve_net::Text::new();
        if matches!(self, Self::Usage | Self::Open) {
            reply.push_str("Use !ssj off, !ssj every or !ssj 1–20");
            return Ok(reply);
        }
        profile.update(|p| {
            match self {
                Self::Off => {
                    p.ssj.trigger = Trigger::Off;
                    reply.push_str("SSJ disabled");
                }
                Self::Every => {
                    p.ssj.trigger = Trigger::Every;
                    reply.push_str("SSJ set to Every jump");
                }
                Self::Jump(n) => {
                    p.ssj.trigger = Trigger::Jump;
                    p.ssj.jump = n;
                    write!(reply, "SSJ set to Jump {n}")?;
                }
                _ => {}
            }
            Ok(())
        })?;
        Ok(reply)
    }
}

impl Ssj {
    pub(crate) fn tokens(self) -> [(&'static str, bool); 7] {
        [
            ("Speed", self.speed),
            ("Gain", self.gain),
            ("Sync", self.sync),
            ("Eff", self.eff),
            ("Strafes", self.strafes),
            ("Height", self.height),
            ("Ticks", self.ticks),
        ]
    }
    pub(crate) fn toggle(&mut self, i: usize) {
        if let Some(token) = [
            &mut self.speed,
            &mut self.gain,
            &mut self.sync,
            &mut self.eff,
            &mut self.strafes,
            &mut self.height,
            &mut self.ticks,
        ]
        .get_mut(i)
        {
            **token ^= true;
        }
    }
}

#[test]
fn ssj_is_sparse_strict_and_independent_of_retired_hud_options() -> anyhow::Result<()> {
    use super::{ClientConfig, Profile};
    let root = crate::test_level::directory()?;
    let path = root.join("profile.toml");
    let raw = "# keep this\n[hud.ssj]\nrows = 2\n";
    std::fs::write(&path, raw)?;
    let mut profile = Profile::load(Some(path.clone()), true)?;
    assert_eq!(profile.data.ssj, Ssj::default());
    assert_eq!(std::fs::read_to_string(&path)?, raw);
    assert!(!toml::to_string(&profile.data)?.contains("ssj"));
    let cfg = Ssj {
        trigger: Trigger::Jump,
        jump: 20,
        eff: false,
        strafes: true,
        ..Default::default()
    };
    profile.update(|p| {
        p.ssj = cfg;
        Ok(())
    })?;
    assert_eq!(Profile::load(Some(path.clone()), true)?.data.ssj, cfg);
    assert!(std::fs::read_to_string(&path)?.contains("[ssj]"));
    for n in [0, 21] {
        assert!(
            profile
                .update(|p| {
                    p.ssj.jump = n;
                    Ok(())
                })
                .is_err()
        );
    }
    assert!(toml::from_str::<ClientConfig>("[ssj]\nunknown=true").is_err());
    profile.update(|p| {
        p.ssj = Ssj::default();
        Ok(())
    })?;
    let text = std::fs::read_to_string(path)?;
    assert!(text.contains("# keep this") && !text.contains("[ssj]"));
    std::fs::remove_dir_all(root)?;
    Ok(())
}
