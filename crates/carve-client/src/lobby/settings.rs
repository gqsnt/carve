use super::*;
use crate::config::{Sight, Tint};
use crate::input::Bindings;
use crate::volume::{Channel, MovementPreset};
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Name,
    Sensitivity,
    Yaw,
    Pitch,
    Fov,
    Fps,
    Fullscreen,
    Vsync,
    Textures,
    Exposure,
    Limit,
    Fullbright,
    NoFog,
    SlopeTint,
    SpectateSmooth,
    Hud,
    Crosshair,
    TurnSpeed,
    Invert,
    Palette,
    Safe,
    Size,
    Gap,
    Thickness,
    Opacity,
    Color,
    Outline,
    ChatHeight,
    ConsoleHeight,
    CalmChat,
    CalmCommands,
    Stats,
    Zones,
    Preset,
    Teleport,
    Volume(Channel),
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Game,
    Controls,
    Binds,
    Video,
    Audio,
    Hud,
    Crosshair,
}
impl Section {
    pub const ALL: [Self; 7] = [
        Self::Game,
        Self::Controls,
        Self::Binds,
        Self::Video,
        Self::Audio,
        Self::Hud,
        Self::Crosshair,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Game => "Game",
            Self::Controls => "Controls",
            Self::Binds => "Binds",
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Hud => "HUD",
            Self::Crosshair => "Crosshair",
        }
    }
    pub fn fields(self, o: &Options) -> &'static [Setting] {
        use Setting::*;
        match self {
            Self::Game => &[Name, CalmChat, CalmCommands, ChatHeight, ConsoleHeight],
            Self::Controls => &[Sensitivity, Yaw, Pitch, Invert, TurnSpeed],
            Self::Binds => &[],
            Self::Video => &[
                Fullscreen, Fps, Vsync, Fov, Textures, Exposure, Limit, Fullbright, NoFog,
                SlopeTint,
            ],
            Self::Audio => &[
                Volume(Channel::Master),
                Preset,
                Volume(Channel::Movement),
                Volume(Channel::Timer),
                Volume(Channel::Weapons),
                Volume(Channel::Ambient),
                Volume(Channel::Ui),
                Volume(Channel::Wind),
                Volume(Channel::Peers),
                Teleport,
            ],
            Self::Hud => &[Hud, Palette, Safe, Stats, Zones, SpectateSmooth],
            Self::Crosshair => match o.profile.data.hud.options.reticle.style {
                Sight::Off => &[Crosshair, Color, Opacity, Outline],
                _ if !o.crosshair => &[Crosshair, Color, Opacity, Outline],
                Sight::Dot => &[Crosshair, Size, Color, Opacity, Outline],
                _ => &[Crosshair, Size, Gap, Thickness, Color, Opacity, Outline],
            },
        }
    }
}
impl Setting {
    pub fn group(self) -> &'static str {
        use Setting::*;
        match self {
            Name => "PROFILE",
            CalmChat | CalmCommands | ChatHeight | ConsoleHeight => "CHAT & FOCUS",
            Sensitivity | Yaw | Pitch | Invert => "MOUSE",
            TurnSpeed => "TURNBINDS",
            Fullscreen | Fps | Vsync | Palette | Safe => "DISPLAY",
            Fov => "CAMERA",
            Textures | Exposure | Limit | Fullbright | NoFog | SlopeTint => "RENDERING",
            SpectateSmooth => "WATCH",
            Volume(Channel::Master) | Preset => "MASTER",
            Volume(_) => "MIXER",
            Teleport => "EXTRA",
            Hud => "VIEW",
            Stats | Zones => "OVERLAYS",
            Crosshair => "STYLE",
            Size | Gap | Thickness => "GEOMETRY",
            Color | Opacity | Outline => "APPEARANCE",
        }
    }
    pub fn choices(self) -> &'static [&'static str] {
        use Setting::*;
        match self {
            Hud => &["Full", "Normal", "Clean"],
            Palette => &["Default", "Colorblind"],
            Safe => &["16:9", "Full"],
            ChatHeight | ConsoleHeight => &["Compact", "Normal", "Expanded"],
            Textures => &["Textured", "Shaded"],
            Preset => &["Subtle", "Classic", "Minimal"],
            Crosshair => &["Dot", "Cross", "Both", "Off"],
            Color => &["Mint", "White", "Sky", "Gold", "Coral"],
            _ => &[],
        }
    }
}
impl Setting {
    pub fn label(self) -> &'static str {
        match self {
            Self::Volume(c) => c.label(),
            Self::Preset => "Movement sound",
            Self::Teleport => "Teleport sound",
            Self::Name => "Player name",
            Self::Sensitivity => "Mouse sensitivity",
            Self::TurnSpeed => "Turn speed (cl_yawspeed)",
            Self::Yaw => "Horizontal (m_yaw)",
            Self::Invert => "Invert Y",
            Self::Palette => "Color palette",
            Self::Safe => "Safe zone",
            Self::Size => "Size",
            Self::Gap => "Gap",
            Self::Thickness => "Thickness",
            Self::Opacity => "Opacity",
            Self::Color => "Color",
            Self::Outline => "Outline",
            Self::ChatHeight => "Chat height",
            Self::ConsoleHeight => "Console height",
            Self::CalmChat => "Calm chat",
            Self::CalmCommands => "Quiet commands",
            Self::Pitch => "Vertical (m_pitch)",
            Self::Fov => "Field of view (FOV)",
            Self::Fps => "Frame limit",
            Self::Fullscreen => "Fullscreen",
            Self::Vsync => "Vertical sync",
            Self::Fullbright => "Fullbright",
            Self::NoFog => "No fog",
            Self::SlopeTint => "Slope tint",
            Self::SpectateSmooth => "Smooth live spectating",
            Self::Textures => "Map detail",
            Self::Exposure => "Exposure",
            Self::Limit => "Texture size",
            Self::Hud => "HUD view",
            Self::Crosshair => "Crosshair",
            Self::Stats => "Performance stats",
            Self::Zones => "Show zones",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Self::Volume(_) if !cfg!(feature = "audio") => "Audio disabled in this build",
            Self::Volume(_) => "0 to 100 percent",
            Self::Preset => "Subtle, Classic or Minimal",
            Self::Teleport => "Soft whoosh on map teleports",
            Self::Name => "Local & LAN · Signed hubs use your account identity",
            Self::Sensitivity => "Multiplier for raw mouse input",
            Self::Yaw => "Degrees per horizontal count",
            Self::Pitch => "Degrees per vertical count",
            Self::Fov => "Horizontal at 4:3, 30 to 150 degrees",
            Self::Fps => "Use 0 for uncapped",
            Self::Fullscreen => "Borderless on this display",
            Self::Vsync => "Match display refresh",
            Self::Fullbright => "Even lighting with surface shading",
            Self::NoFog => "Remove map fog",
            Self::SlopeTint => "Teal ramps, sand floors, violet walls",
            Self::SpectateSmooth => "Buffer two ticks to smooth uneven arrivals",
            Self::Textures => "Next map",
            Self::Exposure => "Lightmap brightness, 0.1 to 16",
            Self::Limit => "Next map · longest side in pixels",
            Self::Hud => "Full / Normal / Clean",
            Self::Crosshair => "Dot, Cross, Both or Off",
            Self::TurnSpeed => "Surf only · disabled in Bhop",
            Self::Invert => "Reverse vertical look",
            Self::Palette => "HUD colors",
            Self::Safe => "Ultrawide placement",
            Self::Size => "Dot diameter or arm length",
            Self::Gap => "Distance from center",
            Self::Thickness => "Arm width",
            Self::Opacity => "0 to 100 percent",
            Self::Color => "Mint, White, Sky, Gold or Coral",
            Self::Outline => "One pixel keyline",
            Self::ChatHeight | Self::ConsoleHeight => "Ctrl+H to cycle while typing",
            Self::CalmChat => "Hide conversation during runs",
            Self::CalmCommands => "Hide command feedback during runs",
            Self::Stats => "F12",
            Self::Zones => "F8",
        }
    }
    pub fn value(self, o: &Options) -> Text {
        let on = |v| if v { "On" } else { "Off" };
        let mut text = Text::new();
        let h = &o.profile.data.hud.options;
        let r = h.reticle;
        let _ = match self {
            Self::Volume(c) => write!(text, "{}", c.percent(o.profile.data.audio)),
            Self::Preset => write!(text, "{:?}", o.profile.data.audio.movement_preset),
            Self::Teleport => write!(text, "{}", on(o.profile.data.audio.teleport_sound)),
            Self::Name => write!(text, "{}", o.name),
            Self::Sensitivity => write!(text, "{}", o.binds.sensitivity),
            Self::Yaw => write!(text, "{}", o.binds.yaw),
            Self::Pitch => write!(text, "{}", o.binds.pitch.abs()),
            Self::TurnSpeed => write!(text, "{}", o.binds.cl_yawspeed),
            Self::Fov => write!(text, "{}", o.fov),
            Self::Fps => write!(text, "{}", o.fps),
            Self::Fullscreen => write!(text, "{}", on(o.fullscreen)),
            Self::Vsync => write!(text, "{}", on(o.vsync)),
            Self::Textures => write!(text, "{}", if o.shaded { "Shaded" } else { "Textured" }),
            Self::Fullbright => write!(text, "{}", on(o.profile.data.video.fullbright)),
            Self::NoFog => write!(text, "{}", on(o.profile.data.video.no_fog)),
            Self::SlopeTint => write!(text, "{}", on(o.profile.data.video.slope_tint)),
            Self::SpectateSmooth => write!(text, "{}", on(o.profile.data.spectate_smooth)),
            Self::Exposure => write!(text, "{}", o.exposure),
            Self::Limit => write!(text, "{}", o.texture_limit),
            Self::Hud => write!(text, "{:?}", o.hud_view),
            Self::Crosshair => write!(text, "{:?}", if o.crosshair { r.style } else { Sight::Off }),
            Self::Invert => write!(text, "{}", on(o.binds.pitch.is_sign_negative())),
            Self::Palette => write!(
                text,
                "{}",
                if h.palette == crate::config::Palette::Default {
                    "Default"
                } else {
                    "Colorblind"
                }
            ),
            Self::Safe => write!(
                text,
                "{}",
                if h.safe_zone == crate::config::SafeZone::Wide {
                    "16:9"
                } else {
                    "Full"
                }
            ),
            Self::Size => write!(text, "{}", r.size),
            Self::Gap => write!(text, "{}", r.gap),
            Self::Thickness => write!(text, "{}", r.thickness),
            Self::Opacity => write!(text, "{}", r.opacity),
            Self::Color => write!(text, "{:?}", r.color),
            Self::Outline => write!(text, "{}", on(r.outline)),
            Self::ChatHeight => write!(text, "{:?}", h.chat_height),
            Self::ConsoleHeight => write!(text, "{:?}", h.console_height),
            Self::CalmChat => write!(text, "{}", on(h.calm_chat)),
            Self::CalmCommands => write!(text, "{}", on(h.calm_commands)),
            Self::Stats => write!(text, "{}", on(o.stats)),
            Self::Zones => write!(text, "{}", on(o.zones)),
        };
        text
    }
    /// Drag intervals with precise manual input still available at the right.
    pub fn range(self) -> Option<(f32, f32, f32)> {
        Some(match self {
            Self::Sensitivity => (0.01, 10., 100.),
            Self::Yaw | Self::Pitch => (0.001, 0.06, 1000.),
            Self::TurnSpeed => (0., 720., 1.),
            Self::Fov => (30., 150., 1.),
            Self::Size => (1., 24., 1.),
            Self::Gap => (0., 24., 1.),
            Self::Thickness => (1., 8., 1.),
            Self::Opacity | Self::Volume(_) => (0., 100., 1.),
            Self::Fps => (0., 4000., 1.),
            Self::Limit => (64., 4096., 1.),
            Self::Exposure => (0.1, 16., 100.),
            _ => return None,
        })
    }
    pub fn toggle(self) -> bool {
        matches!(
            self,
            Self::Fullscreen
                | Self::Vsync
                | Self::Fullbright
                | Self::NoFog
                | Self::SlopeTint
                | Self::SpectateSmooth
                | Self::Textures
                | Self::Hud
                | Self::Crosshair
                | Self::Outline
                | Self::Color
                | Self::Invert
                | Self::Palette
                | Self::Safe
                | Self::ChatHeight
                | Self::ConsoleHeight
                | Self::CalmChat
                | Self::CalmCommands
                | Self::Stats
                | Self::Zones
                | Self::Preset
                | Self::Teleport
        )
    }
}
pub struct BindRow {
    pub group: &'static str,
    pub first: bool,
    pub label: String,
    pub key_name: String,
    pub key: Option<Key>,
    pub cmd: String,
}
const ACTIONS: &[(&str, &str, &str)] = &[
    ("Movement", "+forward", "Move forward"),
    ("Movement", "+moveleft", "Strafe left"),
    ("Movement", "+back", "Move back"),
    ("Movement", "+moveright", "Strafe right"),
    ("Movement", "+jump", "Jump"),
    ("Movement", "+duck", "Duck"),
    ("Movement", "+speed", "Walk"),
    ("Movement", "+use", "Use"),
    ("Movement", "+left", "Turn left"),
    ("Movement", "+right", "Turn right"),
    ("Timer & Run", "!r", "Restart"),
    ("Timer & Run", "!m", "Main"),
    ("Timer & Run", "!b", "Bonus"),
    ("Timer & Run", "!saveloc", "Save location"),
    ("Timer & Run", "!hide", "Hide runners"),
    ("Practice", "!p", "Toggle practice"),
    ("Practice", "!noclip", "Noclip"),
    ("Practice", "!noclip triggers", "Noclip triggers"),
    ("Practice", "!tele", "Teleport to save"),
    ("Practice", "!prev", "Previous save"),
    ("Practice", "!next", "Next save"),
    ("Weapons", "+attack", "Fire"),
    ("Weapons", "drop", "Drop weapon"),
    ("Interface", "hudview", "Cycle HUD"),
    ("Interface", "hudstudio", "HUD Studio"),
    ("Interface", "+showscores", "Scoreboard"),
    ("Interface", "messagemode", "Chat"),
    ("Interface", "toggleconsole", "Console"),
    ("Interface", "pause", "Pause"),
];
fn primary(cmd: &str) -> &str {
    match cmd {
        "!restart" => "!r",
        "!main" => "!m",
        "!bonus" => "!b",
        "!save" => "!saveloc",
        "!telenext" => "!next",
        "!teleprev" => "!prev",
        "!n" => "!noclip",
        "!n triggers" | "!n tp" | "!noclip tp" => "!noclip triggers",
        "!practice" => "!p",
        _ => cmd,
    }
}

impl Lobby {
    /// Settings share one profile and one set of controls across the lobby
    /// and the pause screen. Preserve any changes made by live console input.
    pub fn overlay(&mut self, play: &mut crate::play::Play, page: Page) {
        play.ui.open(&mut play.game, ClientModal::Lobby);
        self.options.binds = play.game.controls.bindings.clone();
        self.options.hud_view = play.ui.hud_view;
        self.options.stats = play.ui.debug;
        if self.options.stats {
            println!("Overlay opened  tick {}", play.game.ticks);
        }
        self.options.zones = play.ui.zones;
        self.options.crosshair = play.ui.crosshair;
        self.live.sync(&play.game);
        self.open(page);
    }

    pub fn back_to_game(&mut self, play: &mut crate::play::Play) {
        if let Err(e) = play.game.set_ssj(self.options.profile.data.ssj) {
            play.ui.message(&e.to_string());
        }
        play.game.controls.bindings = self.options.binds.clone();
        self.options.profile.flush();
        play.ui.hints = self.options.binds.course_hints();
        play.ui.practice_hints = self.options.binds.practice_hints();
        play.fov = self.options.fov;
        play.world
            .set_video(&self.options.profile.data.video, self.options.exposure);
        play.game.spectate_smooth = self.options.profile.data.spectate_smooth;
        #[cfg(feature = "audio")]
        if let Some(output) = &mut play.game.sound {
            output.levels(self.options.profile.data.audio);
        }
        play.ui.set_view(self.options.hud_view);
        play.ui.debug = self.options.stats;
        if self.options.stats {
            println!("Overlay closed  tick {}", play.game.ticks);
        }
        play.ui.zones = self.options.zones;
        play.ui.crosshair = self.options.crosshair;
        let hud = self.options.profile.data.hud;
        play.game.motion.accel = hud.options.accel;
        play.ui.set_profiles(&play.game, hud);
        self.open(Page::Home);
    }

    pub(super) fn setting(&mut self, field: Setting) -> Result<Intent> {
        if field == Setting::TurnSpeed && self.live.bhop {
            return Ok(Intent::None);
        }
        self.note = None;
        self.value = field.value(&self.options);
        self.edit = Some(field);
        self.replace = true;
        if field.toggle() {
            self.edit = None;
            self.apply_setting(field)?;
        }
        Ok(Intent::None)
    }

    pub(super) fn apply_setting(&mut self, field: Setting) -> Result<()> {
        let choices = field.choices();
        let index = if choices.is_empty() {
            0
        } else {
            let value = field.value(&self.options);
            (choices
                .iter()
                .position(|v| *v == value.as_str())
                .unwrap_or_default()
                + 1)
                % choices.len()
        };
        self.set_value(field, index)
    }

    pub(super) fn set_value(&mut self, field: Setting, index: usize) -> Result<()> {
        use crate::config::{Height, SafeZone};
        use crate::interface::HudView;
        let o = &mut self.options;
        let s = self.value.trim();
        ensure!(index < field.choices().len().max(1), "Invalid choice");
        if field == Setting::Hud {
            o.hud_view = [HudView::Full, HudView::Normal, HudView::Clean][index];
            self.edit = None;
            self.replace = false;
            return Ok(());
        }
        let height = || [Height::Compact, Height::Normal, Height::Expanded][index];
        use Setting::*;
        o.profile.update(|c| {
            match field {
                Name => c.name = s.into(),
                Sensitivity => c.mouse.sensitivity = s.parse()?,
                Yaw => c.mouse.yaw = s.parse()?,
                TurnSpeed => c.mouse.cl_yawspeed = s.parse()?,
                Pitch => {
                    let value = s.parse::<f32>()?;
                    ensure!(value > 0., "Use Invert Y for negative pitch");
                    c.mouse.pitch = value.copysign(o.binds.pitch);
                }
                Fov => c.video.fov = s.parse()?,
                Fps => c.video.fps = s.parse()?,
                Fullscreen => c.video.fullscreen = !o.fullscreen,
                Vsync => c.video.vsync = !o.vsync,
                Textures => c.video.shaded = index == 1,
                Exposure => c.video.exposure = s.parse()?,
                Fullbright => c.video.fullbright = !c.video.fullbright,
                NoFog => c.video.no_fog = !c.video.no_fog,
                SlopeTint => c.video.slope_tint = !c.video.slope_tint,
                SpectateSmooth => c.spectate_smooth = !c.spectate_smooth,
                Limit => c.video.texture_limit = s.parse()?,
                Hud => {}
                Crosshair => {
                    let r = &mut c.hud.options.reticle;
                    r.style = [Sight::Dot, Sight::Cross, Sight::Both, Sight::Off][index];
                    c.hud.options.crosshair = r.style != Sight::Off;
                }
                Size => c.hud.options.reticle.size = s.parse()?,
                Gap => c.hud.options.reticle.gap = s.parse()?,
                Thickness => c.hud.options.reticle.thickness = s.parse()?,
                Opacity => c.hud.options.reticle.opacity = s.parse()?,
                Color => {
                    c.hud.options.reticle.color =
                        [Tint::Mint, Tint::White, Tint::Sky, Tint::Gold, Tint::Coral][index]
                }
                Outline => c.hud.options.reticle.outline ^= true,
                ChatHeight => c.hud.options.chat_height = height(),
                ConsoleHeight => c.hud.options.console_height = height(),
                CalmChat => c.hud.options.calm_chat ^= true,
                CalmCommands => c.hud.options.calm_commands ^= true,
                Palette => {
                    c.hud.options.palette =
                        [crate::config::Palette::Default, crate::config::Palette::Cvd][index]
                }
                Safe => c.hud.options.safe_zone = [SafeZone::Wide, SafeZone::Full][index],
                Invert => c.mouse.pitch = -o.binds.pitch,
                Stats => c.hud.options.stats = !o.stats,
                Zones => c.hud.options.zones = !o.zones,
                Volume(ch) => *ch.slider(&mut c.audio) = s.parse()?,
                Teleport => c.audio.teleport_sound = !c.audio.teleport_sound,
                Preset => {
                    c.audio.movement_preset = [
                        MovementPreset::Subtle,
                        MovementPreset::Classic,
                        MovementPreset::Minimal,
                    ][index]
                }
            }
            Ok(())
        })?;
        let c = &o.profile.data;
        match field {
            Name => o.name = c.name.clone(),
            Sensitivity => o.binds.sensitivity = c.mouse.sensitivity,
            Yaw => o.binds.yaw = c.mouse.yaw,
            TurnSpeed => o.binds.cl_yawspeed = c.mouse.cl_yawspeed,
            Pitch | Invert => o.binds.pitch = c.mouse.pitch,
            Fov => o.fov = c.video.fov,
            Fps => o.fps = c.video.fps,
            Fullscreen => o.fullscreen = c.video.fullscreen,
            Vsync => o.vsync = c.video.vsync,
            Textures => o.shaded = c.video.shaded,
            Exposure => o.exposure = c.video.exposure,
            Limit => o.texture_limit = c.video.texture_limit,
            Hud | Fullbright | NoFog | SlopeTint | SpectateSmooth => {}
            Crosshair => o.crosshair = c.hud.options.crosshair,
            Stats => o.stats = c.hud.options.stats,
            Zones => o.zones = c.hud.options.zones,
            Volume(channel) => self.changed_audio(channel),
            Preset => self.changed_audio(Channel::Movement),
            Teleport | Size | Gap | Thickness | Opacity | Outline | Color | Palette | Safe
            | ChatHeight | ConsoleHeight | CalmChat | CalmCommands => {}
        }
        self.edit = None;
        self.replace = false;
        self.message(format!("{} updated", field.label()));
        Ok(())
    }

    pub(super) fn rebuild_binds(&mut self) {
        self.rows.clear();
        let pairs = self.options.binds.pairs();
        for &(group, cmd, label) in ACTIONS {
            let from = self.rows.len();
            for (key, value) in &pairs {
                if primary(value) == cmd {
                    self.rows.push(BindRow {
                        group,
                        first: false,
                        label: label.into(),
                        key_name: Key::parse(key).map_or_else(String::new, Key::label),
                        key: Key::parse(key),
                        cmd: value.clone(),
                    });
                }
            }
            if self.rows.len() == from {
                self.rows.push(BindRow {
                    group,
                    first: false,
                    label: label.into(),
                    key_name: "Unbound".into(),
                    key: None,
                    cmd: cmd.into(),
                });
            }
            self.rows[from..].sort_by_key(|r| {
                !matches!(r.key.map(|k| k.button), Some(crate::input::Button::Code(_)))
            });
        }
        // Non-default commands (including imported equipment keys) are
        // still in Bindings. They are never discarded when editing this list.
        let query = self.bind_query.trim().to_ascii_lowercase();
        self.rows.retain(|r| {
            [r.group, &r.label, &r.cmd, &r.key_name]
                .iter()
                .any(|s| s.to_ascii_lowercase().contains(&query))
        });
        let mut last = "";
        for row in &mut self.rows {
            row.first = primary(&row.cmd) != last;
            last = primary(&row.cmd);
        }
        self.bound();
    }
    fn save_keys(&mut self, b: Bindings) -> Result<()> {
        self.options.profile.update(|c| {
            c.binds = Some(b.pairs());
            c.hud_keys_edited = true;
            Ok(())
        })?;
        self.options.binds = b;
        self.conflict = None;
        self.capture = None;
        self.adding = false;
        self.rebuild_binds();
        Ok(())
    }
    pub(super) fn reset_keys(&mut self) -> Result<()> {
        let mut b = self.options.binds.clone();
        b.set_pairs(&Bindings::default().pairs())?;
        self.save_keys(b)?;
        self.message("Default bindings restored");
        Ok(())
    }
    pub(super) fn bind_key(&mut self, key: Option<Key>) -> Result<()> {
        let i = self.capture.context("Select a bind")?;
        let row = self.rows.get(i).context("Unknown bind")?;
        if let Some(new) = key
            && Some(new) != row.key
            && let Some(other) = self.options.binds.action(new)
        {
            self.conflict = Some(new);
            self.message(format!("{} is bound to {other}", new.label()));
            return Ok(());
        }
        self.commit_bind(key, false)
    }
    pub(super) fn commit_bind(&mut self, key: Option<Key>, swap: bool) -> Result<()> {
        let i = self.capture.context("Select a bind")?;
        let row = self.rows.get(i).context("Unknown bind")?;
        let old_key = if self.adding { None } else { row.key };
        ensure!(!swap || old_key.is_some(), "No previous key to swap");
        let mut b = self.options.binds.clone();
        let other = key.and_then(|k| b.action(k)).map(str::to_owned);
        b.rebind(old_key, key, &row.cmd)?;
        if let (Some(other), Some(old)) = (other, old_key)
            && swap
            && Some(old) != key
        {
            b.rebind(None, Some(old), &other)?;
        }
        self.save_keys(b)?;
        self.message("Bindings updated");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::{event::MouseButton, keyboard::KeyCode::*};

    #[test]
    fn visual_switches_are_sparse_and_independent() -> Result<()> {
        let options =
            Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.context("options")?;
        let mut m = Lobby::new(options);
        let baseline = toml::to_string(&m.options.profile.data)?;
        for (field, key) in [
            (Setting::Fullbright, "fullbright"),
            (Setting::NoFog, "no_fog"),
            (Setting::SlopeTint, "slope_tint"),
            (Setting::SpectateSmooth, "spectate_smooth"),
        ] {
            assert!(!baseline.contains(key));
            assert_eq!(field.value(&m.options).as_str(), "Off");
            m.setting(field)?;
            assert_eq!(field.value(&m.options).as_str(), "On");
            let active = toml::to_string(&m.options.profile.data)?;
            assert!(active.contains(&format!("{key} = true")));
            assert_eq!(
                toml::from_str::<crate::config::ClientConfig>(&active)?,
                m.options.profile.data
            );
            m.setting(field)?;
            assert_eq!(toml::to_string(&m.options.profile.data)?, baseline);
        }
        Ok(())
    }

    #[test]
    fn precise_fields_and_additional_keys_preserve_profiles() -> Result<()> {
        let options =
            Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.context("options")?;
        let mut m = Lobby::new(options);
        use Setting::*;
        for (field, raw) in [
            (Fov, "30"),
            (Fov, "150"),
            (Fps, "0"),
            (Fps, "4000"),
            (Exposure, "0.1"),
            (Exposure, "16"),
            (Limit, "64"),
            (Limit, "4096"),
            (Sensitivity, "1.23769"),
            (Pitch, "0.00001"),
            (Yaw, "-0.12345"),
        ] {
            m.setting(field)?;
            m.insert(raw);
            m.key(Enter, None, false);
            assert_eq!(field.value(&m.options).as_str(), raw);
        }
        m.setting(Invert)?;
        assert!(m.options.binds.pitch < 0.);
        m.value = "0.000".try_into()?;
        assert!(m.apply_setting(Pitch).is_err());
        assert_eq!(m.options.profile.data.mouse.pitch, -0.00001);
        m.options.binds.rebind(None, Some(Key::code(KeyZ)), "!r")?;
        m.open(Page::Binds);
        m.action(Action::Search);
        m.insert("+jump");
        assert_eq!(m.rows.len(), 2);
        m.action(Action::AddBind(0));
        m.key(ControlLeft, None, true);
        m.release_modifier(Key::code(ControlLeft));
        assert_eq!(m.capture, Some(0));
        m.modifiers = 1;
        m.key(KeyJ, None, true);
        assert_eq!(m.rows.len(), 3);
        assert_eq!(
            m.options.binds.action(Key::code(KeyJ).chord(1)),
            Some("+jump")
        );
        m.modifiers = 0;
        m.action(Action::Bind(0));
        m.key(Backspace, None, false);
        assert_eq!(m.rows.len(), 2);
        assert_eq!(m.options.binds.action(Key::code(Digit1)), Some("slot1"));
        assert_eq!(m.options.binds.action(Key::code(KeyZ)), Some("!r"));
        let before = m.options.binds.pairs();
        m.action(Action::Defaults);
        m.key(Escape, None, false);
        assert_eq!(m.options.binds.pairs(), before);
        Ok(())
    }

    #[test]
    fn explicitly_cleared_hud_keys_stay_unbound_across_restarts() -> Result<()> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("unbind-hud-{}.toml", std::process::id()));
        let raw = "[binds]\nw='+forward'\n";
        std::fs::write(&file, raw)?;
        let load = || -> Result<Lobby> {
            Ok(Lobby::new(
                Options::parse(vec![
                    "--config".into(),
                    file.clone().into_os_string(),
                    "--no-game".into(),
                ])?
                .context("options")?,
            ))
        };
        let mut m = load()?;
        assert_eq!(std::fs::read_to_string(&file)?, raw);
        for (command, key) in [("hudview", KeyV), ("hudstudio", F7)] {
            m.open(Page::Binds);
            let row = m
                .rows
                .iter()
                .position(|v| v.cmd == command)
                .context("bind")?;
            assert_eq!(m.rows[row].key, Some(Key::code(key).chord(1)));
            m.selected = row;
            m.key(Delete, None, false);
            drop(m);
            m = load()?;
            assert_eq!(m.options.binds.action(Key::code(key).chord(1)), None);
        }
        assert_eq!(m.options.binds.action(Key::code(KeyV).chord(1)), None);
        assert_eq!(m.options.binds.action(Key::code(KeyW)), Some("+forward"));
        std::fs::remove_file(file)?;
        Ok(())
    }

    #[test]
    fn watch_binding_and_play_presets_stay_independent() -> Result<()> {
        use crate::input::{Controls, Event, InputOwner};
        let options =
            Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.context("options")?;
        let mut m = Lobby::new(options);
        m.open(Page::Binds);
        let i = m
            .rows
            .iter()
            .position(|r| r.cmd == "hudview")
            .context("watch binding")?;
        assert_eq!(m.rows[i].key, Some(Key::code(KeyV).chord(1)));
        m.action(Action::Bind(i));
        m.key(KeyX, None, false);
        let mut c = Controls::default();
        c.route(InputOwner::Watch);
        for key in [KeyV, KeyX] {
            for reverse in [false, true] {
                let chord =
                    Key::code(key).chord(u8::from(key == KeyV) | if reverse { 2 } else { 0 });
                assert_eq!(c.key(chord, true), Some(Event::WatchView { reverse }));
                assert_eq!(c.key(chord, true), None);
                c.key(Key::code(key), false);
            }
            c.bindings = m.options.profile.data.bindings()?;
            assert_eq!(c.key(Key::code(KeyV).chord(1), true), None);
        }
        m.open(Page::Settings);
        let hud = &mut m.options.profile.data.hud;
        hud.spectate_surf.show_stage = false;
        hud.spectate_bhop.layout.turn.x = -82;
        let before = *hud;
        for _ in 0..3 {
            m.setting(Setting::Hud)?;
            assert_eq!(m.options.profile.data.hud, before);
            let hud = m.options.profile.data.hud;
            assert_eq!(hud.spectate_surf, before.spectate_surf);
            assert_eq!(hud.spectate_bhop, before.spectate_bhop);
        }
        Ok(())
    }

    #[test]
    fn capture_replace_controls_and_reticle_round_trip() -> Result<()> {
        let options = Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?
            .context("missing options")?;
        let mut m = Lobby::new(options);
        m.open(Page::Binds);
        let turn = |m: &Lobby| m.rows.iter().position(|row| row.cmd == "+left").unwrap();
        m.action(Action::Bind(turn(&m)));
        m.key(ControlLeft, None, true);
        m.modifiers = 1;
        m.key(F2, None, true);
        m.release_modifier(Key::code(ControlLeft));
        let b = &m.options.binds;
        assert_eq!(b.action(Key::code(F2)), Some("!m"));
        assert_eq!(b.action(Key::code(F2).chord(1)), Some("+left"));
        for button in [
            MouseButton::Left,
            MouseButton::Right,
            MouseButton::Middle,
            MouseButton::Back,
            MouseButton::Forward,
        ] {
            m.action(Action::Bind(turn(&m)));
            m.click(button);
            assert_eq!(
                m.options.binds.action(Key::mouse(button).chord(1)),
                Some("+left")
            );
        }
        m.modifiers = 0;
        m.action(Action::Bind(turn(&m)));
        m.scroll(1.);
        assert_eq!(m.conflict, Some(Key::WHEEL_UP));
        m.key(KeyR, None, false);
        assert!(m.conflict.is_none());
        assert_eq!(m.options.binds.action(Key::WHEEL_UP), Some("+left"));
        assert_eq!(
            m.options
                .binds
                .action(Key::mouse(MouseButton::Forward).chord(1)),
            None
        );
        m.open(Page::Settings);
        m.setting(Setting::Sensitivity)?;
        for k in [F8, F11, F12] {
            assert_eq!(m.key(k, None, false), Intent::None);
            assert_eq!(m.edit, Some(Setting::Sensitivity));
        }
        m.key(Escape, None, false);
        for field in [
            Setting::TurnSpeed,
            Setting::Yaw,
            Setting::Sensitivity,
            Setting::Fov,
            Setting::Size,
            Setting::Thickness,
            Setting::Gap,
            Setting::Opacity,
        ] {
            m.hits.push(Hit {
                bounds: [5., 2., 120., 20.],
                action: Action::Slider(field),
            });
            m.pointer(10., 10.);
            m.click(MouseButton::Left);
            m.pointer(65., 10.);
            m.release();
            assert!(m.drag.is_none());
            assert!(m.note.as_ref().is_some_and(|(_, error)| !*error));
        }
        assert_eq!(m.options.binds.cl_yawspeed, 360.);
        assert_eq!(m.options.profile.data.hud.options.reticle.opacity, 50);
        m.setting(Setting::Crosshair)?;
        m.setting(Setting::Color)?;
        m.setting(Setting::Outline)?;
        let c = &m.options.profile.data;
        let r = c.hud.options.reticle;
        assert_eq!(
            (r.style, r.color, r.outline),
            (Sight::Cross, Tint::White, false)
        );
        assert_eq!(*c, toml::from_str(&toml::to_string(c)?)?);
        Ok(())
    }
}
