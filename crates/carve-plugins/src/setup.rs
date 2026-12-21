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
}

impl Features {
    pub const ALL: Self = Self {
        practice: true,
        zones: true,
        replays: true,
        mapvote: true,
    };
    pub const NONE: Self = Self {
        practice: false,
        zones: false,
        replays: false,
        mapvote: false,
    };

    pub fn from_names<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<Self> {
        let mut enabled = Self::NONE;
        for name in names {
            let item = match name {
                "practice" => &mut enabled.practice,
                "zones" => &mut enabled.zones,
                "replays" => &mut enabled.replays,
                "mapvote" => &mut enabled.mapvote,
                _ => bail!("unknown plugin '{name}'"),
            };
            ensure!(!*item, "duplicate plugin '{name}'");
            *item = true;
        }
        Ok(enabled)
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Extensions {
    pub runner: Vec<String>,
    pub world: Vec<String>,
}

#[cfg(not(feature = "experimental-extensions"))]
impl Extensions {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.runner.is_empty() && self.world.is_empty(),
            "enable experimental-extensions to load optional hosts"
        );
        Ok(())
    }
}

#[cfg(feature = "experimental-extensions")]
impl Runner {
    pub fn extension_dispatch_count(&self) -> u64 {
        self.feedback.extension_dispatch_count()
    }
    pub fn widget_epoch(&self) -> u32 {
        self.feedback.widget_epoch()
    }
    pub fn widgets(&self) -> &carve_ext_abi::Definitions {
        self.feedback.widgets()
    }
    pub fn widget_values(&self) -> carve_ext_abi::Values {
        self.feedback.widget_values()
    }
}

#[cfg(not(feature = "experimental-extensions"))]
impl Runner {
    pub fn extension_dispatch_count(&self) -> u64 {
        0
    }
    pub fn widget_epoch(&self) -> u32 {
        0
    }
}

#[derive(Clone, Debug)]
pub struct Setup {
    pub mode: Mode,
    pub features: Features,
    pub extensions: Extensions,
    /// Map stems in rotation order. Only the server core holds file paths.
    pub rotation: Arc<[String]>,
}

impl Setup {
    pub fn for_map(name: &str) -> Self {
        Self {
            mode: Mode::for_map(name),
            features: Features::ALL,
            extensions: Extensions::default(),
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
    pub tone: Tone,
    pub topic: Topic,
    pub except: Option<PlayerId>,
    pub text: ArrayString<NOTICE_BYTES>,
}

impl Announcement {
    pub(super) fn new(
        topic: Topic,
        tone: Tone,
        except: Option<PlayerId>,
        message: fmt::Arguments<'_>,
    ) -> Self {
        let mut note = PluginNotice::default();
        let _ = note.write_fmt(message);
        Self {
            topic,
            tone,
            except,
            text: note.text,
        }
    }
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
        tone: Tone,
        except: Option<PlayerId>,
        message: fmt::Arguments<'_>,
    ) {
        self.shared.announcement = Some(Announcement::new(topic, tone, except, message));
    }
}

/// Default for network sessions without a Hub override.
pub const NETWORK_STYLES: [carve_sim::Style; 2] =
    [carve_sim::Style::Normal, carve_sim::Style::Scroll];
impl crate::ProofPolicy {
    pub fn standard(signed: bool, ghost: bool) -> Self {
        Self {
            require_cin: true,
            require_ghost: ghost,
            wr: if signed {
                crate::WrVerification::Verify
            } else {
                crate::WrVerification::Local
            },
        }
    }
}
