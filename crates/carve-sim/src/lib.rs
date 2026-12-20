//! Shared, fixed-step movement and map gameplay in Source coordinates.
mod equipment;
pub use equipment::{Equip, Equipment, Weapon};
pub mod game;
pub mod manifest;
pub use manifest::{Hash, RulesManifest, SIM_VERSION, SimRevision, SimVersion};
mod movement;
#[cfg(test)]
mod torture;

pub use carve_bsp::{
    Bounds, Vec3,
    collision::{ContentIdentity, PLAYER_SOLID, cooked::MAX_RIGHTS},
};
pub use movement::{
    Impact, MoveResult, SlideRule, TraceWorld, clip_velocity, move_player, move_with_slide_rule,
};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TickRate {
    Source = 0,
    Hundred = 1,
    OneTwentyEight = 2,
}

impl TickRate {
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    pub const fn from_wire_id(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Source),
            1 => Some(Self::Hundred),
            2 => Some(Self::OneTwentyEight),
            _ => None,
        }
    }

    pub const ALL: [Self; 3] = [Self::Source, Self::Hundred, Self::OneTwentyEight];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Source => "66.666",
            Self::Hundred => "100",
            Self::OneTwentyEight => "128",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "66" | "66.666" | "66.67" => Some(Self::Source),
            "100" => Some(Self::Hundred),
            "128" => Some(Self::OneTwentyEight),
            _ => None,
        }
    }

    pub const fn interval(self) -> Duration {
        Duration::from_nanos(match self {
            Self::Source => 15_000_000,
            Self::Hundred => 10_000_000,
            Self::OneTwentyEight => 7_812_500,
        })
    }

    pub const fn dt(self) -> f32 {
        match self {
            Self::Source => 0.015,
            Self::Hundred => 0.010,
            Self::OneTwentyEight => 1. / 128.,
        }
    }

    pub fn ticks(self, seconds: f32) -> u32 {
        (seconds / self.dt() + 0.5) as u32
    }
}

/// Standard SDK dimensions and the shorter hull pair actually transmitted
/// by the staged CS:S recordings. Both use a feet origin and a 32-unit width.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Body {
    Standard,
    #[default]
    Css,
}

impl Body {
    pub fn hull(self, ducked: bool) -> Bounds {
        let height = match (self, ducked) {
            (Self::Standard, false) => 72.,
            (Self::Standard, true) => 54.,
            (Self::Css, false) => 62.,
            (Self::Css, true) => 45.,
        };
        Bounds::new(Vec3::new(-16., -16., 0.), Vec3::new(16., 16., height))
    }
    pub const fn duck_offset(self) -> f32 {
        match self {
            Self::Standard => 18.,
            Self::Css => 8.5,
        }
    }
    pub const fn duck_eye(self) -> f32 {
        match self {
            Self::Standard => 46.,
            Self::Css => 47.,
        }
    }

    /// Full standing or crouching view height, including the CS:S ceiling
    /// clearance. The physical collision hull itself never shrinks here.
    pub fn view_limit(
        self,
        world: &impl TraceWorld,
        origin: Vec3,
        ducked: bool,
        previous: f32,
    ) -> f32 {
        let height = if ducked { self.duck_eye() } else { 64. };
        if self == Self::Standard {
            return height;
        }
        // Momentum's PlayerMove uses twelve units of clearance. The actual
        // recorded CS:S offsets on sloping ceilings fit a one-unit inset
        // on both sides and a trace starting at the physical hull height.
        const CLEARANCE: f32 = 12.;
        let mut hull = self.hull(ducked);
        hull.min += Vec3::ONE;
        hull.max -= Vec3::new(1., 1., 0.);
        let end = origin + Vec3::Z * (height + CLEARANCE - hull.max.z);
        let tr = world.trace(origin, end, hull, PLAYER_SOLID);
        // A sweep pinned at the contact plane cannot measure a new gap.
        // The live crouched ceiling strike retained the last safe offset.
        // Never keep a view outside the hull or inside a starting solid.
        if tr.fraction == 0. && !tr.start_solid && (0.0..hull.max.z).contains(&previous) {
            return previous;
        }
        if tr.fraction < 1. {
            (hull.max.z + tr.end.z - origin.z - CLEARANCE).clamp(0., height)
        } else {
            height
        }
    }
}

/// The selected course mode is independent of tickrate and physics overrides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Mode {
    Surf = 0,
    Bhop = 1,
}

impl Mode {
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    pub const fn from_wire_id(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Surf),
            1 => Some(Self::Bhop),
            _ => None,
        }
    }

    pub fn for_map(name: &str) -> Self {
        if name
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("surf_"))
        {
            Self::Surf
        } else {
            Self::Bhop
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Surf => "surf",
            Self::Bhop => "bhop",
        }
    }

    pub const fn physics(self) -> Physics {
        match self {
            Self::Surf => Physics::SURF,
            Self::Bhop => Physics::BHOP,
        }
    }
}

/// Only Portable is admissible in a shipping configuration. The optional
/// fixture profile keeps the independent 2013 Intel SDK regression runnable.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Arithmetic {
    #[default]
    Portable = 0,
    #[cfg(all(feature = "sdk-fixtures", target_arch = "x86_64"))]
    IntelFixture = 1,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Physics {
    /// The movement and entity program bound to the replay and the board.
    pub revision: SimRevision,
    pub equalize_weapon_speed: bool,
    pub arithmetic: Arithmetic,
    /// Optional maximum velocity multiple at takeoff. None permits bhopping.
    pub bunnyhop_cap: Option<f32>,
    pub body: Body,
    /// Optional takeoff height correction observed in the 100 Hz recordings.
    pub jump_align: bool,
    pub rate: TickRate,
    pub gravity: f32,
    pub air_accel: f32,
    pub accel: f32,
    pub friction: f32,
    pub stop_speed: f32,
    pub max_velocity: f32,
    pub run_speed: f32,
    pub jump_impulse: f32,
    pub step_size: f32,
    pub autobhop: bool,
    pub ramp_fix: bool,
    /// Separate an airborne CS:S brush impact by another 1/32 unit.
    /// Independent of bevel recovery. Some servers replace TryPlayerMove.
    pub contact_offset: bool,
    pub noclip_speed: f32,
    pub noclip_accel: f32,
}

impl Physics {
    // The branch-neutral SDK's optimized jump uses a 45-unit jump. The
    // multiplayer CS movement preset uses sqrt(2 * 800 * 57) instead.
    pub const SHARED_JUMP: f32 = 268.328_16;
    pub const CSS_JUMP: f32 = 301.993_38;

    pub const SURF: Self = Self {
        revision: SimRevision::V2,
        equalize_weapon_speed: false,
        arithmetic: Arithmetic::Portable,
        bunnyhop_cap: Some(1.2),
        body: Body::Css,
        jump_align: false,
        rate: TickRate::Source,
        gravity: 800.,
        air_accel: 150.,
        accel: 5.,
        friction: 4.,
        stop_speed: 75.,
        max_velocity: 3500.,
        run_speed: 260.,
        jump_impulse: Self::CSS_JUMP,
        step_size: 18.,
        autobhop: false,
        ramp_fix: true,
        contact_offset: false,
        noclip_speed: 10.,
        noclip_accel: 5.,
    };
    pub const BHOP: Self = Self {
        bunnyhop_cap: None,
        rate: TickRate::Hundred,
        air_accel: 1000.,
        noclip_speed: 5.,
        jump_align: true,
        autobhop: true,
        max_velocity: 999999.,
        ..Self::SURF
    };

    /// Opt in to the branch-neutral SDK hulls and movement paths.
    pub const SDK: Self = Self {
        max_velocity: 10000.,
        bunnyhop_cap: None,
        body: Body::Standard,
        jump_impulse: Self::SHARED_JUMP,
        ramp_fix: false,
        ..Self::SURF
    };

    #[cfg(all(feature = "sdk-fixtures", target_arch = "x86_64"))]
    pub fn intel_fixture(self) -> Self {
        Self {
            arithmetic: Arithmetic::IntelFixture,
            bunnyhop_cap: None,
            ..self
        }
    }

    pub fn for_map(name: &str) -> Self {
        Mode::for_map(name).physics()
    }
}

pub mod buttons {
    pub const ATTACK: u32 = 1;
    // Three bits following SPEED hold a one-command equipment impulse.
    pub(crate) const EQUIP_SHIFT: u32 = 18;
    pub const EQUIP: u32 = 7 << EQUIP_SHIFT;
    pub const JUMP: u32 = 1 << 1;
    pub const DUCK: u32 = 1 << 2;
    pub const FORWARD: u32 = 1 << 3;
    pub const BACK: u32 = 1 << 4;
    pub const USE: u32 = 1 << 5;
    pub const TURN_LEFT: u32 = 1 << 7;
    pub const TURN_RIGHT: u32 = 1 << 8;
    pub const LEFT: u32 = 1 << 9;
    pub const RIGHT: u32 = 1 << 10;
    pub const SPEED: u32 = 1 << 17;
    pub const ALL: u32 = ATTACK
        | EQUIP
        | JUMP
        | DUCK
        | FORWARD
        | BACK
        | USE
        | TURN_LEFT
        | TURN_RIGHT
        | LEFT
        | RIGHT
        | SPEED;
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct UserCmd {
    pub pitch: f32,
    pub yaw: f32,
    pub forward: f32,
    pub side: f32,
    pub up: f32,
    pub buttons: u32,
}

impl UserCmd {
    pub fn held(self, flag: u32) -> bool {
        self.buttons & flag != 0
    }
    pub fn valid(self) -> bool {
        self.pitch.abs() <= 90.
            && self.yaw.abs() <= 36000.
            && self.forward.abs() <= 1000.
            && self.side.abs() <= 1000.
            && self.up.abs() <= 1000.
    }
    pub fn axes(&self) -> (Vec3, Vec3) {
        let (sy, cy) = carve_bsp::sin_cos_degrees(self.yaw);
        let (sp, cp) = carve_bsp::sin_cos_degrees(self.pitch);
        (Vec3::new(cp * cy, cp * sy, -sp), Vec3::new(sy, -cy, 0.))
    }
    pub fn look(pitch: f32, yaw: f32) -> Self {
        Self {
            pitch,
            yaw,
            ..Self::default()
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
#[repr(u8)]
pub enum Style {
    #[default]
    Normal = 0,
    Scroll = 1,
    Sideways = 2,
    HalfSideways = 3,
    WOnly = 4,
    LowGravity = 5,
}

impl Style {
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    pub const fn from_wire_id(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Normal),
            1 => Some(Self::Scroll),
            2 => Some(Self::Sideways),
            3 => Some(Self::HalfSideways),
            4 => Some(Self::WOnly),
            5 => Some(Self::LowGravity),
            _ => None,
        }
    }

    /// Allow a grounded circle prestrafe within a single-launch start.
    /// Landing still requires a fresh jump edge after ground friction.
    pub const fn ground_start_cap(self, effective_run_speed: f32) -> f32 {
        effective_run_speed * (290.0 / 260.0)
    }

    pub const ALL: [Self; 6] = [
        Self::Normal,
        Self::Scroll,
        Self::Sideways,
        Self::HalfSideways,
        Self::WOnly,
        Self::LowGravity,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Scroll => "Scroll",
            Self::Sideways => "SW",
            Self::HalfSideways => "HSW",
            Self::WOnly => "W-Only",
            Self::LowGravity => "Low-Grav",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            // Numeric aliases are Shavit's default style IDs. The wire and
            // database representation of Style is independent of these IDs.
            "0" | "auto" | "nm" => Some(Self::Normal),
            "1" | "side" | "sideways" => Some(Self::Sideways),
            "2" | "wonly" | "w" => Some(Self::WOnly),
            "3" | "scr" | "le" | "legit" => Some(Self::Scroll),
            "5" | "halfside" | "halfsideways" | "half-sideways" => Some(Self::HalfSideways),
            "8" | "lg" | "lowgrav" | "lowgravity" | "low gravity" => Some(Self::LowGravity),
            _ => Self::ALL
                .into_iter()
                .find(|style| style.label().eq_ignore_ascii_case(s)),
        }
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MoveMode {
    #[default]
    Walk = 0,
    Ladder = 1,
    Noclip = 2,
}

impl MoveMode {
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    pub const fn from_wire_id(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Walk),
            1 => Some(Self::Ladder),
            2 => Some(Self::Noclip),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Player {
    pub position: Vec3,
    pub velocity: Vec3,
    pub base_velocity: Vec3,
    /// FL_BASEVELOCITY. A source refreshed this vector at the last touch.
    pub base_active: bool,
    pub equipment: Equipment,
    pub ground: Option<u32>,
    pub pitch: f32,
    pub yaw: f32,
    pub old_buttons: u32,
    pub mode: MoveMode,
    pub style: Style,
    pub gravity: f32,
    pub surface_friction: f32,
    pub ducked: bool,
    pub ducking: bool,
    pub duck_ms: f32,
    pub eye_height: f32,
    pub water_level: u8,
    pub water_jump_ms: f32,
    pub water_jump_velocity: Vec3,
    pub ladder_normal: Vec3,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            velocity: Vec3::ZERO,
            base_velocity: Vec3::ZERO,
            base_active: false,
            equipment: Equipment::default(),
            ground: None,
            pitch: 0.,
            yaw: 0.,
            old_buttons: 0,
            mode: MoveMode::Walk,
            style: Style::Normal,
            gravity: 1.,
            surface_friction: 1.,
            ducked: false,
            ducking: false,
            duck_ms: 0.,
            eye_height: 64.,
            water_level: 0,
            water_jump_ms: 0.,
            water_jump_velocity: Vec3::ZERO,
            ladder_normal: Vec3::ZERO,
        }
    }
}

impl Player {
    pub fn eye(&self) -> Vec3 {
        self.position + Vec3::Z * self.eye_height
    }
    pub fn speed(&self) -> f32 {
        self.velocity.truncate().length()
    }
    pub fn grounded(&self) -> bool {
        self.ground.is_some()
    }
    pub fn look(&self) -> UserCmd {
        UserCmd::look(self.pitch, self.yaw)
    }

    /// The stock Shavit styles allow unrestricted prestrafing on the ground.
    /// Apply this before the step, using the same snapshot in the predictor,
    /// authority, and timer. Axes can be fractional on a key transition.
    pub fn style_input(&self, mut cmd: UserCmd) -> UserCmd {
        use buttons::*;
        if self.mode != MoveMode::Walk || self.grounded() {
            return cmd;
        }
        match self.style {
            Style::Sideways => {
                cmd.side = 0.;
                cmd.buttons &= !(LEFT | RIGHT);
            }
            Style::HalfSideways => {
                // force_hsw=1 accepts forward diagonals. A backward brake
                // by itself is allowed. A backward diagonal loses both axes.
                if cmd.forward > 0. && cmd.side == 0. || cmd.forward <= 0. && cmd.side != 0. {
                    cmd.forward = 0.;
                    cmd.side = 0.;
                    cmd.buttons &= !(FORWARD | BACK | LEFT | RIGHT);
                }
            }
            Style::WOnly => {
                cmd.side = 0.;
                cmd.forward = cmd.forward.max(0.);
                cmd.buttons &= !(BACK | LEFT | RIGHT);
            }
            _ => {}
        }
        cmd
    }
}

mod environment;
pub fn check_environment() -> anyhow::Result<()> {
    movement::check_environment()?;
    environment::check_traces()
}
