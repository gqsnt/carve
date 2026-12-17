//! Percent values are part of the portable profile even on silent builds.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Volume {
    pub archive_cues: bool,
    pub master: u8,
    pub footsteps: u8,
    pub movement: u8,
    pub timer: u8,
    pub music: u8,
    pub wind: u8,
    pub peers: u8,
}
impl Default for Volume {
    fn default() -> Self {
        Self {
            archive_cues: true,
            master: 65,
            footsteps: 46,
            movement: 54,
            timer: 64,
            music: 28,
            wind: 0,
            peers: 0,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Master,
    Footsteps,
    Movement,
    Timer,
    Music,
    Wind,
    Peers,
}
impl Channel {
    pub const ALL: [Self; 7] = [
        Self::Master,
        Self::Footsteps,
        Self::Movement,
        Self::Timer,
        Self::Music,
        Self::Wind,
        Self::Peers,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Master => "Master volume",
            Self::Footsteps => "Footsteps",
            Self::Movement => "Movement sounds",
            Self::Timer => "Timer chimes",
            Self::Music => "Map music",
            Self::Wind => "Wind",
            Self::Peers => "Other runners",
        }
    }
    pub fn slider(self, v: &mut Volume) -> &mut u8 {
        match self {
            Self::Master => &mut v.master,
            Self::Footsteps => &mut v.footsteps,
            Self::Movement => &mut v.movement,
            Self::Timer => &mut v.timer,
            Self::Music => &mut v.music,
            Self::Wind => &mut v.wind,
            Self::Peers => &mut v.peers,
        }
    }
    pub fn percent(self, mut v: Volume) -> u8 {
        *self.slider(&mut v)
    }
}
impl Volume {
    pub fn valid(self) -> bool {
        Channel::ALL.iter().all(|c| c.percent(self) <= 100)
    }
}
