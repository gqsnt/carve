//! Geometric checks for every timed volume in real BSPs. These are local
//! witnesses only. A clear path across an edge does not establish a route
//! from the previous checkpoint. Use course_run for full traversals.
mod support;
use anyhow::{Context, Result, ensure};
use carve_bsp::{Bounds, Vec3, collision::TRIGGER};
use carve_db::ZoneKind;
use carve_plugins::courses::{Course, Courses, Source};
use carve_sim::{
    PLAYER_SOLID, Physics, TraceWorld,
    game::{Map, MapState},
};

#[derive(Default)]
struct Sample {
    clear: bool,
    landing: bool,
    entry: bool,
}

impl Sample {
    fn check(&mut self, world: &impl TraceWorld, course: &Course, index: usize, hull: Bounds) {
        let bounds = course.zones[index].bounds;
        self.region(world, course, index, hull, bounds);
        if !self.entry
            && let Some(model) = course.model(index)
        {
            for (bounds, _) in model.parts() {
                self.region(world, course, index, hull, bounds);
                if self.entry {
                    break;
                }
            }
        }
    }

    fn region(
        &mut self,
        world: &impl TraceWorld,
        course: &Course,
        index: usize,
        hull: Bounds,
        bounds: Bounds,
    ) {
        let lo = bounds.min - hull.max;
        let hi = bounds.max - hull.min;
        let inside = |p| course.contains(index, p, hull);
        // Trace from just outside each expanded face through the volume.
        // On compound brushes the first contact can be well past that face.
        for axis in [0, 1, 2] {
            for side in [-1., 1.] {
                for a in [0.5, 0.25, 0.75, 0.125, 0.875, 0.06, 0.94] {
                    for b in [0.5, 0.25, 0.75, 0.125, 0.875, 0.06, 0.94] {
                        let mut frac = Vec3::splat(0.5);
                        frac[(axis + 1) % 3] = a;
                        frac[(axis + 2) % 3] = b;
                        let mut from = lo + (hi - lo) * frac;
                        from[axis] = if side < 0. {
                            lo[axis] - 8.
                        } else {
                            hi[axis] + 8.
                        };
                        // A one-unit portal laid on the floor only admits
                        // feet in the top unit of its expanded interval.
                        // Include half-unit probes inside either boundary.
                        let near = 0.5 / (hi[axis] - lo[axis]);
                        for d in [0.04, 0.25, 0.5, 0.75, 0.96, near, 1. - near] {
                            let mut point = from;
                            point[axis] = lo[axis] + (hi[axis] - lo[axis]) * d;
                            if !inside(point) || world.trace(point, point, hull, PLAYER_SOLID).hit()
                            {
                                continue;
                            }
                            self.clear = true;
                            if !self.entry {
                                // Also approach an inner edge through the hole
                                // of a ring, or from the free space in front of
                                // a wall. Verify the entire reverse approach.
                                let far = world.trace(point, from, hull, PLAYER_SOLID).end;
                                self.entry =
                                    [from, far, point.lerp(far, 0.5)].into_iter().any(|a| {
                                        a.distance_squared(point) >= 1.
                                            && !inside(a)
                                            && !world.trace(a, point, hull, PLAYER_SOLID).hit()
                                    });
                            }
                            if !self.landing {
                                let floor = world.trace(
                                    point,
                                    point - Vec3::Z * (hi.z - lo.z),
                                    hull,
                                    PLAYER_SOLID,
                                );
                                self.landing = floor.hit()
                                    && !floor.start_solid
                                    && floor.normal.z >= 0.7
                                    && inside(floor.end);
                            }
                            if self.landing && self.entry {
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
}

fn main() -> Result<()> {
    let (mut total, mut clear, mut land, mut enter, mut failed) = (0, 0, 0, 0, 0);
    println!(
        "map,source,track,kind,number,branch,standing,contact,landing,entry,spawn,stable,portal"
    );
    for path in std::env::args_os().skip(1) {
        let path = std::path::Path::new(&path);
        let name = path
            .file_stem()
            .and_then(|n| n.to_str())
            .context("bad stem")?;
        let (map, id) = support::level(path, name)?;
        let cfg = Physics::for_map(name);
        let courses = Courses::discover(&map, cfg, name, id, 0, vec![])?;
        let empty = MapState::default();
        let world = map.world(&empty);
        for c in courses.tracks.iter().filter(|c| c.complete) {
            for (i, z) in c.zones.iter().enumerate() {
                let mut s = Sample::default();
                s.check(&world, c, i, cfg.body.hull(false));
                let standing = s.clear;
                if !s.entry || !s.landing {
                    s.check(&world, c, i, cfg.body.hull(true));
                }
                let stable = stable_spawn(&map, cfg, c, i)?;
                let portal = !s.entry && arrives(&map, cfg, c, i)?;
                if courses.source == Source::Local && (!s.clear || !s.entry || !stable) {
                    failed += 1;
                }
                total += 1;
                clear += usize::from(s.clear);
                land += usize::from(s.landing);
                enter += usize::from(s.entry);
                println!(
                    "{name},{:?},{},{:?},{},{},{standing},{},{},{},{},{stable},{portal}",
                    courses.source,
                    c.track,
                    z.kind,
                    z.number,
                    z.branch,
                    s.clear,
                    s.landing,
                    s.entry,
                    z.spawn.is_some()
                );
            }
        }
    }
    eprintln!(
        "{total} volumes, {clear} clear, {land} landings, {enter} clear entries, {failed} failed local checks"
    );
    ensure!(
        total > 0 && failed == 0,
        "missing local course contacts or launches"
    );
    Ok(())
}

fn stable_spawn(map: &Map, cfg: Physics, c: &Course, i: usize) -> Result<bool> {
    let z = c.zones[i];
    let Some(pose) = z.spawn else {
        return Ok(!matches!(z.kind, ZoneKind::Start | ZoneKind::Stage));
    };
    let hull = cfg.body.hull(false);
    let mut p = pose.spawn();
    let mut io = MapState::default();
    if !c.contains(i, p.position, hull)
        || map
            .world(&io)
            .trace(p.position, p.position, hull, PLAYER_SOLID)
            .hit()
    {
        return Ok(false);
    }
    for _ in 0..cfg.rate.ticks(2.) {
        let input = p.look();
        let result = map.step(&cfg, &mut p, &mut io, input);
        ensure!(!result.overflow, "spawn I/O overflow");
        if result.teleported || result.died || !c.contains(i, p.position, hull) {
            return Ok(false);
        }
    }
    Ok(p.grounded())
}

// A sealed arrival room can be an intentional timing volume. Only count
// an arrival when a physically clear sample in the source portal causes
// the actual game to deliver the player inside this gate on the next step.
fn arrives(map: &Map, cfg: Physics, c: &Course, i: usize) -> Result<bool> {
    let hull = cfg.body.hull(false);
    let extent = Vec3::splat(1e6);
    for (brush, target) in map.exits() {
        if !c.contains(i, target.position, hull) {
            continue;
        }
        let Some(model) = map
            .collision
            .brush_model(Bounds::new(-extent, extent), TRIGGER, brush)
        else {
            continue;
        };
        for (bounds, _) in model.parts() {
            for factor in [0., -0.7, 0.7, -0.97, 0.97] {
                let mut p = target.spawn();
                p.position = bounds.center()
                    + Vec3::Z
                        * (factor * (bounds.half_size().z + hull.half_size().z) - hull.center().z);
                let mut io = MapState::default();
                if c.contains(i, p.position, hull)
                    || !model.overlaps(p.position, hull)
                    || map
                        .world(&io)
                        .trace(p.position, p.position, hull, PLAYER_SOLID)
                        .hit()
                {
                    continue;
                }
                let step = map.step(&cfg, &mut p, &mut io, Default::default());
                ensure!(!step.overflow, "portal I/O overflow");
                if step.teleported && !step.died && p.position == target.position {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}
