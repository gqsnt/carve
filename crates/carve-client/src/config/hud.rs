//! Sparse, independent Play and Watch profiles. The legacy preset name
//! survives a profile round trip but never overrides an explicit choice.
use super::*;
use carve_sim::Mode;
use serde::{Deserializer, Serializer};

use crate::interface::telemetry::HUD_CADENCE_MS;

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    #[default]
    Flow,
    Standard,
    Telemetry,
}
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Palette {
    #[default]
    Default,
    Cvd,
}
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum SafeZone {
    #[default]
    #[serde(rename = "16:9")]
    Wide,
    #[serde(rename = "full")]
    Full,
}
impl SafeZone {
    pub fn width(self, [w, h]: [f32; 2]) -> f32 {
        if self == Self::Full {
            w
        } else {
            w.min(h * 16. / 9.)
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct HudOptions {
    pub enabled: bool,
    pub stats: bool,
    pub zones: bool,
    pub crosshair: bool,
    pub reticle: Reticle,
    pub chat_height: Height,
    pub console_height: Height,
    pub calm_chat: bool,
    pub calm_commands: bool,
    pub preset: Preset,
    pub palette: Palette,
    pub safe_zone: SafeZone,
    // A profile may contain either historical spelling. No mutable cadence
    // enters runtime configuration. New files report the telemetry clock.
    #[serde(
        alias = "timer_step_ms",
        deserialize_with = "read_cadence",
        serialize_with = "write_cadence"
    )]
    cadence_ms: FixedCadence,
    pub accel: [f32; 3],
    pub vz_dir_color: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct FixedCadence;

fn write_cadence<S: Serializer>(_: &FixedCadence, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_u16(HUD_CADENCE_MS)
}
fn read_cadence<'de, D: Deserializer<'de>>(d: D) -> Result<FixedCadence, D::Error> {
    // Older profiles only quantized the timer. Read every supported
    // value but keep its digits on the same clock as the other lanes.
    match u16::deserialize(d)? {
        10 | 50 | 100 => Ok(FixedCadence),
        _ => Err(serde::de::Error::custom("invalid HUD cadence")),
    }
}

impl Default for HudOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            stats: false,
            zones: false,
            crosshair: true,
            reticle: Reticle::default(),
            chat_height: Height::Normal,
            console_height: Height::Normal,
            calm_chat: true,
            calm_commands: true,
            preset: Preset::Flow,
            palette: Palette::Default,
            safe_zone: SafeZone::Wide,
            cadence_ms: FixedCadence,
            accel: [8., 3., 30.],
            vz_dir_color: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ModeHud {
    pub layout: crate::interface::studio::Layout,
    pub show_sync: bool,
    pub show_actions: bool,
    pub show_turn: bool,
    pub show_stage: bool,
    pub show_jumps: bool,
    pub show_widgets: bool,
    pub speed_delta_color: bool,
    pub show_weapon: bool,
    pub show_speed: bool,
    pub show_vz: bool,
    pub show_timer: bool,
    pub show_split: bool,
    pub show_context: bool,
    pub show_state: bool,
    pub show_chat: bool,
    pub compact_progress: bool,
    pub scale: f32,
}
impl Default for ModeHud {
    fn default() -> Self {
        Self::normal(Mode::Surf, false)
    }
}
impl ModeHud {
    pub fn normal(mode: Mode, watching: bool) -> Self {
        Self {
            layout: Default::default(),
            show_sync: watching && mode == Mode::Bhop,
            show_actions: false,
            show_turn: false,
            show_stage: watching,
            show_jumps: false,
            show_widgets: !watching,
            speed_delta_color: !watching,
            show_weapon: !watching,
            show_speed: true,
            show_vz: false,
            show_timer: true,
            show_split: true,
            show_context: watching,
            show_state: true,
            show_chat: true,
            compact_progress: false,
            scale: 1.,
        }
    }

    /// Layer the extra instruments over the current draft. In particular
    /// retain opt-ins, hidden fields, positions and scale across a view cycle.
    pub fn full(self, mode: Mode, watching: bool) -> Self {
        Self {
            show_vz: true,
            show_actions: true,
            show_turn: true,
            compact_progress: !watching || self.compact_progress,
            show_sync: mode == Mode::Bhop || self.show_sync,
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudSettings {
    pub options: HudOptions,
    pub surf: ModeHud,
    pub bhop: ModeHud,
    pub spectate_surf: ModeHud,
    pub spectate_bhop: ModeHud,
}
impl Default for HudSettings {
    fn default() -> Self {
        Self::preset(Preset::Flow)
    }
}
impl HudSettings {
    pub fn preset(preset: Preset) -> Self {
        Self {
            options: HudOptions {
                preset,
                ..Default::default()
            },
            surf: ModeHud::normal(Mode::Surf, false),
            bhop: ModeHud::normal(Mode::Bhop, false),
            spectate_surf: ModeHud::normal(Mode::Surf, true),
            spectate_bhop: ModeHud::normal(Mode::Bhop, true),
        }
    }
    pub fn mode(&self, mode: Mode) -> ModeHud {
        match mode {
            Mode::Surf => self.surf,
            Mode::Bhop => self.bhop,
        }
    }
    pub fn watch(&self, mode: Mode) -> ModeHud {
        match mode {
            Mode::Surf => self.spectate_surf,
            Mode::Bhop => self.spectate_bhop,
        }
    }
    pub(super) fn validate(&self) -> Result<()> {
        for m in [self.surf, self.bhop, self.spectate_surf, self.spectate_bhop] {
            ensure!(
                (0.7..=1.5).contains(&m.scale),
                "HUD scale must be 0.7 to 1.5"
            );
            ensure!(m.layout.valid(), "invalid HUD placement");
        }
        let options = self.options;
        ensure!(
            options.reticle.valid(),
            "crosshair dimensions outside range"
        );
        let [enter, exit, full] = options.accel;
        ensure!(
            exit >= 0. && enter > exit && full > enter && full.is_finite(),
            "invalid acceleration bands"
        );
        Ok(())
    }
}
impl<'de> Deserialize<'de> for HudSettings {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        fn remove_obsolete(table: &mut toml::Table, watching: bool) {
            for key in [
                "ssj",
                "ssj_rows",
                "show_keypresses",
                "show_crosshair",
                "show_saves",
                "show_finish",
                "show_standings",
                "show_scrub",
                "show_efficiency",
                "show_ssj",
                "show_strafetrainer",
                "show_group",
            ] {
                table.remove(key);
            }
            if let Some(toml::Value::Table(layout)) = table.get_mut("layout") {
                if watching {
                    layout.remove("sync");
                }
                for key in [
                    "ssj",
                    "trainer",
                    "group",
                    "keys",
                    "stats",
                    "saves",
                    "crosshair",
                    "finish",
                    "standings",
                    "scrub",
                ] {
                    layout.remove(key);
                }
            }
        }
        let mut table = toml::Table::deserialize(d)?;
        remove_obsolete(&mut table, false);
        let surf = table.remove("surf");
        let bhop = table.remove("bhop");
        #[derive(Default, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Watch {
            surf: Option<toml::Value>,
            bhop: Option<toml::Value>,
        }
        let watch: Watch = table
            .remove("watch")
            .map(toml::Value::try_into)
            .transpose()
            .map_err(D::Error::custom)?
            .unwrap_or_default();
        let options: HudOptions = table.try_into().map_err(D::Error::custom)?;
        let resolve = |mode: Mode, watching: bool, overrides: Option<toml::Value>| {
            let defaults = ModeHud::normal(mode, watching);
            let Some(extra) = overrides else {
                return Ok(defaults);
            };
            let mut values = toml::Table::try_from(defaults).map_err(D::Error::custom)?;
            values.extend(
                extra
                    .as_table()
                    .ok_or_else(|| D::Error::custom("expected HUD mode table"))?
                    .clone(),
            );
            remove_obsolete(&mut values, watching);
            values.try_into().map_err(D::Error::custom)
        };
        Ok(Self {
            options,
            surf: resolve(Mode::Surf, false, surf)?,
            bhop: resolve(Mode::Bhop, false, bhop)?,
            spectate_surf: resolve(Mode::Surf, true, watch.surf)?,
            spectate_bhop: resolve(Mode::Bhop, true, watch.bhop)?,
        })
    }
}
impl Serialize for HudSettings {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let mut table = toml::Table::try_from(self.options).map_err(S::Error::custom)?;
        let diff = |current: ModeHud, defaults: ModeHud| -> Result<toml::Table, S::Error> {
            let defaults = toml::Table::try_from(defaults).map_err(S::Error::custom)?;
            let mut fields = toml::Table::try_from(current).map_err(S::Error::custom)?;
            fields.retain(|k, v| defaults.get(k) != Some(v));
            if let Some(toml::Value::Table(layout)) = fields.get_mut("layout") {
                let stock = toml::Value::try_from(crate::interface::studio::Placement::default())
                    .map_err(S::Error::custom)?;
                layout.retain(|_, v| *v != stock);
            }
            Ok(fields)
        };
        let mut watch = toml::Table::new();
        for (name, mode) in [("surf", Mode::Surf), ("bhop", Mode::Bhop)] {
            let play = diff(self.mode(mode), ModeHud::normal(mode, false))?;
            table.insert(name.to_owned(), toml::Value::Table(play));
            let fields = diff(self.watch(mode), ModeHud::normal(mode, true))?;
            if !fields.is_empty() {
                watch.insert(name.to_owned(), toml::Value::Table(fields));
            }
        }
        if !watch.is_empty() {
            table.insert("watch".into(), toml::Value::Table(watch));
        }
        table.serialize(s)
    }
}
