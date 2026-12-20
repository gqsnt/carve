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
