//! Course policy. Explicit saved zones take precedence over local profiles
//! and named map volumes. A guessed spawn never invents a finish line.
use anyhow::{Context, Result, bail, ensure};
use carve_db::{MAX_ZONES, Zone, ZoneKind};
use carve_sim::{
    Bounds, Physics, TraceWorld, Vec3,
    game::{Map, MapState, Marker, MarkerKind, Pose},
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Saved,
    Local,
    Map,
    Practice,
}

#[derive(Clone, Debug)]
pub struct Course {
    pub track: u16,
    pub spawn: Pose,
    pub zones: Vec<Zone>,
    /// Indices of required intermediate zones, in traversal order.
    pub gates: Vec<usize>,
    pub stages: u16,
    pub complete: bool,
    pub fingerprint: u64,
}

impl Course {
    pub fn starting(&self, position: Vec3, hull: Bounds) -> bool {
        self.zones
            .iter()
            .any(|z| z.kind == ZoneKind::Start && z.bounds.overlaps(hull.translated(position)))
    }
}

pub struct Courses {
    pub source: Source,
    pub tracks: Vec<Course>,
}

impl Courses {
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
        let local = match (name, directory) {
            ("bhop_lego2", 0xa5caf7be) => Some(include_str!("../courses/bhop_lego2.zones")),
            ("bhop_octagon", 0xcac91f69) => Some(include_str!("../courses/bhop_octagon.zones")),
            _ => None,
        };
        let (source, zones) = if !saved.is_empty() {
            (Source::Saved, saved)
        } else if let Some(data) = local {
            (Source::Local, parse(data)?)
        } else {
            let zones = discover(map)?;
            let timer = zones.iter().any(|z| z.kind == ZoneKind::Finish);
            (if timer { Source::Map } else { Source::Practice }, zones)
        };
        Self::compile(map, cfg, supplement, source, zones)
    }

    pub fn compile(
        map: &Map,
        cfg: Physics,
        supplement: u32,
        source: Source,
        mut zones: Vec<Zone>,
    ) -> Result<Self> {
        ensure!(zones.len() <= MAX_ZONES, "too many zones");
        zones.sort_unstable_by_key(|z| z.key());
        ensure!(
            zones.windows(2).all(|pair| pair[0].key() != pair[1].key()),
            "duplicate zone number"
        );
        let mut grouped: BTreeMap<u16, Vec<Zone>> = BTreeMap::new();
        grouped.insert(0, vec![]);
        for z in zones {
            z.validate()?;
            grouped.entry(z.track).or_default().push(z);
        }
        let io = MapState::default();
        let world = map.world(&io);
        let hull = cfg.body.hull(false);
        let clear = |p: Pose| {
            !world
                .trace(p.position, p.position, hull, carve_sim::PLAYER_SOLID)
                .hit()
        };
        let mut tracks = vec![];
        for (track, mut zones) in grouped {
            if source == Source::Map {
                for zone in &mut zones {
                    if let Some(p) = zone.spawn
                        && !clear(p)
                        && let Some(place) = clear_floor(&world, zone.bounds, hull)
                    {
                        zone.spawn = Some(Pose {
                            position: place,
                            ..p
                        });
                    }
                }
            }
            let start = zones.iter().find(|z| z.kind == ZoneKind::Start);
            let default = start
                .and_then(|z| z.spawn)
                .filter(|p| clear(*p))
                .or_else(|| {
                    start
                        .map(|z| Pose {
                            position: z.bounds.center(),
                            ..Pose::default()
                        })
                        .filter(|p| clear(*p))
                });
            let inside = |pose: Pose| {
                start.is_none_or(|z| z.bounds.overlaps(hull.translated(pose.position)))
            };
            let spawn = default
                .or_else(|| preferred(map, track, |p| inside(p) && clear(p)))
                .or_else(|| map.spawns.iter().copied().find(|&p| inside(p) && clear(p)))
                .or_else(|| map.spawns.iter().copied().find(|&p| clear(p)))
                .or_else(|| {
                    map.markers
                        .iter()
                        .find(|m| m.kind == MarkerKind::Destination && clear(m.pose))
                        .map(|m| m.pose)
                })
                .context("no clear spawn for this hull")?;
            let mut gates: Vec<usize> = zones
                .iter()
                .enumerate()
                .filter(|(_, z)| matches!(z.kind, ZoneKind::Stage | ZoneKind::Checkpoint))
                .map(|(i, _)| i)
                .collect();
            gates.sort_unstable_by_key(|&i| (zones[i].number, zones[i].kind));
            let stages = gates
                .iter()
                .filter(|&&i| zones[i].kind == ZoneKind::Stage)
                .count() as u16;
            let complete = start.is_some() && zones.iter().any(|z| z.kind == ZoneKind::Finish);
            let fingerprint = rules(cfg, supplement, &zones);
            tracks.push(Course {
                track,
                spawn,
                zones,
                gates,
                stages,
                complete,
                fingerprint,
            });
        }
        Ok(Self { source, tracks })
    }
}

/// A trigger's center can intersect a displacement or a column, even
/// when the box contains ample walkable space. For discovered zones only,
/// look for an unblocked, grounded origin within the same timing volume.
fn clear_floor(world: &impl TraceWorld, bounds: Bounds, hull: Bounds) -> Option<Vec3> {
    let center = bounds.center();
    let extent = bounds.half_size();
    for x in [0., -0.5, 0.5, -0.8, 0.8] {
        for y in [0., -0.5, 0.5, -0.8, 0.8] {
            for z in [0.75, 0., -0.75] {
                let top = center + extent * Vec3::new(x, y, z);
                let floor = world.trace(
                    top,
                    top.with_z(bounds.min.z - hull.max.z),
                    hull,
                    carve_sim::PLAYER_SOLID,
                );
                if floor.normal.z >= 0.7
                    && !floor.start_solid
                    && bounds.overlaps(hull.translated(floor.end))
                    && !world
                        .trace(floor.end, floor.end, hull, carve_sim::PLAYER_SOLID)
                        .hit()
                {
                    return Some(floor.end);
                }
            }
        }
    }
    None
}

fn rules(cfg: Physics, supplement: u32, zones: &[Zone]) -> u64 {
    let mut h = crc32fast::Hasher::new();
    h.update(b"carve-movement-v1");
    h.update(&supplement.to_le_bytes());
    h.update(&(cfg.rate.interval().as_nanos() as u32).to_le_bytes());
    h.update(&[
        cfg.body as u8,
        cfg.autobhop as u8,
        cfg.jump_align as u8,
        cfg.ramp_fix as u8,
    ]);
    for value in [
        cfg.gravity,
        cfg.air_accel,
        cfg.accel,
        cfg.friction,
        cfg.stop_speed,
        cfg.max_velocity,
        cfg.run_speed,
        cfg.jump_impulse,
        cfg.step_size,
    ] {
        h.update(&value.to_le_bytes());
    }
    let physics = h.finalize();
    let mut h = crc32fast::Hasher::new();
    for z in zones {
        h.update(&[z.kind as u8]);
        h.update(&z.number.to_le_bytes());
        h.update(&z.speed_limit.to_le_bytes());
        for v in [z.bounds.min, z.bounds.max] {
            for x in v.to_array() {
                h.update(&x.to_le_bytes());
            }
        }
        if let Some(p) = z.spawn {
            for x in p.position.to_array().into_iter().chain([p.pitch, p.yaw]) {
                h.update(&x.to_le_bytes());
            }
        }
    }
    (u64::from(physics) << 32) | u64::from(h.finalize())
}

fn preferred(map: &Map, track: u16, allowed: impl Fn(Pose) -> bool) -> Option<Pose> {
    let bonus = format!("bonus{track}");
    map.markers
        .iter()
        .filter(|m| m.kind == MarkerKind::Destination)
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
            allowed(m.pose).then_some((rank, m.pose))
        })
        .min_by_key(|v| v.0)
        .map(|v| v.1)
}

fn brush_name(raw: &str) -> Option<(u16, ZoneKind, u16)> {
    use ZoneKind::*;
    // Known Hammer naming families. Do not match arbitrary "start"
    // substrings such as music, damage or autobhop-zone triggers.
    let clean = raw.replace(['_', '-', ' '], "");
    let mut name = clean.as_str();
    for prefix in ["tm", "zone", "map", "main", "timer"] {
        name = name.strip_prefix(prefix).unwrap_or(name);
    }
    for suffix in ["left", "right", "zone", "map", "main", "timer"] {
        name = name.strip_suffix(suffix).unwrap_or(name);
    }
    let mut edge = None;
    for (word, kind) in [
        ("start", Start),
        ("begin", Start),
        ("finish", Finish),
        ("end", Finish),
    ] {
        if let Some(tag) = name.strip_prefix(word).or_else(|| name.strip_suffix(word)) {
            edge = Some(kind);
            name = tag;
            break;
        }
    }
    if name.is_empty() || name == "m" {
        return Some((0, edge?, 0));
    }
    if name == "b" || name == "bonus" {
        return Some((1, edge.unwrap_or(Start), 0));
    }
    let prefix = ["stage", "s", "bonus", "b", "checkpoint", "cp"]
        .into_iter()
        .find(|p| name.starts_with(p))?;
    let rest = name.strip_prefix(prefix)?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let n = rest.get(..digits)?.parse::<u16>().ok()?;
    if n == 0 {
        return None;
    }
    let suffix = rest.get(digits..)?;
    if matches!(prefix, "checkpoint" | "cp") {
        return suffix.is_empty().then_some((0, Checkpoint, n));
    }
    let kind = match (edge, suffix) {
        (Some(k), "") => k,
        (None, "s" | "" | "z") => Start,
        (None, "e") => Finish,
        _ => return None,
    };
    Some(if matches!(prefix, "b" | "bonus") {
        (n, kind, 0)
    } else if kind == Finish {
        (0, Finish, n)
    } else if n == 1 {
        (0, Start, 0)
    } else {
        (0, Stage, n)
    })
}

fn within_volume(map: &Map, m: &Marker) -> Option<Pose> {
    map.markers
        .iter()
        .filter(|d| d.kind == MarkerKind::Destination && m.bounds.contains(d.pose.position))
        .min_by(|a, b| {
            let at = m.bounds.center();
            a.pose
                .position
                .distance_squared(at)
                .total_cmp(&b.pose.position.distance_squared(at))
        })
        .map(|d| d.pose)
}

fn discover(map: &Map) -> Result<Vec<Zone>> {
    use MarkerKind as M;
    let mut zones = vec![];
    let mut authored = std::collections::BTreeSet::new();
    for m in &map.markers {
        if matches!(m.kind, M::Start | M::Finish | M::Stage | M::Checkpoint) {
            let kind = match m.kind {
                M::Start => ZoneKind::Start,
                M::Finish => ZoneKind::Finish,
                M::Stage => ZoneKind::Stage,
                _ => ZoneKind::Checkpoint,
            };
            authored.insert((m.track, kind));
        }
    }
    let mut stage_end = vec![];
    for m in &map.markers {
        let (track, kind, number) = match m.kind {
            M::Start => (m.track, ZoneKind::Start, 0),
            M::Finish => (m.track, ZoneKind::Finish, 0),
            M::Stage => (m.track, ZoneKind::Stage, m.number),
            M::Checkpoint => (m.track, ZoneKind::Checkpoint, m.number),
            M::Trigger => {
                let Some(t) = brush_name(&m.name) else {
                    continue;
                };
                if authored.contains(&(t.0, t.1)) {
                    continue;
                }
                t
            }
            M::Destination => continue,
        };
        ensure!(
            zones.len() + stage_end.len() < MAX_ZONES,
            "too many discovered zones"
        );
        if m.bounds.half_size().min_element() <= 0. {
            continue;
        }
        let spawn = if matches!(kind, ZoneKind::Start | ZoneKind::Stage) {
            Some(
                if m.kind == M::Trigger || m.pose.position == m.bounds.center() {
                    within_volume(map, m).unwrap_or(m.pose)
                } else {
                    m.pose
                },
            )
        } else {
            None
        };
        let speed_limit = if kind == ZoneKind::Start && m.kind == M::Trigger {
            350.
        } else {
            m.speed_limit
        };
        let z = Zone {
            track,
            kind,
            number,
            bounds: m.bounds,
            spawn,
            speed_limit,
        };
        z.validate()?;
        if kind == ZoneKind::Finish && number > 0 {
            stage_end.push(z);
        } else {
            zones.push(z);
        }
    }

    if !zones
        .iter()
        .any(|z| z.track == 0 && z.kind == ZoneKind::Finish)
        && let Some(n) = stage_end.iter().map(|z| z.number).max()
    {
        zones.extend(
            stage_end
                .into_iter()
                .filter(|z| z.number == n)
                .map(|z| Zone { number: 0, ..z }),
        );
    }
    let mut result = Vec::<Zone>::with_capacity(zones.len());
    for mut z in zones {
        if z.kind == ZoneKind::Finish || z.kind == ZoneKind::Start {
            z.number = result
                .iter()
                .filter(|x| x.track == z.track && x.kind == z.kind)
                .count() as u16;
        }
        if !result.iter().any(|known| known.key() == z.key()) {
            result.push(z);
        }
    }
    Ok(result)
}

pub fn zone_kind(name: &str) -> Result<ZoneKind> {
    Ok(match name {
        "start" => ZoneKind::Start,
        "end" | "finish" => ZoneKind::Finish,
        "stage" => ZoneKind::Stage,
        "cp" | "checkpoint" => ZoneKind::Checkpoint,
        _ => bail!("expected start, end, stage or cp"),
    })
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
        let z = Zone {
            track: words[0].parse()?,
            kind: zone_kind(words[1])?,
            number: words[2].parse()?,
            bounds: Bounds::new(point(3)?, point(6)?),
            speed_limit: words[9].parse()?,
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
        for data in [
            include_str!("../courses/bhop_lego2.zones"),
            include_str!("../courses/bhop_octagon.zones"),
        ] {
            let zs = parse(data)?;
            let first = zs[0];
            assert_eq!(first.kind, Start);
            assert!(
                first
                    .bounds
                    .contains(first.spawn.context("spawn")?.position)
            );
            assert_eq!(zs[1].kind, Finish);
            assert_ne!(
                rules(Physics::BHOP, 0, &zs),
                rules(
                    Physics {
                        body: carve_sim::Body::Standard,
                        ..Physics::BHOP
                    },
                    0,
                    &zs
                )
            );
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
