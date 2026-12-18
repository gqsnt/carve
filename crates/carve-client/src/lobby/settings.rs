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
    Hud,
    Crosshair,
    TurnSpeed,
    HudPreset,
    Size,
    Gap,
    Thickness,
    Opacity,
    Color,
    Outline,
    QuietSsj,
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
    Controls,
    Hud,
    Audio,
    Video,
    Advanced,
}

impl Section {
    pub const ALL: [Self; 5] = [
        Self::Controls,
        Self::Hud,
        Self::Audio,
        Self::Video,
        Self::Advanced,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Controls => "Controls & mouse",
            Self::Hud => "HUD & crosshair",
            Self::Audio => "Audio",
            Self::Video => "Video",
            Self::Advanced => "Advanced",
        }
    }
    pub fn fields(self) -> &'static [Setting] {
        use Setting::*;
        match self {
            Self::Controls => &[Name, Sensitivity, Yaw, Pitch, TurnSpeed, Fov],
            Self::Hud => &[
                HudPreset, Hud, Crosshair, Size, Gap, Thickness, Opacity, Color, Outline, QuietSsj,
                Zones,
            ],
            Self::Audio => &[
                Volume(Channel::Master),
                Volume(Channel::Movement),
                Volume(Channel::Timer),
                Volume(Channel::Weapons),
                Volume(Channel::Ambient),
                Volume(Channel::Ui),
                Preset,
                Teleport,
                Volume(Channel::Wind),
                Volume(Channel::Peers),
            ],
            Self::Video => &[
                Fps, Fov, Fullscreen, Vsync, Textures, Exposure, Limit, Stats,
            ],
            Self::Advanced => &[ChatHeight, ConsoleHeight, CalmChat, CalmCommands],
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
            Self::HudPreset => "HUD preset",
            Self::Size => "Size",
            Self::Gap => "Gap",
            Self::Thickness => "Thickness",
            Self::Opacity => "Opacity",
            Self::Color => "Color",
            Self::Outline => "Outline",
            Self::QuietSsj => "Quiet SSJ",
            Self::ChatHeight => "Chat height",
            Self::ConsoleHeight => "Console height",
            Self::CalmChat => "Calm chat",
            Self::CalmCommands => "Quiet commands",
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
            Self::Crosshair => "Dot, Cross, Both or Off",
            Self::TurnSpeed => "Surf only · disabled in Bhop",
            Self::HudPreset => "Flow, Standard or Telemetry",
            Self::Size => "Dot diameter or arm length",
            Self::Gap => "Distance from center",
            Self::Thickness => "Arm width",
            Self::Opacity => "0 to 100 percent",
            Self::Color => "Mint, White, Sky, Gold or Coral",
            Self::Outline => "One pixel keyline",
            Self::QuietSsj => "Keep jump analysis out of chat",
            Self::ChatHeight | Self::ConsoleHeight => "Ctrl+H to cycle while typing",
            Self::CalmChat => "Hide conversation during runs",
            Self::CalmCommands => "Hide command feedback during runs",
            Self::Stats => "Frame and tick data in play",
            Self::Zones => "Start and finish volumes in local play",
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
            Self::Pitch => write!(text, "{}", o.binds.pitch),
            Self::TurnSpeed => write!(text, "{}", o.binds.cl_yawspeed),
            Self::Fov => write!(text, "{}", o.fov),
            Self::Fps => write!(text, "{}", o.fps),
            Self::Fullscreen => write!(text, "{}", on(o.fullscreen)),
            Self::Vsync => write!(text, "{}", on(o.vsync)),
            Self::Textures => write!(text, "{}", if o.shaded { "Shaded" } else { "Textured" }),
            Self::Exposure => write!(text, "{}", o.exposure),
            Self::Limit => write!(text, "{}", o.texture_limit),
            Self::Hud => write!(text, "{}", on(o.hud)),
            Self::Crosshair => write!(text, "{:?}", if o.crosshair { r.style } else { Sight::Off }),
            Self::HudPreset => write!(text, "{:?}", h.preset),
            Self::Size => write!(text, "{}", r.size),
            Self::Gap => write!(text, "{}", r.gap),
            Self::Thickness => write!(text, "{}", r.thickness),
            Self::Opacity => write!(text, "{}", r.opacity),
            Self::Color => write!(text, "{:?}", r.color),
            Self::Outline => write!(text, "{}", on(r.outline)),
            Self::QuietSsj => write!(text, "{}", on(!h.ssj.echo_chat)),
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
            Self::Yaw => (0.001, 0.06, 1000.),
            Self::TurnSpeed => (0., 720., 1.),
            Self::Fov => (30., 150., 1.),
            Self::Size => (1., 24., 1.),
            Self::Gap => (0., 24., 1.),
            Self::Thickness => (1., 8., 1.),
            Self::Opacity | Self::Volume(_) => (0., 100., 1.),
            Self::Fps => (0., 720., 1.),
            Self::Exposure => (0.1, 4., 100.),
            _ => return None,
        })
    }
    pub fn toggle(self) -> bool {
        matches!(
            self,
            Self::Fullscreen
                | Self::Vsync
                | Self::Textures
                | Self::Hud
                | Self::Crosshair
                | Self::Outline
                | Self::Color
                | Self::QuietSsj
                | Self::HudPreset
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
    pub label: String,
    pub key_name: String,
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
    ("+left", "Turn left (+left)"),
    ("+right", "Turn right (+right)"),
    ("!p", "Toggle practice"),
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
    ("watchview", "Cycle spectator HUD"),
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
        "!practice" => "!p",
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
        self.in_game = false;
        self.options.profile.flush();
        play.hud.set_labels(self.options.binds.labels());
        play.ui.hints = self.options.binds.course_hints();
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
        let hud = self.options.profile.data.hud;
        let ssj = hud.options.ssj;
        if play.game.features().ssj && ssj.echo_chat != play.ui.options.ssj.echo_chat {
            use crate::config::Cadence;
            let cmd = match (ssj.echo_chat, ssj.cadence) {
                (false, _) | (_, Cadence::Off) => "!ssj off",
                (_, Cadence::Every) => "!ssj all",
                _ => "!ssj 6",
            };
            if !play.game.enqueue(cmd) {
                play.ui.message("SSJ command queue full");
            }
        }
        play.game.motion.accel = hud.options.accel;
        play.ui.set_profiles(&play.game, hud);
        self.open(Page::Home);
    }

    pub(super) fn setting(&mut self, field: Setting) -> Result<Intent> {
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
        let o = &mut self.options;
        let s = self.value.trim();
        use Setting::*;
        o.profile.update(|c| {
            match field {
                Name => c.name = s.into(),
                Sensitivity => c.mouse.sensitivity = s.parse()?,
                Yaw => c.mouse.yaw = s.parse()?,
                TurnSpeed => c.mouse.cl_yawspeed = s.parse()?,
                Pitch => c.mouse.pitch = s.parse()?,
                Fov => c.video.fov = s.parse()?,
                Fps => c.video.fps = s.parse()?,
                Fullscreen => c.video.fullscreen = !o.fullscreen,
                Vsync => c.video.vsync = !o.vsync,
                Textures => c.video.shaded = !o.shaded,
                Exposure => c.video.exposure = s.parse()?,
                Limit => c.video.texture_limit = s.parse()?,
                Hud => c.hud.options.enabled = !o.hud,
                Crosshair => {
                    let r = &mut c.hud.options.reticle;
                    r.style = match if o.crosshair { r.style } else { Sight::Off } {
                        Sight::Dot => Sight::Cross,
                        Sight::Cross => Sight::Both,
                        Sight::Both => Sight::Off,
                        Sight::Off => Sight::Dot,
                    };
                    c.hud.options.crosshair = r.style != Sight::Off;
                    c.hud.bhop.show_crosshair = true;
                    c.hud.surf.show_crosshair = true;
                }
                Size => c.hud.options.reticle.size = s.parse()?,
                Gap => c.hud.options.reticle.gap = s.parse()?,
                Thickness => c.hud.options.reticle.thickness = s.parse()?,
                Opacity => c.hud.options.reticle.opacity = s.parse()?,
                Color => {
                    c.hud.options.reticle.color = match c.hud.options.reticle.color {
                        Tint::Mint => Tint::White,
                        Tint::White => Tint::Sky,
                        Tint::Sky => Tint::Gold,
                        Tint::Gold => Tint::Coral,
                        Tint::Coral => Tint::Mint,
                    }
                }
                Outline => c.hud.options.reticle.outline ^= true,
                ChatHeight => c.hud.options.chat_height = c.hud.options.chat_height.next(),
                ConsoleHeight => c.hud.options.console_height = c.hud.options.console_height.next(),
                CalmChat => c.hud.options.calm_chat ^= true,
                CalmCommands => c.hud.options.calm_commands ^= true,
                QuietSsj => c.hud.options.ssj.echo_chat ^= true,
                HudPreset => {
                    use crate::config::Preset::*;
                    let next = match c.hud.options.preset {
                        Flow => Standard,
                        Standard => Telemetry,
                        Telemetry => Flow,
                    };
                    let mut preset = crate::config::HudSettings::preset(next);
                    preset.surf.layout = c.hud.surf.layout;
                    preset.bhop.layout = c.hud.bhop.layout;
                    preset.surf.show_crosshair = c.hud.surf.show_crosshair;
                    preset.bhop.show_crosshair = c.hud.bhop.show_crosshair;
                    preset.spectate_surf = c.hud.spectate_surf;
                    preset.spectate_bhop = c.hud.spectate_bhop;
                    preset.options = c.hud.options;
                    preset.options.preset = next;
                    c.hud = preset;
                }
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
            TurnSpeed => o.binds.cl_yawspeed = c.mouse.cl_yawspeed,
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
            Teleport | Size | Gap | Thickness | Opacity | Outline | Color | HudPreset
            | QuietSsj | ChatHeight | ConsoleHeight | CalmChat | CalmCommands => {}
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
                        key_name: Key::parse(key).map_or_else(String::new, Key::label),
                        key: Key::parse(key),
                        cmd: value.clone(),
                    });
                }
            }
            if self.rows.len() == from {
                self.rows.push(BindRow {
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
        for (key, cmd) in pairs {
            if !ACTIONS.iter().any(|(name, _)| *name == primary(&cmd)) {
                self.rows.push(BindRow {
                    label: "Custom command".into(),
                    key_name: Key::parse(&key).map_or_else(String::new, Key::label),
                    key: Key::parse(&key),
                    cmd,
                });
            }
        }
        self.bound();
    }
    fn save_keys(&mut self, mut b: Bindings) -> Result<()> {
        b.default_watch_key();
        self.options.profile.update(|c| {
            c.binds = Some(b.pairs());
            Ok(())
        })?;
        self.options.binds = b;
        self.conflict = None;
        self.capture = None;
        self.rebuild_binds();
        Ok(())
    }
    pub(super) fn reset_keys(&mut self) -> Result<()> {
        const CONFIRM: &str = "Select Reset again to replace all bindings with defaults";
        if self.note.as_ref().is_none_or(|(s, _)| s != CONFIRM) {
            self.message(CONFIRM);
            return Ok(());
        }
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
        ensure!(!swap || row.key.is_some(), "No previous key to swap");
        let mut b = self.options.binds.clone();
        let other = key.and_then(|k| b.action(k)).map(str::to_owned);
        b.rebind(row.key, key, &row.cmd)?;
        if let (Some(other), Some(old)) = (other, row.key)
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
    fn watch_binding_and_play_presets_stay_independent() -> Result<()> {
        use crate::input::{Controls, Event, InputOwner};
        let options =
            Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.context("options")?;
        let mut m = Lobby::new(options);
        m.open(Page::Binds);
        let i = m
            .rows
            .iter()
            .position(|r| r.cmd == "watchview")
            .context("watch binding")?;
        assert_eq!(m.rows[i].key, Some(Key::code(KeyV)));
        m.action(Action::Bind(i));
        m.key(KeyX, None, false);
        let mut c = Controls::default();
        c.route(InputOwner::Watch);
        for key in [KeyV, KeyX] {
            for reverse in [false, true] {
                let chord = Key::code(key).chord(if reverse { 2 } else { 0 });
                assert_eq!(c.key(chord, true), Some(Event::WatchView { reverse }));
                assert_eq!(c.key(chord, true), None);
                c.key(Key::code(key), false);
            }
            c.bindings = m.options.profile.data.bindings()?;
            assert_eq!(c.key(Key::code(KeyV), true), None);
        }
        m.open(Page::Settings);
        let hud = &mut m.options.profile.data.hud;
        hud.spectate_surf.show_scrub = true;
        hud.spectate_bhop.layout.turn.x = -82;
        let before = *hud;
        for _ in 0..3 {
            m.setting(Setting::HudPreset)?;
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
