//! Course policy. Explicit saved zones take precedence over local profiles
//! and named map volumes. A guessed spawn never invents a finish line.
use anyhow::{Context, Result, bail, ensure};
use carve_bsp::collision::{BrushModel, TRIGGER};
use carve_db::{MAX_ZONES, Zone, ZoneKind};
pub use carve_sim::game::CourseRules;
use carve_sim::{
    Bounds, Mode, Physics, SimRevision, TraceWorld, Vec3,
    game::{Map, MapState, Marker, MarkerKind, Pose},
};
use std::{collections::BTreeMap, sync::Arc};

mod discovery;
mod local;
mod spawn;
use discovery::discover;
pub use spawn::{SpawnTier, supported};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Saved,
    Local,
    Map,
    Practice,
    Recovered,
}

#[derive(Clone, Debug)]
pub struct Course {
    pub name: Option<Box<str>>,
    pub spawn_tier: SpawnTier,
    pub rules: Arc<CourseRules>,
    pub manifest: carve_sim::RulesManifest,
    /// Indices of required intermediate zones, in traversal order.
    pub gates: Vec<usize>,
    pub stages: u16,
    pub complete: bool,
    pub fingerprint: u64,
}

impl std::ops::Deref for Course {
    type Target = CourseRules;
    fn deref(&self) -> &Self::Target {
        &self.rules
    }
}

/// Timing order is identical for live play and archived command verification.
pub(crate) fn timing_gates(zones: &[Zone]) -> (Vec<usize>, u16) {
    let mut gates: Vec<usize> = zones
        .iter()
        .enumerate()
        .filter(|(_, z)| z.branch == 0 && matches!(z.kind, ZoneKind::Stage | ZoneKind::Checkpoint))
        .map(|(i, _)| i)
        .collect();
    gates.sort_unstable_by_key(|&i| (zones[i].number, zones[i].kind));
    let stages = gates
        .iter()
        .filter(|&&i| zones[i].kind == ZoneKind::Stage)
        .count() as u16;
    (gates, stages)
}

/// New v2 starts carry the actual ceiling in the immutable course bytes.
/// Never infer it while decoding a stored or networked course.
pub fn start_cap(cfg: Physics, mode: Mode, limit: f32) -> f32 {
    match (cfg.revision, mode) {
        (SimRevision::V1, _) => 0.,
        (_, Mode::Surf) => limit,
        (_, Mode::Bhop) => 0.,
    }
}

/// A checkpoint and the following stage cannot share the same swept
/// volume. Sorting the edges in the opposite order would grant a stage
/// without reaching its real entry, and miss it on the alternate path.
pub(crate) fn coincident_gate(zones: &[Zone]) -> Option<&Zone> {
    zones.iter().find(|z| {
        z.kind == ZoneKind::Stage
            && z.brush == 0
            && zones.iter().any(|cp| {
                cp.kind == ZoneKind::Checkpoint
                    && cp.brush == 0
                    && cp.track == z.track
                    && cp.bounds == z.bounds
            })
    })
}

pub struct Courses {
    pub source: Source,
    pub tracks: Vec<Course>,
    layout_digest: carve_sim::Hash,
}

impl Courses {
    /// World identity covers every track. A single run and its board
    /// retain the narrower per-course digest used by the verifier.
    pub fn layout_digest(&self) -> carve_sim::Hash {
        self.layout_digest
    }
    pub fn track(&self, id: u16) -> Option<&Course> {
        self.tracks
            .binary_search_by_key(&id, |c| c.track)
            .ok()
            .map(|i| &self.tracks[i])
    }

    pub fn zones(&self) -> Vec<Zone> {
        self.tracks
            .iter()
            .flat_map(|t| t.zones.iter().copied())
            .collect()
    }

    pub fn discover(
        map: &Map,
        cfg: Physics,
        name: &str,
        directory: u32,
        supplement: u32,
        saved: Vec<Zone>,
    ) -> Result<Self> {
        Self::for_mode(
            map,
            cfg,
            Mode::for_map(name),
            name,
            directory,
            supplement,
            saved,
        )
    }

    pub fn for_mode(
        map: &Map,
        cfg: Physics,
        mode: Mode,
        name: &str,
        directory: u32,
        supplement: u32,
        mut saved: Vec<Zone>,
    ) -> Result<Self> {
        ensure!(saved.len() <= MAX_ZONES, "too many zones");
        // Old in-game edits could replace an authored stage with the
        // checkpoint at the preceding launch. Isolate that track, never
        // splice or waive a gate in a running attempt. Require a complete
        // native route with the same stages and preserve movement policy.
        if cfg.revision == SimRevision::V2
            && let Some(stage) = coincident_gate(&saved).copied()
        {
            let track = stage.track;
            let movement = saved
                .iter()
                .filter(|z| z.track == track && z.kind.movement())
                .copied()
                .collect();
            let native = Self::for_mode(map, cfg, mode, name, directory, supplement, movement)?;
            let original = native
                .track(track)
                .filter(|c| c.complete)
                .context("checkpoint coincides with stage; repair saved zones")?;
            let old = saved
                .iter()
                .filter(|z| z.track == track && z.kind == ZoneKind::Stage);
            ensure!(
                stage.spawn.is_some()
                    && saved.iter().any(|z| z.track == track
                        && z.kind == ZoneKind::Stage
                        && z.number.checked_add(1) == Some(stage.number)
                        && z.bounds.overlaps(stage.bounds))
                    && saved
                        .iter()
                        .filter(|z| z.track == track && z.kind == ZoneKind::Checkpoint)
                        .count()
                        == 1
                    && saved
                        .iter()
                        .filter(|z| z.track == track && z.kind == ZoneKind::Finish)
                        .all(|z| original
                            .zones
                            .iter()
                            .any(|n| n.volume() == z.volume() && n.bounds == z.bounds))
                    && old.clone().count()
                        == original
                            .zones
                            .iter()
                            .filter(|z| z.kind == ZoneKind::Stage)
                            .count()
                    && old.into_iter().all(|z| original
                        .zones
                        .iter()
                        .any(|n| n.volume() == z.volume()
                            && (n.bounds != z.bounds) == (z.volume() == stage.volume()))),
                "ambiguous saved checkpoint and stage; repair saved zones"
            );
            saved.retain(|z| z.track != track);
            let mut other = Self::compile(map, cfg, mode, supplement, Source::Saved, saved)?.tracks;
            other.retain(|c| c.track != track);
            other.push(original.clone());
            other.sort_unstable_by_key(|c| c.track);
            eprintln!(
                "{name} track {track}: conflicting checkpoint and stage {}, using the complete authored route in memory",
                stage.number
            );
            return Ok(Self::assemble(Source::Recovered, other));
        }
        let mut names = BTreeMap::new();
        let editing = saved.iter().any(|z| !z.kind.movement());
        let (source, mut zones) = if editing {
            (Source::Saved, std::mem::take(&mut saved))
        } else if let Some(data) = local::profile(name, directory) {
            (Source::Local, parse(data)?)
        } else {
            let discovered = discover(map)?;
            names = discovered.bonuses;
            let zones = discovered.zones;
            let timer = zones.iter().any(|z| z.kind == ZoneKind::Finish);
            (if timer { Source::Map } else { Source::Practice }, zones)
        };
        if source != Source::Saved && cfg.revision == SimRevision::V2 {
            for z in &mut zones {
                if z.kind != ZoneKind::Start || z.meta.phys_clamp > 0. {
                    continue;
                }
                let launch = mode == Mode::Surf
                    && source == Source::Map
                    && map.launch_at(z.bounds, cfg.body.hull(false));
                if !launch {
                    z.meta.phys_clamp = start_cap(cfg, mode, z.speed_limit);
                }
            }
        }
        zones.extend(saved);
        let mut courses = Self::compile(map, cfg, mode, supplement, source, zones)?;
        for (name, id) in names {
            if name.len() <= 32
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                && let Some(track) = courses.tracks.iter_mut().find(|t| t.track == id)
            {
                track.name = Some(name.into());
            }
        }
        Ok(courses)
    }

    pub(super) fn bonus_id(&self, input: &str) -> Result<u16> {
        self.tracks
            .iter()
            .find(|t| {
                t.track != 0
                    && (input.parse::<u16>().ok() == Some(t.track)
                        || t.name
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case(input)))
            })
            .map(|t| t.track)
            .context("No such bonus. Use !bonuses")
    }

    pub fn compile(
        map: &Map,
        cfg: Physics,
        mode: Mode,
        supplement: u32,
        source: Source,
        mut zones: Vec<Zone>,
    ) -> Result<Self> {
        ensure!(zones.len() <= MAX_ZONES, "too many zones");
        if source == Source::Saved && cfg.revision == SimRevision::V2 {
            ensure!(
                coincident_gate(&zones).is_none(),
                "place checkpoint and stage gates in separate volumes"
            );
        }
        zones.sort_unstable_by_key(|z| z.volume());
        ensure!(
            zones
                .windows(2)
                .all(|pair| pair[0].volume() != pair[1].volume()),
            "duplicate zone number"
        );
        let mut grouped: BTreeMap<u16, Vec<Zone>> = BTreeMap::new();
        grouped.insert(0, vec![]);
        let mut seen = std::collections::BTreeSet::new();
        for z in zones {
            z.validate()?;
            if z.brush != 0 {
                ensure!(seen.insert(z.brush), "repeated brush {}", z.brush);
                if source == Source::Saved {
                    ensure!(
                        map.markers
                            .iter()
                            .any(|m| m.entity == u32::from(z.brush) && m.bounds == z.bounds),
                        "map brush {} does not match saved bounds",
                        z.brush
                    );
                }
            }
            let group = grouped.entry(z.track).or_default();
            if z.branch != 0 {
                ensure!(
                    group.last().is_some_and(|prior| prior.key() == z.key() && prior.branch + 1 == z.branch),
                    "alternate gate {} has no preceding volume", z.number
                );
            }
            group.push(z);
        }
        let io = MapState::default();
        let world = map.world(&io);
        let initial_io = map.initial_spawn_io(cfg);
        let mut tracks = vec![];
        for (track, mut zones) in grouped {
            let mut models = vec![];
            let inferred_limit = source == Source::Map
                && zones.iter().filter(|z| z.kind == ZoneKind::Start).all(|z| {
                    map.markers
                        .iter()
                        .any(|m| m.entity == u32::from(z.brush) && m.kind == MarkerKind::Trigger)
                });
            for (i, zone) in zones.iter_mut().enumerate() {
                let model = map
                    .collision
                    .brush_model(zone.bounds, TRIGGER, u32::from(zone.brush))
                    .filter(|model| !model.is_box(zone.bounds));
                if model.is_none() {
                    ensure!(
                        source != Source::Saved || zone.brush == 0,
                        "missing saved brush {}",
                        zone.brush
                    );
                    zone.brush = 0;
                }
                if source == Source::Map
                    && let Some(p) = zone.spawn
                {
                    zone.spawn = Some(stable_spawn(
                        map,
                        cfg,
                        &initial_io,
                        &world,
                        zone.bounds,
                        model.as_ref(),
                        p,
                    ));
                }
                if model.is_some() {
                    models.resize_with(i, || None);
                    models.push(model);
                }
            }
            let (spawn, spawn_tier) =
                spawn::resolve(map, cfg, &initial_io, source, track, &zones, &models)?;
            let (gates, stages) = timing_gates(&zones);
            let complete = zones.iter().any(|z| z.kind == ZoneKind::Start)
                && zones.iter().any(|z| z.kind == ZoneKind::Finish);
            let rules = Arc::new(if mode == Mode::Bhop && cfg.revision == SimRevision::V2 {
                CourseRules::compile_bhop(map, cfg, track, spawn, inferred_limit, zones)?
            } else {
                CourseRules::compile(map, track, spawn, inferred_limit, zones)?
            });
            let manifest = carve_sim::RulesManifest {
                physics: cfg,
                style: carve_sim::Style::Normal,
                course: rules.digest(),
            };
            let fingerprint = wire_id(manifest, supplement);
            tracks.push(Course {
                spawn_tier,
                name: None,
                rules,
                manifest,
                gates,
                stages,
                complete,
                fingerprint,
            });
        }
        Ok(Self::assemble(source, tracks))
    }

    #[cfg(test)]
    pub(super) fn recorded(main: Course) -> Self {
        Self::assemble(Source::Saved, vec![main])
    }

    fn assemble(source: Source, tracks: Vec<Course>) -> Self {
        // The BTreeMap above supplies canonical ascending track order.
        use sha2::{Digest, Sha256};
        let mut layout = Sha256::new();
        layout.update(b"carve/14/course-set");
        for course in &tracks {
            layout.update(course.track.to_le_bytes());
            layout.update(course.digest());
        }
        Self {
            source,
            tracks,
            layout_digest: layout.finalize().into(),
        }
    }
}

/// Keep the mapper's original entry and drop height whenever the floor
/// below it can hold a standing runner. A trigger center may be over a pit,
/// on a boost or inside a pillar. Only inferred starts may move, and only
/// within the original box. A genuine airborne gate keeps its original pose.
pub(super) fn stable_spawn(
    map: &Map,
    cfg: Physics,
    initial_io: &MapState,
    world: &impl TraceWorld,
    bounds: Bounds,
    model: Option<&BrushModel>,
    pose: Pose,
) -> Pose {
    resolve_spawn(map, cfg, initial_io, world, bounds, model, pose, false)
}

/// Place an auto-computed box spawn cleanly on the verified floor inside `bounds`
/// rather than leaving it suspended at `bounds.center()`.
pub(super) fn floor_spawn(
    map: &Map,
    cfg: Physics,
    initial_io: &MapState,
    world: &impl TraceWorld,
    bounds: Bounds,
    pose: Pose,
) -> Pose {
    resolve_spawn(map, cfg, initial_io, world, bounds, None, pose, true)
}

#[allow(clippy::too_many_arguments)]
fn resolve_spawn(
    map: &Map,
    cfg: Physics,
    initial_io: &MapState,
    world: &impl TraceWorld,
    bounds: Bounds,
    model: Option<&BrushModel>,
    pose: Pose,
    ground_inside: bool,
) -> Pose {
    let hull = cfg.body.hull(false);
    let floor_at = |top: Vec3| {
        let floor = world.trace(
            top,
            top.with_z(bounds.min.z - hull.max.z),
            hull,
            carve_sim::PLAYER_SOLID,
        );
        if floor.start_solid
            || floor.normal.z < 0.7
            || !bounds.overlaps(hull.translated(floor.end))
            || (ground_inside && !bounds.contains(floor.end))
            || model.is_some_and(|m| !m.overlaps(floor.end, hull))
            || world
                .trace(floor.end, floor.end, hull, carve_sim::PLAYER_SOLID)
                .hit()
        {
            return None;
        }
        // Use the real per-runner I/O to distinguish a stable platform
        // from an enabled teleporter, push volume or invisible reset.
        let mut io = initial_io.clone();
        let mut player = Pose {
            position: floor.end,
            ..pose
        }
        .spawn();
        let cmd = player.look();
        for _ in 0..3 {
            let step = map.step(&cfg, &mut player, &mut io, cmd);
            if step.teleported
                || step.died
                || step.overflow
                || !player.grounded()
                || player.velocity != Vec3::ZERO
                || player.base_velocity != Vec3::ZERO
            {
                return None;
            }
        }
        Some(floor.end)
    };
    if !world
        .trace(pose.position, pose.position, hull, carve_sim::PLAYER_SOLID)
        .hit()
        && model.is_none_or(|m| m.overlaps(pose.position, hull))
        && let Some(position) = floor_at(pose.position)
    {
        return if ground_inside {
            Pose { position, ..pose }
        } else {
            pose
        };
    }
    let center = bounds.center();
    let extent = bounds.half_size();
    // Try the closest axial offsets first, before moving towards a corner.
    for fraction in [0., 0.5, 0.8, 0.96] {
        for (x, y) in [
            (0., -1.),
            (0., 1.),
            (-1., 0.),
            (1., 0.),
            (-1., -1.),
            (1., -1.),
            (-1., 1.),
            (1., 1.),
        ] {
            for z in [0.75, 0., -0.75] {
                let top = center + extent * Vec3::new(x * fraction, y * fraction, z);
                if let Some(position) = floor_at(top) {
                    // Zero degrees is itself a valid mapper-provided bearing.
                    return Pose { position, ..pose };
                }
            }
            if fraction == 0. {
                break;
            }
        }
    }
    pose
}

// Truncated only for the transient display cache. Durable boards use
// the full manifest and collision digests.
fn wire_id(manifest: carve_sim::RulesManifest, supplement: u32) -> u64 {
    let digest = manifest.digest();
    u64::from_le_bytes(std::array::from_fn(|i| digest[i])) ^ u64::from(supplement)
}

fn destination_near(map: &Map, at: Vec3, allowed: impl Fn(&Marker) -> bool) -> Option<&Marker> {
    map.markers
        .iter()
        .filter(|m| m.kind.is_destination() && allowed(m))
        .min_by(|a, b| {
            (a.kind == MarkerKind::Target)
                .cmp(&(b.kind == MarkerKind::Target))
                .then_with(|| {
                    a.pose
                        .position
                        .distance_squared(at)
                        .total_cmp(&b.pose.position.distance_squared(at))
                })
                .then(a.entity.cmp(&b.entity))
        })
}

fn preferred(map: &Map, track: u16, allowed: impl Fn(Pose) -> bool) -> Option<Pose> {
    let bonus = format!("bonus{track}");
    map.markers
        .iter()
        .filter(|m| m.kind.is_destination())
        .filter_map(|m| {
            let rank = if track == 0 {
                [
                    "stage1", "s_1", "stage_1", "s1", "mapstart", "start", "tele1", "tele_1",
                    "td_start",
                ]
                .iter()
                .position(|&n| n == m.name.as_ref())?
            } else if m.name.as_ref() == bonus {
                0
            } else {
                return None;
            };
            allowed(m.pose).then_some(((m.kind == MarkerKind::Target, rank), m.pose))
        })
        .min_by_key(|v| v.0)
        .map(|v| v.1)
}

/// Shared by the authoritative editor and the local draft. Zero clamp
/// means a timer-only rule.
pub fn limits(text: &str) -> Result<(f32, f32)> {
    let (a, b) = text.split_once('/').unwrap_or((text, "0"));
    let pair = (a.parse::<f32>()?, b.parse::<f32>()?);
    ensure!(
        (0.0..=1e6).contains(&pair.0) && (0.0..=1e6).contains(&pair.1),
        "bad speed limit"
    );
    Ok(pair)
}

pub fn zone_kind(name: &str) -> Result<ZoneKind> {
    Ok(match name {
        "start" => ZoneKind::Start,
        "end" | "finish" => ZoneKind::Finish,
        "stage" => ZoneKind::Stage,
        "cp" | "checkpoint" => ZoneKind::Checkpoint,
        "autobhop" => ZoneKind::AutoBhop,
        "nobhop" => ZoneKind::NoBhop,
        "antiprespeed" => ZoneKind::AntiPrespeed,
        _ => bail!("expected start, end, stage, cp, autobhop, nobhop or antiprespeed"),
    })
}

/// The common two-way Hammer labels are A and B. The explicit decimal
/// suffix is a zero-based index for imported layouts with more paths.
pub fn gate_id(s: &str) -> Result<(u16, u16)> {
    if let Some((n, branch)) = s.split_once('.') {
        return Ok((n.parse()?, branch.parse()?));
    }
    if let Some(n) = s.strip_suffix(['a', 'A']) {
        return Ok((n.parse()?, 0));
    }
    if let Some(n) = s.strip_suffix(['b', 'B']) {
        return Ok((n.parse()?, 1));
    }
    Ok((s.parse()?, 0))
}

/// Native zone text is intentionally a small import format, not a script.
pub fn parse(input: &str) -> Result<Vec<Zone>> {
    ensure!(input.len() <= 512 * 1024, "zone text too large");
    let mut zones = vec![];
    for (i, line) in input.lines().enumerate() {
        let line = line.split_once('#').map_or(line, |(s, _)| s).trim();
        if line.is_empty() {
            continue;
        }
        let words = line.split_ascii_whitespace().take(16).collect::<Vec<_>>();
        ensure!(
            matches!(words.len(), 10 | 15),
            "zone line {} needs 10 or 15 values",
            i + 1
        );
        let point = |i: usize| -> Result<Vec3> {
            Ok(Vec3::new(
                words[i].parse()?,
                words[i + 1].parse()?,
                words[i + 2].parse()?,
            ))
        };
        let spawn = if words.len() == 15 {
            Some(Pose {
                position: point(10)?,
                pitch: words[13].parse()?,
                yaw: words[14].parse()?,
            })
        } else {
            None
        };
        let (number, branch) = gate_id(words[2])?;
        let (limit, clamp) = words[9].split_once('/').unwrap_or((words[9], "0"));
        let z = Zone {
            meta: carve_sim::game::ZoneMeta {
                phys_clamp: clamp.parse()?,
                ..Default::default()
            },
            brush: 0,
            branch,
            track: words[0].parse()?,
            kind: zone_kind(words[1])?,
            number,
            bounds: Bounds::new(point(3)?, point(6)?),
            speed_limit: limit.parse()?,
            spawn,
        };
        z.validate()
            .with_context(|| format!("zone line {}", i + 1))?;
        ensure!(zones.len() < MAX_ZONES, "too many zones");
        zones.push(z);
    }
    Ok(zones)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ZoneKind::*;
    use discovery::brush_name;

    #[test]
    fn recognized_volume_patterns_are_not_substring_guesses() {
        for name in [
            "mapstart",
            "tm_startzone_left",
            "stage1_start",
            "zone_map_start",
            "main_start",
        ] {
            assert_eq!(brush_name(name), Some((0, Start, 0)), "{name}");
        }
        for name in ["b3e", "bonus3_end", "zone_b3_end", "end_b3", "b3_endzone"] {
            assert_eq!(brush_name(name), Some((3, Finish, 0)), "{name}");
        }
        assert_eq!(brush_name("s7s"), Some((0, Stage, 7)));
        assert_eq!(brush_name("map_cp2"), Some((0, Checkpoint, 2)));
        for name in [
            "autohop_zone",
            "music_start",
            "startsound",
            "tm_s0s",
            "s1startx",
        ] {
            assert_eq!(brush_name(name), None);
        }
    }

    #[test]
    fn local_profiles_and_import_bounds() -> Result<()> {
        let mut known = std::collections::BTreeSet::new();
        for &(name, id, data) in local::COURSES {
            assert!(known.insert((name, id)), "{name}");
            assert!(local::profile(name, id ^ 1).is_none());
            assert!(local::profile(&name.to_ascii_uppercase(), id).is_some());
            let zs = parse(data).with_context(|| name)?;
            let mut volumes = std::collections::BTreeSet::new();
            for z in &zs {
                assert!(volumes.insert(z.volume()), "{name}: {z:?}");
                if matches!(z.kind, Start | Stage) {
                    assert!(
                        z.bounds.contains(z.spawn.context(name)?.position),
                        "{name}: {z:?}"
                    );
                }
                for kind in [Start, Finish] {
                    assert!(
                        zs.iter().any(|a| a.track == z.track && a.kind == kind),
                        "{name}: incomplete track {}",
                        z.track
                    );
                }
            }
            let manifest = carve_sim::RulesManifest {
                physics: Physics::BHOP,
                style: carve_sim::Style::Normal,
                course: [0; 32],
            };
            let mut other = manifest;
            other.physics.body = carve_sim::Body::Standard;
            assert_ne!(wire_id(manifest, 0), wire_id(other, 0));
        }
        for bad in [
            "0 start 0 1 1 1 0 0 0 350",
            "0 loop 1 0 0 0 1 1 1 0",
            "0 start 0 NaN 0 0 1 1 1 350",
            "4 cp",
        ] {
            assert!(parse(bad).is_err());
        }
        Ok(())
    }
}
