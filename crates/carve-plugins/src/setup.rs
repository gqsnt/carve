//! Compiled-in services are selected once at match creation.
use super::*;
use carve_sim::Mode;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Features {
    pub practice: bool,
    pub zones: bool,
    pub replays: bool,
    pub mapvote: bool,
    pub ssj: bool,
    pub strafetrainer: bool,
    pub anticheat: bool,
}

impl Features {
    pub const ALL: Self = Self {
        practice: true,
        zones: true,
        replays: true,
        mapvote: true,
        ssj: true,
        strafetrainer: true,
        anticheat: true,
    };
    pub const NONE: Self = Self {
        practice: false,
        zones: false,
        replays: false,
        mapvote: false,
        ssj: false,
        strafetrainer: false,
        anticheat: false,
    };

    pub fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<Self> {
        let mut enabled = Self::NONE;
        for name in names {
            let item = match name {
                "practice" => &mut enabled.practice,
                "zones" => &mut enabled.zones,
                "replays" => &mut enabled.replays,
                "mapvote" => &mut enabled.mapvote,
                "ssj" => &mut enabled.ssj,
                "strafetrainer" => &mut enabled.strafetrainer,
                "anticheat" => &mut enabled.anticheat,
                _ => bail!("unknown plugin '{name}'"),
            };
            ensure!(!*item, "duplicate plugin '{name}'");
            *item = true;
        }
        Ok(enabled)
    }
}

#[derive(Clone, Debug)]
pub struct Setup {
    pub mode: Mode,
    pub features: Features,
    /// Map stems in rotation order. Only the server core holds file paths.
    pub rotation: Arc<[String]>,
}

impl Setup {
    pub fn for_map(name: &str) -> Self {
        Self {
            mode: Mode::for_map(name),
            features: Features::ALL,
            rotation: Arc::from([name.to_owned()]),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Topic {
    Records,
    Events,
}

pub struct Announcement {
    pub tone: NoticeTone,
    pub topic: Topic,
    pub except: Option<PlayerId>,
    pub text: ArrayString<NOTICE_BYTES>,
}

impl Services<'_> {
    pub fn setup(&self) -> &Setup {
        &self.shared.setup
    }

    pub fn name(&self) -> &str {
        &self.shared.name
    }

    pub fn announce(
        &mut self,
        topic: Topic,
        tone: NoticeTone,
        except: Option<PlayerId>,
        message: fmt::Arguments<'_>,
    ) {
        let mut note = Notice::default();
        let _ = note.write_fmt(message);
        self.shared.announcement = Some(Announcement {
            topic,
            tone,
            except,
            text: note.text,
        });
    }
}
