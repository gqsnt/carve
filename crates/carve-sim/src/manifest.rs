//! Canonical state and rules. Explicit little-endian lanes are shared by
//! prediction, verification and the durable recording format.
use crate::{Arithmetic, Body, MoveMode, Physics, Player, Style, TickRate, Vec3, buttons};
use sha2::{Digest, Sha256};

pub type Hash = [u8; 32];

/// Lowercase, zero-padded representation used for content identifiers.
pub fn hex(hash: Hash) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(64);
    for b in hash {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Revision one is the frozen, pre-equipment ruleset. An unset
/// revision bit in a serialized physics block always means revision one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u16)]
pub enum SimRevision {
    V1 = 1,
    V2 = 2,
}

impl SimRevision {
    pub const fn wire_id(self) -> u16 {
        self as u16
    }

    pub const fn from_wire_id(raw: u16) -> Option<Self> {
        match raw {
            1 => Some(Self::V1),
            2 => Some(Self::V2),
            _ => None,
        }
    }
}

pub const SIM_VERSION: u16 = SimRevision::V2.wire_id();

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RulesManifest {
    pub physics: Physics,
    pub style: Style,
    pub course: Hash,
}

/// Stable labels in proofs and leaderboard keys. Old rows with no
/// recoverable profile are isolated until their provenance is known.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SimVersion {
    Legacy,
    SurfV1,
    BhopV1,
    SdkV1,
    IntelFixture,
    SurfV2,
    BhopV2,
    SdkV2,
    IntelFixtureV2,
}
impl SimVersion {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::SurfV1 => "css_surf_v1",
            Self::BhopV1 => "css_bhop_v1",
            Self::SdkV1 => "sdk_v1",
            Self::IntelFixture => "intel_fixture_v01",
            Self::SurfV2 => "css_surf_v2",
            Self::BhopV2 => "css_bhop_v2",
            Self::SdkV2 => "sdk_v2",
            Self::IntelFixtureV2 => "intel_fixture_v02",
        }
    }
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::Legacy,
            Self::SurfV1,
            Self::BhopV1,
            Self::SdkV1,
            Self::IntelFixture,
            Self::SurfV2,
            Self::BhopV2,
            Self::SdkV2,
            Self::IntelFixtureV2,
        ]
        .into_iter()
        .find(|v| v.name() == name)
    }
}
impl Physics {
    pub const fn sim_version(self) -> SimVersion {
        use SimRevision::{V1, V2};
        match (self.revision, self.arithmetic, self.body, self.autobhop) {
            (V1, Arithmetic::Portable, Body::Standard, _) => SimVersion::SdkV1,
            (V1, Arithmetic::Portable, Body::Css, false) => SimVersion::SurfV1,
            (V1, Arithmetic::Portable, Body::Css, true) => SimVersion::BhopV1,
            (V2, Arithmetic::Portable, Body::Standard, _) => SimVersion::SdkV2,
            (V2, Arithmetic::Portable, Body::Css, false) => SimVersion::SurfV2,
            (V2, Arithmetic::Portable, Body::Css, true) => SimVersion::BhopV2,
            #[cfg(all(feature = "sdk-fixtures", target_arch = "x86_64"))]
            (V1, Arithmetic::IntelFixture, _, _) => SimVersion::IntelFixture,
            #[cfg(all(feature = "sdk-fixtures", target_arch = "x86_64"))]
            (V2, Arithmetic::IntelFixture, _, _) => SimVersion::IntelFixtureV2,
        }
    }
}
impl RulesManifest {
    pub fn profile(&self) -> &'static str {
        self.physics.sim_version().name()
    }

    pub fn digest(&self) -> Hash {
        let mut h = Sha256::new();
        h.update(b"carve/rules\0");
        h.update(self.physics.revision.wire_id().to_le_bytes());
        h.update([self.profile().len() as u8]);
        h.update(self.profile());
        h.update(self.physics.bytes());
        h.update([self.style.wire_id()]);
        h.update(self.course);
        h.finalize().into()
    }
}

impl Arithmetic {
    const fn wire_id(self) -> u8 {
        self as u8
    }

    const fn from_wire_id(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Portable),
            #[cfg(all(feature = "sdk-fixtures", target_arch = "x86_64"))]
            1 => Some(Self::IntelFixture),
            _ => None,
        }
    }
}

impl Physics {
    /// Fixed payload shared by V1 and V2. A framed successor needs its own reader.
    pub const V1_V2_WIDTH: usize = 51;
    pub const WIDTH: usize = Self::V1_V2_WIDTH;
    pub fn bytes(self) -> [u8; Self::WIDTH] {
        let mut b = [0u8; Self::WIDTH];
        b[0] = self.arithmetic.wire_id();
        b[1] = self.rate.wire_id();
        b[2] = u8::from(self.body == Body::Css)
            | u8::from(self.autobhop) << 1
            | u8::from(self.jump_align) << 2
            | u8::from(self.ramp_fix) << 3
            | u8::from(self.revision == SimRevision::V2) << 4
            | u8::from(self.equalize_weapon_speed) << 5
            | u8::from(self.contact_offset) << 6;
        let values = [
            self.gravity,
            self.air_accel,
            self.accel,
            self.friction,
            self.stop_speed,
            self.max_velocity,
            self.run_speed,
            self.jump_impulse,
            self.step_size,
            self.noclip_speed,
            self.noclip_accel,
            self.bunnyhop_cap.unwrap_or(0.),
        ];
        for (v, dst) in values.iter().zip(b[3..].as_chunks_mut::<4>().0) {
            dst.copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        Self::from_v1_v2_bytes(b)
    }

    /// The revision lives in bit 4 of byte 2 in archived proofs and CRV19.
    pub fn from_v1_v2_bytes(b: &[u8]) -> Option<Self> {
        if b.len() != Self::V1_V2_WIDTH || b[2] >= 128 || (b[2] & 16 == 0 && b[2] & 96 != 0) {
            return None;
        }
        let arithmetic = Arithmetic::from_wire_id(b[0])?;
        let rate = TickRate::from_wire_id(b[1])?;
        let flags = b[2];
        let mut values = b[3..].as_chunks::<4>().0.iter();
        let mut next = |min: f32, max: f32| {
            let v = f32::from_le_bytes(*values.next()?);
            (min..=max).contains(&v).then_some(v)
        };
        Some(Self {
            revision: if flags & 16 != 0 {
                SimRevision::V2
            } else {
                SimRevision::V1
            },
            equalize_weapon_speed: flags & 32 != 0,
            arithmetic,
            rate,
            body: if flags & 1 != 0 {
                Body::Css
            } else {
                Body::Standard
            },
            autobhop: flags & 2 != 0,
            jump_align: flags & 4 != 0,
            ramp_fix: flags & 8 != 0,
            contact_offset: flags & 64 != 0,
            gravity: next(0., 100000.)?,
            air_accel: next(0., 100000.)?,
            accel: next(0., 100000.)?,
            friction: next(0., 1000.)?,
            stop_speed: next(0., 1e5)?,
            max_velocity: next(1., 1e7)?,
            run_speed: next(1., 1e5)?,
            jump_impulse: next(0., 1e5)?,
            step_size: next(0., 1000.)?,
            noclip_speed: next(0., 1000.)?,
            noclip_accel: next(0., 1000.)?,
            bunnyhop_cap: match next(0., 100.)? {
                0. => None,
                v => Some(v),
            },
        })
    }
}

impl Player {
    // Encode changed 32-bit lanes. A sign bit on zero and the last bit of
    // each float survive a correction. Only independent display poses use
    // quantized angles.
    pub fn words(self) -> [u32; 25] {
        let p = self;
        let [x, y, z] = p.position.to_array().map(f32::to_bits);
        let [vx, vy, vz] = p.velocity.to_array().map(f32::to_bits);
        let [bx, by, bz] = p.base_velocity.to_array().map(f32::to_bits);
        let [wx, wy, wz] = p.water_jump_velocity.to_array().map(f32::to_bits);
        let [lx, ly, lz] = p.ladder_normal.to_array().map(f32::to_bits);
        let flags = u32::from(p.mode.wire_id())
            | (u32::from(p.style.wire_id()) << 2)
            | (u32::from(p.ducked) << 5)
            | (u32::from(p.ducking) << 6)
            | (u32::from(p.water_level) << 7)
            | (u32::from(p.base_active) << 9)
            | (p.equipment.bits() << 10);
        [
            x,
            y,
            z,
            vx,
            vy,
            vz,
            bx,
            by,
            bz,
            p.pitch.to_bits(),
            p.yaw.to_bits(),
            p.old_buttons,
            p.ground.unwrap_or(u32::MAX),
            flags,
            p.gravity.to_bits(),
            p.surface_friction.to_bits(),
            p.duck_ms.to_bits(),
            p.eye_height.to_bits(),
            p.water_jump_ms.to_bits(),
            wx,
            wy,
            wz,
            lx,
            ly,
            lz,
        ]
    }

    /// Unversioned callers use the CRV19 (V2) layout.
    pub fn from_words(words: [u32; 25]) -> Option<Self> {
        Self::from_words_for(SimRevision::V2, words)
    }

    /// Dispatch on the recorded revision before interpreting any player lane.
    pub fn from_words_for(revision: SimRevision, words: impl AsRef<[u32]>) -> Option<Self> {
        match revision {
            SimRevision::V1 | SimRevision::V2 => {
                Self::from_v1_v2_words(revision, words.as_ref().try_into().ok()?)
            }
        }
    }

    fn from_v1_v2_words(revision: SimRevision, s: &[u32; 25]) -> Option<Self> {
        // V1 reserves everything above the water level and predates equipment.
        if revision == SimRevision::V1
            && (s[13] >> 9 != 0 || s[11] & (buttons::ATTACK | buttons::EQUIP) != 0)
        {
            return None;
        }
        let f = |i: usize| f32::from_bits(s[i]);
        let v = |i: usize| Vec3::new(f(i), f(i + 1), f(i + 2));
        let flags = s[13];
        let p = Player {
            position: v(0),
            velocity: v(3),
            base_velocity: v(6),
            pitch: f(9),
            yaw: f(10),
            old_buttons: s[11],
            ground: (s[12] != u32::MAX).then_some(s[12]),
            mode: MoveMode::from_wire_id((flags & 3) as u8)?,
            style: Style::from_wire_id(((flags >> 2) & 7) as u8)?,
            ducked: flags & 32 != 0,
            ducking: flags & 64 != 0,
            water_level: ((flags >> 7) & 3) as u8,
            base_active: flags & (1 << 9) != 0,
            equipment: crate::Equipment::from_bits(flags >> 10)?,
            gravity: f(14),
            surface_friction: f(15),
            duck_ms: f(16),
            eye_height: f(17),
            water_jump_ms: f(18),
            water_jump_velocity: v(19),
            ladder_normal: v(22),
        };
        if !p.look().valid() || p.old_buttons & !buttons::ALL != 0 {
            return None;
        }
        for a in [
            p.position,
            p.velocity,
            p.base_velocity,
            p.water_jump_velocity,
            p.ladder_normal,
        ] {
            if !a.is_finite() || a.abs().max_element() > 1e8 {
                return None;
            }
        }
        for a in [
            p.gravity,
            p.surface_friction,
            p.duck_ms,
            p.eye_height,
            p.water_jump_ms,
        ] {
            if !a.is_finite() || a.abs() > 1e6 {
                return None;
            }
        }
        Some(p)
    }
}

#[test]
fn two_course_modes_keep_their_historical_portable_profiles() {
    use crate::Mode;
    for (mode, v1, v2) in [
        (Mode::Surf, SimVersion::SurfV1, SimVersion::SurfV2),
        (Mode::Bhop, SimVersion::BhopV1, SimVersion::BhopV2),
    ] {
        assert_eq!(Mode::from_wire_id(mode.wire_id()), Some(mode));
        assert_eq!(mode.physics().sim_version(), v2);
        let mut bytes = mode.physics().bytes();
        bytes[2] &= 15;
        assert_eq!(Physics::from_bytes(&bytes).unwrap().sim_version(), v1);
        bytes[2] |= 32;
        assert!(Physics::from_bytes(&bytes).is_none());
    }
    for id in 2..=u8::MAX {
        assert_eq!(Mode::from_wire_id(id), None);
    }
}
