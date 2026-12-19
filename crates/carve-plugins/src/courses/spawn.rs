use super::*;
use carve_sim::PLAYER_SOLID;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SpawnTier {
    Saved,
    Authored,
    FailureReturn,
    Named,
    Player,
    Practice,
}

/// A candidate can be above the floor, but the fall must be clear
/// and end on stable walkable ground in this runner's collision world.
pub fn supported(map: &Map, cfg: Physics, pose: Pose) -> bool {
    let mut state = MapState::default();
    let hull = cfg.body.hull(false);
    let at = pose.position;
    let down = map
        .world(&state)
        .trace(at, at - Vec3::Z * 1024., hull, PLAYER_SOLID);
    if down.start_solid || down.all_solid || down.fraction >= 1. || down.normal.z < 0.7 {
        return false;
    }
    let mut p = Pose {
        position: down.end,
        ..pose
    }
    .spawn();
    for _ in 0..4 {
        let cmd = p.look();
        let m = map.step(&cfg, &mut p, &mut state, cmd);
        if m.teleported
            || m.died
            || m.block_reset
            || m.overflow
            || !p.grounded()
            || p.velocity != Vec3::ZERO
            || p.base_velocity != Vec3::ZERO
        {
            return false;
        }
    }
    true
}

// Later-stage, finish and bonus destinations never vote. A single
// unrelated teleporter into a lobby does not prove a failure return.
fn first_section(name: &str) -> Option<bool> {
    let s = name.trim();
    if s.is_empty()
        || [
            "bonus",
            "finish",
            "end",
            "winner",
            "progress",
            "next",
            "secret",
            "checkpoint",
            "levelup",
            "victory",
        ]
        .iter()
        .any(|word| s.contains(word))
        || s.strip_prefix('b')
            .is_some_and(|x| x.starts_with(|c: char| c.is_ascii_digit()))
        || s.split(|c: char| !c.is_ascii_digit())
            .any(|n| !n.is_empty() && n.parse::<u32>() != Ok(1))
    {
        return None;
    }
    let n = s.replace([' ', '-', '_'], "");
    Some(
        n.contains("stage1")
            || n.contains("stage01")
            || n == "s1"
            || n == "s01"
            || n == "tele1"
            || n == "tds1"
            || n.contains("firststage"),
    )
}

fn failure_return(map: &Map, allowed: impl Fn(Pose) -> bool) -> Option<Pose> {
    let key = |p: Pose| p.position.to_array().map(f32::to_bits);
    let mut candidates = BTreeMap::new();
    for (entity, target) in map.exits() {
        let Some(source) = map.restart_source(entity) else {
            continue;
        };
        if source.max.z + 32. >= target.position.z {
            continue;
        }
        let size = source.max - source.min;
        if size.x.min(size.y) < 64. || size.x * size.y < 32768. {
            continue;
        }
        let c = candidates.entry(key(target)).or_insert((0usize, target));
        c.0 += 1;
    }
    let mut scores = Vec::new();
    for m in &map.markers {
        if m.kind != MarkerKind::Destination {
            continue;
        }
        let Some(&(votes, pose)) = candidates.get(&key(m.pose)) else {
            continue;
        };
        let Some(first) = first_section(&m.name) else {
            continue;
        };
        let hint = ["start", "fail", "return", "reset", "retry", "main"]
            .iter()
            .any(|word| m.name.contains(word));
        if first || hint || votes >= 2 {
            scores.push((std::cmp::Reverse((first, votes, hint)), m.entity, pose));
        }
    }
    scores.sort_unstable_by_key(|s| (s.0, s.1));
    scores.into_iter().map(|(_, _, p)| p).find(|p| allowed(*p))
}

pub(super) fn resolve(
    map: &Map,
    cfg: Physics,
    source: Source,
    track: u16,
    zones: &[Zone],
    models: &[Option<BrushModel>],
) -> Result<(Pose, SpawnTier)> {
    let hull = cfg.body.hull(false);
    let io = MapState::default();
    let world = map.world(&io);
    let clear = |p: Pose| {
        !world
            .trace(p.position, p.position, hull, PLAYER_SOLID)
            .hit()
    };
    let starts = || {
        zones
            .iter()
            .enumerate()
            .filter(|(_, z)| z.kind == ZoneKind::Start)
    };
    let inside = |i: usize, z: &Zone, p: Pose| {
        z.bounds.overlaps(hull.translated(p.position))
            && models
                .get(i)
                .and_then(Option::as_ref)
                .is_none_or(|m| m.overlaps(p.position, hull))
    };
    let accept = |p: Pose| {
        (starts().next().is_none() || starts().any(|(i, z)| inside(i, z, p)))
            && supported(map, cfg, p)
    };
    for (i, z) in starts() {
        if let Some(p) = z.spawn
            && inside(i, z, p)
            && clear(p)
            && (source != Source::Saved || {
                let floor =
                    world.trace(p.position, p.position - Vec3::Z * 1024., hull, PLAYER_SOLID);
                floor.hit() && !floor.start_solid && floor.normal.z >= 0.7
            })
        {
            return Ok((
                p,
                if source == Source::Saved {
                    SpawnTier::Saved
                } else {
                    SpawnTier::Authored
                },
            ));
        }
    }
    for (i, z) in starts().filter(|(_, z)| z.spawn.is_none()) {
        if let Some(marker) = map
            .markers
            .iter()
            .filter(|m| {
                m.kind == MarkerKind::Destination
                    && m.pose.position.cmpgt(z.bounds.min).all()
                    && m.pose.position.cmplt(z.bounds.max).all()
                    && inside(i, z, m.pose)
                    && supported(map, cfg, m.pose)
            })
            .min_by(|a, b| {
                a.pose
                    .position
                    .distance_squared(z.bounds.center())
                    .total_cmp(&b.pose.position.distance_squared(z.bounds.center()))
            })
        {
            return Ok((marker.pose, SpawnTier::Authored));
        }
    }
    for (i, z) in starts() {
        if z.spawn.is_some() {
            continue;
        }
        let p = Pose {
            position: z.bounds.center(),
            ..Pose::default()
        };
        let p = stable_spawn(
            map,
            cfg,
            &world,
            z.bounds,
            models.get(i).and_then(Option::as_ref),
            p,
        );
        if inside(i, z, p) && supported(map, cfg, p) {
            return Ok((p, SpawnTier::Authored));
        }
    }
    // A one-way start beam can reset an uninitialised runner. For a bonus
    // prefer a stable authored approach immediately beside its gate over
    // the global player lobby. Never synthesize a pose inside the beam.
    if track != 0 {
        for (_, z) in starts() {
            if let Some(m) = map
                .markers
                .iter()
                .filter(|m| m.kind == MarkerKind::Destination)
                .filter(|m| {
                    z.bounds
                        .expand(hull.max * Vec3::new(8., 8., 1.))
                        .contains(m.pose.position)
                })
                .filter(|m| supported(map, cfg, m.pose))
                .min_by(|a, b| {
                    a.pose
                        .position
                        .distance_squared(z.bounds.center())
                        .total_cmp(&b.pose.position.distance_squared(z.bounds.center()))
                })
            {
                return Ok((m.pose, SpawnTier::Authored));
            }
        }
    }
    if starts().next().is_none()
        && let Some(p) = zones
            .iter()
            .filter(|z| z.kind == ZoneKind::Stage && z.number == 1)
            .filter_map(|z| z.spawn)
            .find(|p| accept(*p))
    {
        return Ok((p, SpawnTier::Authored));
    }
    if track == 0
        && let Some(p) = failure_return(map, accept)
    {
        return Ok((p, SpawnTier::FailureReturn));
    }
    if let Some(p) = preferred(map, track, |p| {
        (!map.referenced_destination(p)
            || map
                .exits()
                .any(|(e, t)| t == p && map.restart_source(e).is_some()))
            && accept(p)
    }) {
        return Ok((p, SpawnTier::Named));
    }
    if let Some(p) = map
        .spawns
        .iter()
        .copied()
        .find(|p| accept(*p))
        .or_else(|| map.spawns.iter().copied().find(|p| clear(*p)))
    {
        return Ok((p, SpawnTier::Player));
    }
    let p = starts()
        .filter_map(|(_, z)| z.spawn)
        .find(|p| clear(*p))
        .or_else(|| {
            map.markers
                .iter()
                .filter(|m| {
                    m.kind == MarkerKind::Destination && !map.referenced_destination(m.pose)
                })
                .map(|m| m.pose)
                .find(|p| clear(*p))
        })
        .context("no clear practice spawn for this hull")?;
    Ok((p, SpawnTier::Practice))
}
