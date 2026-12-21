//! Timing volumes shared by persistence, timer plugins and network display.
use super::{Kind, Map, Op, Pose};
use crate::{Bounds, PLAYER_SOLID, Physics, TraceWorld};
use crate::{Hash, Vec3};
use anyhow::{Context, Result, ensure};
use arrayvec::ArrayString;
use carve_bsp::collision::{BrushModel, TRIGGER};
use sha2::{Digest, Sha256};

pub const MAX_ZONES: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
#[repr(u8)]
pub enum ZoneKind {
    Start = 0,
    Finish = 1,
    Stage = 2,
    Checkpoint = 3,
    AutoBhop = 4,
    NoBhop = 5,
    AntiPrespeed = 6,
}

impl ZoneKind {
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    pub const fn from_wire_id(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Start),
            1 => Some(Self::Finish),
            2 => Some(Self::Stage),
            3 => Some(Self::Checkpoint),
            4 => Some(Self::AutoBhop),
            5 => Some(Self::NoBhop),
            6 => Some(Self::AntiPrespeed),
            _ => None,
        }
    }

    pub const fn from_code(code: u8) -> Option<Self> {
        Self::from_wire_id(code)
    }

    pub const fn movement(self) -> bool {
        matches!(self, Self::AutoBhop | Self::NoBhop | Self::AntiPrespeed)
    }
}

/// Source row IDs need not be unique, even within one track. Keep the
/// original label and ID independently from the persistent volume key.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ZoneMeta {
    pub source_id: u32,
    pub target: ArrayString<64>,
    /// Horizontal velocity ceiling for AntiPrespeed or a v2 start. Zero is timer-only.
    pub phys_clamp: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Zone {
    /// Zero is main, positive numbers are bonuses.
    pub track: u16,
    pub kind: ZoneKind,
    /// Independent movement ID for non-timing volumes. Multiple starts
    /// on the same track have distinct numbers, with zero the default.
    pub number: u16,
    pub meta: ZoneMeta,
    /// Alternative volume of the same intermediate gate. Zero is primary.
    pub branch: u16,
    /// Entity index of an authored BSP brush union. Zero means an explicit
    /// axis-aligned box, including all imported timing coordinates.
    pub brush: u16,
    pub bounds: Bounds,
    pub spawn: Option<Pose>,
    /// Horizontal exit speed in units/s. Zero disables the limit.
    pub speed_limit: f32,
}

impl Zone {
    pub fn key(self) -> (u16, ZoneKind, u16) {
        (self.track, self.kind, self.number)
    }

    pub fn volume(self) -> (u16, ZoneKind, u16, u16) {
        (self.track, self.kind, self.number, self.branch)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.meta.target.chars().any(char::is_control),
            "invalid zone target"
        );
        ensure!(
            (0.0..=1e6).contains(&self.meta.phys_clamp),
            "bad prespeed clamp"
        );
        ensure!(
            matches!(self.kind, ZoneKind::AntiPrespeed | ZoneKind::Start)
                || self.meta.phys_clamp == 0.,
            "clamp requires a start or AntiPrespeed"
        );
        ensure!(
            !self.kind.movement() || (self.spawn.is_none() && self.number > 0),
            "bad movement volume ID or spawn"
        );
        ensure!(
            !matches!(self.kind, ZoneKind::AutoBhop | ZoneKind::NoBhop) || self.speed_limit == 0.,
            "hop policy cannot carry a timer limit"
        );
        if self.kind == ZoneKind::AntiPrespeed {
            ensure!(
                self.speed_limit > 0. || self.meta.phys_clamp > 0.,
                "empty prespeed rule"
            );
        }
        ensure!(
            self.branch == 0
                || (matches!(self.kind, ZoneKind::Stage | ZoneKind::Checkpoint)
                    && usize::from(self.branch) < MAX_ZONES),
            "invalid alternate gate"
        );
        let b = self.bounds;
        ensure!(
            b.valid()
                && b.min.abs().max(b.max.abs()).max_element() < 1e6
                && (b.max - b.min).min_element() > 0.,
            "invalid zone bounds"
        );
        ensure!((0.0..=1e6).contains(&self.speed_limit), "bad start limit");
        if let Some(p) = self.spawn {
            ensure!(
                p.position.is_finite()
                    && p.position.abs().max_element() < 1e6
                    && p.pitch.abs() <= 90.
                    && p.yaw.abs() <= 36000.,
                "bad zone spawn"
            );
        }
        Ok(())
    }
}

/// CRS1 has only Ceiling. CRS2 binds launch eligibility to each Start,
/// including alternate starts within a single track.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum StartPolicy {
    #[default]
    Ceiling = 0,
    SingleLaunchNoBhop = 1,
}

impl StartPolicy {
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    pub const fn from_wire_id(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Ceiling),
            1 => Some(Self::SingleLaunchNoBhop),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Start {
    index: u16,
    policy: StartPolicy,
    floorless: bool,
}

#[derive(Default)]
pub(super) struct StartContact {
    pub ceiling: Option<f32>,
    pub single: bool,
}

/// Geometry stays in Map. A new snapshot is compiled for each track edit.
/// All brushes and movement indices are resolved before the first tick.
#[derive(Clone, Debug)]
pub struct CourseRules {
    pub track: u16,
    pub spawn: Pose,
    pub inferred_limit: bool,
    pub zones: Vec<Zone>,
    models: Vec<Option<BrushModel>>,
    motion: Box<[u16]>,
    starts: Box<[Start]>,
    crs2: bool,
    wire_digest: Hash,
    // Only single-launch courses have a second movement identity.
    prestrafe: Option<Hash>,
}

#[derive(Default)]
pub(super) struct ContactRules {
    pub auto: bool,
    pub denied: bool,
    pub clamp: Option<f32>,
}

impl Map {
    /// An inferred timer can straddle a mapper's launch impulse. Keep the
    /// existing approach/residual timer test on just those starts. A full
    /// hull width separates two triggers which can touch the same player.
    pub fn launch_at(&self, zone: Bounds, hull: Bounds) -> bool {
        let region = zone.expand(hull.max - hull.min);
        self.by_entity.iter().enumerate().any(|(entity, &id)| {
            let Some(n) = self.nodes.get(usize::from(id)) else { return false };
            let boost = matches!(n.kind, Kind::Push { velocity, .. } if velocity.truncate().length_squared() > 0.)
                || self.outputs[n.first as usize..n.end as usize].iter()
                    .any(|o| matches!(o.op, Op::Impulse(v) if v.truncate().length_squared() > 0.));
            boost && self.collision.brush_model(region, TRIGGER, entity as u32).is_some()
        })
    }
}

impl CourseRules {
    pub fn compile(
        map: &Map,
        track: u16,
        spawn: Pose,
        inferred_limit: bool,
        zones: Vec<Zone>,
    ) -> Result<Self> {
        Self::build(map, track, spawn, inferred_limit, zones, None, None)
    }

    /// Only the authority chooses a policy. Prediction and verification
    /// consume the exact encoded choice without probing the map again.
    pub fn compile_bhop(
        map: &Map,
        cfg: Physics,
        track: u16,
        spawn: Pose,
        inferred_limit: bool,
        zones: Vec<Zone>,
    ) -> Result<Self> {
        Self::build(map, track, spawn, inferred_limit, zones, Some(cfg), None)
    }

    fn build(
        map: &Map,
        track: u16,
        spawn: Pose,
        inferred_limit: bool,
        mut zones: Vec<Zone>,
        bhop: Option<Physics>,
        encoded: Option<&[u8]>,
    ) -> Result<Self> {
        ensure!(zones.len() <= MAX_ZONES, "too many zones");
        ensure!(
            spawn.position.is_finite()
                && spawn.position.abs().max_element() < 1e6
                && spawn.pitch.abs() <= 90.
                && spawn.yaw.abs() <= 36000.,
            "invalid start pose"
        );
        zones.sort_unstable_by_key(|z| z.volume());
        let mut models = vec![];
        let mut motion = vec![];
        let mut starts = vec![];
        let mut brushes = std::collections::BTreeSet::new();
        for (i, z) in zones.iter().enumerate() {
            z.validate()?;
            ensure!(
                z.track == track && (i == 0 || zones[i - 1].volume() != z.volume()),
                "duplicate or mixed track"
            );
            if z.branch > 0 {
                ensure!(
                    i > 0 && zones[i - 1].key() == z.key() && zones[i - 1].branch + 1 == z.branch,
                    "invalid gate branch"
                );
            }
            if z.kind.movement() {
                motion.push(i as u16);
            }
            if z.brush != 0 {
                let entity = u32::from(z.brush);
                ensure!(
                    brushes.insert(entity)
                        && map
                            .markers
                            .iter()
                            .any(|m| m.entity == entity && m.bounds == z.bounds),
                    "unknown brush or bounds"
                );
                let model = map
                    .collision
                    .brush_model(z.bounds, TRIGGER, entity)
                    .ok_or_else(|| anyhow::anyhow!("missing course brush"))?;
                models.resize_with(i, || None);
                models.push(Some(model));
            }
            if z.kind == ZoneKind::Start {
                let (policy, floorless) = if let Some(bytes) = encoded {
                    let &raw = bytes.get(starts.len()).context("missing start policy")?;
                    // CRS2 reserves bit 1 for a floorless single launch. Bits 2..7 are invalid.
                    ensure!(raw < 4, "invalid start policy");
                    let policy =
                        StartPolicy::from_wire_id(raw & 1).context("invalid start policy")?;
                    let floorless = raw & 2 != 0;
                    ensure!(
                        !floorless || policy == StartPolicy::SingleLaunchNoBhop,
                        "invalid start policy"
                    );
                    (policy, floorless)
                } else if let Some(cfg) = bhop
                    && z.meta.phys_clamp == 0.
                {
                    let hull = cfg.body.hull(false);
                    let at = z.spawn.unwrap_or(spawn).position;
                    let down = map.world(&super::MapState::default()).trace(
                        at,
                        at - Vec3::Z * (at.z - z.bounds.min.z + hull.max.z + 2.).max(2.),
                        hull,
                        PLAYER_SOLID,
                    );
                    let inside = |p| {
                        z.bounds.overlaps(hull.translated(p))
                            && models
                                .get(i)
                                .and_then(Option::as_ref)
                                .is_none_or(|m| m.overlaps(p, hull))
                    };
                    let floor =
                        down.hit() && !down.start_solid && down.normal.z >= 0.7 && inside(down.end);
                    (StartPolicy::SingleLaunchNoBhop, inside(at) && !floor)
                } else {
                    (StartPolicy::Ceiling, false)
                };
                ensure!(
                    policy == StartPolicy::Ceiling || z.meta.phys_clamp == 0.,
                    "ambiguous start policy"
                );
                starts.push(Start {
                    index: i as u16,
                    policy,
                    floorless,
                });
            }
        }
        ensure!(
            encoded.is_none_or(|data| data.len() == starts.len()),
            "invalid start count"
        );
        let mut rules = Self {
            track,
            spawn,
            inferred_limit,
            zones,
            models,
            motion: motion.into(),
            starts: starts.into(),
            crs2: bhop.is_some() || encoded.is_some(),
            wire_digest: [0; 32],
            prestrafe: None,
        };
        let mut h = Sha256::new();
        h.update(rules.encode());
        for (index, m) in rules.models.iter().enumerate() {
            if let Some(model) = m {
                h.update((index as u16).to_le_bytes());
                h.update((model.parts().len() as u32).to_le_bytes());
                for (_, planes) in model.parts() {
                    h.update((planes.len() as u32).to_le_bytes());
                    for p in planes {
                        for v in p.normal.to_array().into_iter().chain([p.distance]) {
                            h.update(v.to_le_bytes());
                        }
                    }
                }
            }
        }
        rules.wire_digest = h.finalize().into();
        if rules
            .starts
            .iter()
            .any(|s| s.policy == StartPolicy::SingleLaunchNoBhop)
        {
            // Keep the CRS2 program byte-identical. Bind the changed ground
            // cap to ranked boards and new proofs before any input is read.
            let mut h = Sha256::new();
            h.update(b"carve/ground-prestrafe/1\0");
            h.update(rules.wire_digest);
            h.update(crate::Style::Normal.ground_start_cap(260.).to_le_bytes());
            rules.prestrafe = Some(h.finalize().into());
        }
        Ok(rules)
    }

    /// Historical program and brush digest. Only archived captures may select
    /// the pre-2.6d launch policy. Live peers must negotiate `digest()`.
    pub fn wire_digest(&self) -> Hash {
        self.wire_digest
    }

    /// Effective movement rules for live prediction, records, certification and replay.
    pub fn digest(&self) -> Hash {
        self.prestrafe.unwrap_or(self.wire_digest)
    }

    /// Recordings through 2.6c used the effective run speed as the cap.
    /// EVD1 incidents predate this change. CIN selects by its pinned digest.
    pub fn with_legacy_launch(mut self) -> Self {
        self.prestrafe = None;
        self
    }

    pub(super) fn allows_prestrafe(&self) -> bool {
        self.prestrafe.is_some()
    }

    pub fn model(&self, index: usize) -> Option<&BrushModel> {
        self.models.get(index)?.as_ref()
    }
    pub fn contains(&self, index: usize, p: Vec3, hull: Bounds) -> bool {
        self.zones
            .get(index)
            .is_some_and(|z| z.bounds.overlaps(hull.translated(p)))
            && self.model(index).is_none_or(|m| m.overlaps(p, hull))
    }
    pub fn starting(&self, position: Vec3, hull: Bounds) -> bool {
        self.starts
            .iter()
            .any(|s| self.contains(s.index as usize, position, hull))
    }

    pub fn start_policy(&self, index: usize) -> StartPolicy {
        self.starts
            .iter()
            .find(|s| s.index as usize == index)
            .map_or(StartPolicy::Ceiling, |s| s.policy)
    }

    pub fn single_start(&self, position: Vec3, hull: Bounds) -> bool {
        self.starts.iter().any(|s| {
            s.policy == StartPolicy::SingleLaunchNoBhop
                && self.contains(s.index as usize, position, hull)
        })
    }

    pub fn floorless(&self, index: usize) -> bool {
        self.starts
            .iter()
            .any(|s| s.index as usize == index && s.floorless)
    }

    pub(super) fn start_contact(&self, p: Vec3, hull: Bounds) -> StartContact {
        let mut c = StartContact::default();
        for start in &self.starts {
            let i = start.index as usize;
            if self.contains(i, p, hull) {
                if start.policy == StartPolicy::SingleLaunchNoBhop {
                    c.single = true;
                } else {
                    let cap = self.zones[i].meta.phys_clamp;
                    if cap > 0. {
                        c.ceiling = Some(c.ceiling.map_or(cap, |v| v.min(cap)));
                    }
                }
            }
        }
        c
    }

    pub(super) fn contacts(&self, p: Vec3, hull: Bounds) -> ContactRules {
        let mut c = ContactRules::default();
        for &idx in &self.motion {
            let i = usize::from(idx);
            if !self.contains(i, p, hull) {
                continue;
            }
            let z = &self.zones[i];
            match z.kind {
                ZoneKind::AutoBhop => c.auto = true,
                ZoneKind::NoBhop => c.denied = true,
                ZoneKind::AntiPrespeed if z.meta.phys_clamp > 0. => {
                    let max = z.meta.phys_clamp;
                    c.clamp = Some(c.clamp.map_or(max, |old| old.min(max)));
                }
                _ => {}
            }
        }
        c
    }

    fn put_pose(out: &mut Vec<u8>, p: Pose) {
        for x in p.position.to_array().into_iter().chain([p.pitch, p.yaw]) {
            out.extend(x.to_le_bytes());
        }
    }
    fn put_zone(out: &mut Vec<u8>, z: &Zone) {
        out.push(z.kind.wire_id());
        for v in [z.number, z.branch, z.brush] {
            out.extend(v.to_le_bytes());
        }
        for p in [z.bounds.min, z.bounds.max] {
            for x in p.to_array() {
                out.extend(x.to_le_bytes());
            }
        }
        out.push(z.spawn.is_some() as u8);
        if let Some(p) = z.spawn {
            Self::put_pose(out, p);
        }
        out.extend(z.speed_limit.to_le_bytes());
        out.extend(z.meta.phys_clamp.to_le_bytes());
        out.extend(z.meta.source_id.to_le_bytes());
        out.push(z.meta.target.len() as u8);
        out.extend(z.meta.target.as_bytes());
    }
    /// Store-facing guard. Includes the original track and every zone
    /// field, even when discovery fills an absent course from the map.
    pub fn saved_digest(zones: &mut [Zone]) -> Hash {
        zones.sort_unstable_by_key(|z| z.volume());
        let mut h = Sha256::new();
        h.update(b"carve/saved-zones/1");
        let mut bytes = Vec::new();
        for z in zones {
            bytes.clear();
            bytes.extend(z.track.to_le_bytes());
            Self::put_zone(&mut bytes, z);
            h.update(&bytes);
        }
        h.finalize().into()
    }
    pub fn encode(&self) -> Vec<u8> {
        let mut out = if self.crs2 { b"CRS2" } else { b"CRS1" }.to_vec();
        out.extend(self.track.to_le_bytes());
        Self::put_pose(&mut out, self.spawn);
        out.push(self.inferred_limit as u8);
        out.extend((self.zones.len() as u16).to_le_bytes());
        for z in &self.zones {
            Self::put_zone(&mut out, z);
        }
        if self.crs2 {
            out.extend(
                self.starts
                    .iter()
                    .map(|s| s.policy.wire_id() | (u8::from(s.floorless) << 1)),
            );
        }
        out
    }

    pub fn decode(map: &Map, mut data: &[u8]) -> Option<Self> {
        fn take<const N: usize>(r: &mut &[u8]) -> Option<[u8; N]> {
            let (v, rest) = r.split_first_chunk()?;
            *r = rest;
            Some(*v)
        }
        fn f(r: &mut &[u8]) -> Option<f32> {
            Some(f32::from_le_bytes(take(r)?))
        }
        fn v(r: &mut &[u8]) -> Option<Vec3> {
            Some(Vec3::new(f(r)?, f(r)?, f(r)?))
        }
        fn pose(r: &mut &[u8]) -> Option<Pose> {
            Some(Pose {
                position: v(r)?,
                pitch: f(r)?,
                yaw: f(r)?,
            })
        }
        fn flag(r: &mut &[u8]) -> Option<bool> {
            match take(r)? {
                [0] => Some(false),
                [1] => Some(true),
                _ => None,
            }
        }
        fn word(r: &mut &[u8]) -> Option<u16> {
            Some(u16::from_le_bytes(take(r)?))
        }
        let crs2 = match &take::<4>(&mut data)? {
            b"CRS1" => false,
            b"CRS2" => true,
            _ => return None,
        };
        let track = word(&mut data)?;
        let spawn = pose(&mut data)?;
        let inferred = flag(&mut data)?;
        let count = word(&mut data)? as usize;
        if count > MAX_ZONES {
            return None;
        }
        let mut zones = Vec::with_capacity(count);
        for _ in 0..count {
            let kind = ZoneKind::from_wire_id(take::<1>(&mut data)?[0])?;
            let number = word(&mut data)?;
            let branch = word(&mut data)?;
            let brush = word(&mut data)?;
            let bounds = Bounds::new(v(&mut data)?, v(&mut data)?);
            let spawn = if flag(&mut data)? {
                Some(pose(&mut data)?)
            } else {
                None
            };
            let speed_limit = f(&mut data)?;
            let phys_clamp = f(&mut data)?;
            let source_id = u32::from_le_bytes(take(&mut data)?);
            let n = take::<1>(&mut data)?[0];
            let (text, rest) = data.split_at_checked(n as usize)?;
            data = rest;
            let target = ArrayString::from(std::str::from_utf8(text).ok()?).ok()?;
            zones.push(Zone {
                kind,
                number,
                branch,
                brush,
                track,
                bounds,
                spawn,
                speed_limit,
                meta: ZoneMeta {
                    source_id,
                    target,
                    phys_clamp,
                },
            });
        }
        if (!crs2 && !data.is_empty()) || (crs2 && !zones.is_sorted_by_key(|z| z.volume())) {
            return None;
        }
        Self::build(
            map,
            track,
            spawn,
            inferred,
            zones,
            None,
            crs2.then_some(data),
        )
        .ok()
    }
}
