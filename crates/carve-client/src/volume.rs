//! Percent values are part of the portable profile even on silent builds.
use serde::{Deserialize, Serialize};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MovementPreset {
    #[default]
    Subtle,
    Classic,
    Minimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Volume {
    pub archive_cues: bool,
    pub teleport_sound: bool,
    pub movement_preset: MovementPreset,
    pub master: u8,
    pub movement: u8,
    pub timer: u8,
    pub weapons: u8,
    #[serde(alias = "music")]
    pub ambient: u8,
    pub ui: u8,
    pub wind: u8,
    pub peers: u8,
    pub mute_mask: u8,
    /// Preserve a manually tuned legacy step level as a relative trim
    /// inside Movement. New profiles need only a single movement level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub footsteps: Option<u8>,
}
impl Default for Volume {
    fn default() -> Self {
        Self {
            archive_cues: true,
            teleport_sound: false,
            movement_preset: MovementPreset::Subtle,
            master: 65,
            movement: 48,
            timer: 60,
            weapons: 40,
            ambient: 25,
            ui: 35,
            wind: 0,
            peers: 0,
            mute_mask: 0,
            footsteps: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Channel {
    Master,
    Movement,
    Timer,
    Weapons,
    Ambient,
    Ui,
    Wind,
    Peers,
}
impl Channel {
    pub const ALL: [Self; 8] = [
        Self::Master,
        Self::Movement,
        Self::Timer,
        Self::Weapons,
        Self::Ambient,
        Self::Ui,
        Self::Wind,
        Self::Peers,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Master => "Master volume",
            Self::Movement => "Movement",
            Self::Timer => "Timer chimes",
            Self::Weapons => "Weapons",
            Self::Ambient => "Map ambience",
            Self::Ui => "Interface",
            Self::Wind => "Wind",
            Self::Peers => "Other runners",
        }
    }
    pub fn slider(self, v: &mut Volume) -> &mut u8 {
        match self {
            Self::Master => &mut v.master,
            Self::Movement => &mut v.movement,
            Self::Timer => &mut v.timer,
            Self::Weapons => &mut v.weapons,
            Self::Ambient => &mut v.ambient,
            Self::Ui => &mut v.ui,
            Self::Wind => &mut v.wind,
            Self::Peers => &mut v.peers,
        }
    }
    pub fn percent(self, mut v: Volume) -> u8 {
        *self.slider(&mut v)
    }
    pub fn muted(self, v: Volume) -> bool {
        v.mute_mask & (1 << self as u8) != 0
    }
    pub fn toggle(self, v: &mut Volume) {
        v.mute_mask ^= 1 << self as u8;
    }
}
impl Volume {
    pub fn valid(self) -> bool {
        self.footsteps.is_none_or(|v| v <= 100)
            && Channel::ALL.iter().all(|c| c.percent(self) <= 100)
    }
}
