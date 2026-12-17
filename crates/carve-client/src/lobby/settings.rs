use super::*;
use crate::input::Bindings;
use crate::volume::{Channel, MovementPreset};
use winit::keyboard::KeyCode;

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
    Hud,
    Crosshair,
    Stats,
    Zones,
    Preset,
    Teleport,
    Volume(Channel),
}
impl Setting {
    pub const ALL: [Self; 25] = [
        Self::Name,
        Self::Sensitivity,
        Self::Yaw,
        Self::Pitch,
        Self::Fov,
        Self::Fps,
        Self::Fullscreen,
        Self::Vsync,
        Self::Textures,
        Self::Exposure,
        Self::Limit,
        Self::Hud,
        Self::Crosshair,
        Self::Stats,
        Self::Zones,
        Self::Volume(Channel::Master),
        Self::Volume(Channel::Movement),
        Self::Volume(Channel::Timer),
        Self::Volume(Channel::Weapons),
        Self::Volume(Channel::Ambient),
        Self::Volume(Channel::Ui),
        Self::Preset,
        Self::Teleport,
        Self::Volume(Channel::Wind),
        Self::Volume(Channel::Peers),
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Volume(c) => c.label(),
            Self::Preset => "Movement sound",
            Self::Teleport => "Teleport sound",
            Self::Name => "Player name",
            Self::Sensitivity => "Mouse sensitivity",
            Self::Yaw => "Yaw",
            Self::Pitch => "Pitch",
            Self::Fov => "Field of view",
            Self::Fps => "Frame limit",
            Self::Fullscreen => "Fullscreen",
            Self::Vsync => "Vertical sync",
            Self::Textures => "Map detail",
            Self::Exposure => "Exposure",
            Self::Limit => "Texture size",
            Self::Hud => "Movement HUD",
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
            Self::Name => "Record and server name",
            Self::Sensitivity => "Multiplier for raw mouse input",
            Self::Yaw => "Degrees per horizontal count",
            Self::Pitch => "Use a negative value to invert",
            Self::Fov => "Horizontal at 4:3, 30 to 150 degrees",
            Self::Fps => "Use 0 for uncapped",
            Self::Fullscreen => "Borderless on this display",
            Self::Vsync => "Match display refresh",
            Self::Textures => "Shaded needs only a BSP file",
            Self::Exposure => "Lightmap brightness, 0.1 to 16",
            Self::Limit => "Longest side in pixels, 64 to 4096",
            Self::Hud => "Speed, timer and movement keys",
            Self::Crosshair => "Center dot in the movement HUD",
            Self::Stats => "Frame and tick data in play",
            Self::Zones => "Start and finish volumes in local play",
        }
    }
    pub fn value(self, o: &Options) -> String {
        let on = |enabled| {
            if enabled {
                "On".to_string()
            } else {
                "Off".to_string()
            }
        };
        match self {
            Self::Volume(c) => c.percent(o.profile.data.audio).to_string(),
            Self::Preset => format!("{:?}", o.profile.data.audio.movement_preset),
            Self::Teleport => on(o.profile.data.audio.teleport_sound),
            Self::Name => o.name.clone(),
            Self::Sensitivity => o.binds.sensitivity.to_string(),
            Self::Yaw => o.binds.yaw.to_string(),
            Self::Pitch => o.binds.pitch.to_string(),
            Self::Fov => o.fov.to_string(),
            Self::Fps => o.fps.to_string(),
            Self::Fullscreen => on(o.fullscreen),
            Self::Vsync => on(o.vsync),
            Self::Textures => if o.shaded { "Shaded" } else { "Textured" }.into(),
            Self::Exposure => o.exposure.to_string(),
            Self::Limit => o.texture_limit.to_string(),
            Self::Hud => on(o.hud),
            Self::Crosshair => on(o.crosshair),
            Self::Stats => on(o.stats),
            Self::Zones => on(o.zones),
        }
    }
    pub fn toggle(self) -> bool {
        matches!(
            self,
            Self::Fullscreen
                | Self::Vsync
                | Self::Textures
                | Self::Hud
                | Self::Crosshair
                | Self::Stats
                | Self::Zones
                | Self::Preset
                | Self::Teleport
        )
    }
}
pub struct BindRow {
    pub label: String,
    pub key: Option<Key>,
    pub cmd: String,
}
const ACTIONS: &[(&str, &str)] = &[
    ("+forward", "Move forward"),
    ("+moveleft", "Strafe left"),
    ("+back", "Move back"),
    ("+moveright", "Strafe right"),
    ("+jump", "Jump"),
    ("+duck", "Duck"),
    ("+speed", "Walk"),
    ("+use", "Use"),
    ("+attack", "Fire / slash"),
    ("slot1", "Scout"),
    ("slot2", "Pistol"),
    ("slot3", "Knife"),
    ("lastinv", "Last weapon"),
    ("drop", "Empty hands"),
    ("!r", "Restart"),
    ("!m", "Main course"),
    ("!b", "Bonus course"),
    ("!noclip", "Noclip"),
    ("!saveloc", "Save location"),
    ("!tele", "Teleport"),
    ("!prev", "Previous save"),
    ("!next", "Next save"),
    ("!mapsleft", "Maps left"),
    ("!wr", "World record"),
    ("!pr", "Personal record"),
    ("!bot", "Watch replay"),
    ("!hide", "Hide runners"),
    ("+showscores", "Show records"),
    ("messagemode", "Chat"),
    ("toggleconsole", "Console"),
    ("pause", "Pause menu"),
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
        _ => cmd,
    }
}

impl Lobby {
    /// Settings share one profile and one set of controls across the lobby
    /// and the pause screen. Preserve any changes made by live console input.
    pub fn overlay(&mut self, play: &mut crate::play::Play, page: Page) {
        play.ui.open(&mut play.game, Panel::Menu);
        self.options.binds = play.game.controls.bindings.clone();
        self.options.hud = play.ui.hud;
        self.options.stats = play.ui.debug;
        self.options.zones = play.ui.zones;
        self.options.crosshair = play.ui.crosshair;
        self.in_game = true;
        self.open(page);
    }

    pub fn back_to_game(&mut self, play: &mut crate::play::Play) {
        play.game.controls.bindings = self.options.binds.clone();
        play.game.controls.clear();
        play.hud.set_labels(self.options.binds.labels());
        play.fov = self.options.fov;
        play.world.exposure = self.options.exposure;
        #[cfg(feature = "audio")]
        if let Some(output) = &mut play.game.sound {
            output.levels(self.options.profile.data.audio);
        }
        play.ui.hud = self.options.hud;
        play.ui.debug = self.options.stats;
        play.ui.zones = self.options.zones;
        play.ui.crosshair = self.options.crosshair;
        self.open(Page::Home);
    }

    pub(super) fn setting(&mut self, field: Setting) -> Result<Intent> {
        self.note = None;
        self.value = Text::from(&field.value(&self.options))
            .ok()
            .context("Setting too long")?;
        self.edit = Some(field);
        self.replace = true;
        if field.toggle() {
            self.edit = None;
            self.apply_setting(field)?;
        }
        Ok(Intent::None)
    }

    pub(super) fn apply_setting(&mut self, field: Setting) -> Result<()> {
        let o = &mut self.options;
        let s = self.value.trim();
        use Setting::*;
        o.profile.update(|c| {
            match field {
                Name => c.name = s.into(),
                Sensitivity => c.mouse.sensitivity = s.parse()?,
                Yaw => c.mouse.yaw = s.parse()?,
                Pitch => c.mouse.pitch = s.parse()?,
                Fov => c.video.fov = s.parse()?,
                Fps => c.video.fps = s.parse()?,
                Fullscreen => c.video.fullscreen = !o.fullscreen,
                Vsync => c.video.vsync = !o.vsync,
                Textures => c.video.shaded = !o.shaded,
                Exposure => c.video.exposure = s.parse()?,
                Limit => c.video.texture_limit = s.parse()?,
                Hud => c.hud.options.enabled = !o.hud,
                Crosshair => c.hud.options.crosshair = !o.crosshair,
                Stats => c.hud.options.stats = !o.stats,
                Zones => c.hud.options.zones = !o.zones,
                Volume(ch) => *ch.slider(&mut c.audio) = s.parse()?,
                Teleport => c.audio.teleport_sound = !c.audio.teleport_sound,
                Preset => {
                    c.audio.movement_preset = match c.audio.movement_preset {
                        MovementPreset::Subtle => MovementPreset::Classic,
                        MovementPreset::Classic => MovementPreset::Minimal,
                        MovementPreset::Minimal => MovementPreset::Subtle,
                    }
                }
            }
            Ok(())
        })?;
        let c = &o.profile.data;
        match field {
            Name => o.name = c.name.clone(),
            Sensitivity => o.binds.sensitivity = c.mouse.sensitivity,
            Yaw => o.binds.yaw = c.mouse.yaw,
            Pitch => o.binds.pitch = c.mouse.pitch,
            Fov => o.fov = c.video.fov,
            Fps => o.fps = c.video.fps,
            Fullscreen => o.fullscreen = c.video.fullscreen,
            Vsync => o.vsync = c.video.vsync,
            Textures => o.shaded = c.video.shaded,
            Exposure => o.exposure = c.video.exposure,
            Limit => o.texture_limit = c.video.texture_limit,
            Hud => o.hud = c.hud.options.enabled,
            Crosshair => o.crosshair = c.hud.options.crosshair,
            Stats => o.stats = c.hud.options.stats,
            Zones => o.zones = c.hud.options.zones,
            Volume(channel) => self.changed_audio(channel),
            Preset => self.changed_audio(Channel::Movement),
            Teleport => {}
        }
        self.edit = None;
        self.replace = false;
        self.message(format!("{} updated", field.label()));
        Ok(())
    }

    pub(super) fn rebuild_binds(&mut self) {
        self.rows.clear();
        let pairs = self.options.binds.pairs();
        for &(cmd, label) in ACTIONS {
            let from = self.rows.len();
            for (key, value) in &pairs {
                if primary(value) == cmd {
                    self.rows.push(BindRow {
                        label: label.into(),
                        key: Key::parse(key),
                        cmd: value.clone(),
                    });
                }
            }
            if self.rows.len() == from {
                self.rows.push(BindRow {
                    label: label.into(),
                    key: None,
                    cmd: cmd.into(),
                });
            }
            self.rows[from..].sort_by_key(|r| !matches!(r.key, Some(Key::Code(_))));
        }
        for (key, cmd) in pairs {
            if !ACTIONS.iter().any(|(name, _)| *name == primary(&cmd)) {
                self.rows.push(BindRow {
                    label: "Custom command".into(),
                    key: Key::parse(&key),
                    cmd,
                });
            }
        }
        self.bound();
    }
    fn save_keys(&mut self, b: Bindings) -> Result<()> {
        self.options.profile.update(|c| {
            c.binds = Some(b.pairs());
            Ok(())
        })?;
        self.options.binds = b;
        self.capture = None;
        self.rebuild_binds();
        Ok(())
    }
    pub(super) fn reset_keys(&mut self) -> Result<()> {
        const CONFIRM: &str = "Select Reset again to restore the default WASD keys";
        if self.note.as_ref().is_none_or(|(s, _)| s != CONFIRM) {
            self.message(CONFIRM);
            return Ok(());
        }
        let mut b = self.options.binds.clone();
        b.set_pairs(&Bindings::default().pairs())?;
        self.save_keys(b)?;
        self.message("Default WASD binds restored");
        Ok(())
    }
    pub(super) fn bind_key(&mut self, key: Option<Key>) -> Result<()> {
        let i = self.capture.context("Select a bind")?;
        let row = self.rows.get(i).context("Unknown bind")?;
        if let Some(Key::Code(k)) = key {
            ensure!(
                !matches!(
                    k,
                    KeyCode::Escape
                        | KeyCode::F8
                        | KeyCode::F11
                        | KeyCode::F12
                        | KeyCode::Enter
                        | KeyCode::NumpadEnter
                ),
                "Reserved client key"
            );
        }
        let mut b = self.options.binds.clone();
        let other = key.and_then(|k| b.action(k)).map(str::to_owned);
        if other.is_some() && row.key.is_none() {
            anyhow::bail!("Already bound. Clear the other action first.");
        }
        b.rebind(row.key, key, &row.cmd)?;
        if let (Some(other), Some(old)) = (other, row.key)
            && Some(old) != key
        {
            b.rebind(None, Some(old), &other)?;
        }
        self.save_keys(b)?;
        self.message("Bindings updated");
        Ok(())
    }
}
