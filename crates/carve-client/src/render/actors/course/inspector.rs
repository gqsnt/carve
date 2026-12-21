//! Optional, map-local collision geometry. Moving the view within the
//! inner radius never reruns the convex intersections or grows the cache.
use super::{Camera, Map, Part, Vec3, emit, outline};
use crate::{game::Game, interface::Interface};
use carve_bsp::{
    Bounds, Mat3,
    collision::{BrushModel, PLAYERCLIP, TRIGGER},
};
use std::ops::Range;

const RADIUS: f32 = 2048.;
const MARGIN: f32 = 512.;
const MAX_PIECES: usize = 2048;
const MAX_EDGES: usize = 8192;
const MAX_PARTS: usize = 1024;

#[derive(Default)]
pub(in crate::render::actors) struct Inspector {
    center: Option<Vec3>,
    shapes: Vec<Shape>,
    edges: Vec<(Vec3, Vec3)>,
}

struct Shape {
    entity: u32,
    kind: Kind,
    bounds: Bounds,
    edges: Range<usize>,
}

enum Kind {
    Clip,
    Teleport,
    Hurt,
    Push(Vec3),
}

impl Inspector {
    fn rebuild(&mut self, map: &Map, eye: Vec3) {
        self.center = Some(eye);
        self.shapes.clear();
        self.edges.clear();
        let region = Bounds::point(eye).expand(Vec3::splat(RADIUS + MARGIN));
        let mut pieces = Vec::new();
        map.collision
            .visit_brushes(region, PLAYERCLIP | TRIGGER, |b| {
                if pieces.len() < MAX_PIECES
                    && (b.contents & PLAYERCLIP != 0
                        || map.entities.get(b.entity).is_some_and(|e| {
                            matches!(
                                e.class(),
                                "trigger_teleport" | "trigger_hurt" | "trigger_push"
                            )
                        }))
                {
                    pieces.push(b);
                }
            });
        // World clips have no submodel ID. Keep each one separate, but
        // remove interior seams between pieces of the same trigger.
        pieces.sort_unstable_by_key(|b| b.entity);
        let mut work = 2_000_000;
        for group in pieces.chunk_by(|a, b| a.entity != 0 && a.entity == b.entity) {
            let first = group[0];
            let id = first.entity;
            let kind = if first.contents & PLAYERCLIP != 0 {
                Kind::Clip
            } else {
                match map.entities.get(id).map(|e| e.class()) {
                    Some("trigger_teleport") => Kind::Teleport,
                    Some("trigger_hurt") => Kind::Hurt,
                    Some("trigger_push") => {
                        let Some(direction) = map.push_velocity(id).and_then(Vec3::try_normalize)
                        else {
                            continue;
                        };
                        Kind::Push(direction)
                    }
                    _ => continue,
                }
            };
            // Reject excessive plane counts before copying BSP geometry.
            let cost = outline::work(group.iter().map(|b| b.planes.len()));
            if cost > work || self.edges.len() == MAX_EDGES {
                continue;
            }
            let model = BrushModel::from_brushes(group);
            let Ok(edges) = outline::edges(&model, &mut work) else {
                continue;
            };
            if edges.is_empty() || self.edges.len() + edges.len() > MAX_EDGES {
                continue;
            }
            let start = self.edges.len();
            self.edges.extend(edges.into_iter().map(|e| (e.a, e.b)));
            let bounds = group.iter().fold(Bounds::EMPTY, |b, p| b.union(p.bounds));
            self.shapes.push(Shape {
                entity: id,
                kind,
                bounds,
                edges: start..self.edges.len(),
            });
        }
        // Spend a saturated drawing budget on the closest geometry first.
        let distance = |b: Bounds| eye.distance_squared(eye.clamp(b.min, b.max));
        self.shapes
            .sort_unstable_by(|a, b| distance(a.bounds).total_cmp(&distance(b.bounds)));
    }

    pub(in crate::render::actors) fn draw(
        &mut self,
        g: &Game,
        ui: &Interface,
        cam: Camera,
        height: u32,
        parts: &mut Vec<Part>,
    ) {
        let i = ui.inspection(g);
        if !i.clips && !i.triggers && !i.push {
            return;
        }
        let map = &g.arena.map;
        if self
            .center
            .is_none_or(|p| p.distance_squared(cam.eye) > MARGIN * MARGIN)
        {
            self.rebuild(map, cam.eye);
        }
        let limit = parts.len() + MAX_PARTS;
        let scale = 2. * cam.slope() / height.max(1) as f32;
        let io = g.map_state();
        for shape in &self.shapes {
            let color = match shape.kind {
                Kind::Clip if i.clips => Vec3::new(1., 0.045, 0.76),
                Kind::Teleport if i.triggers => Vec3::new(1., 0.05, 0.08),
                Kind::Hurt if i.triggers => Vec3::new(1., 0.5, 0.04),
                Kind::Push(_) if i.push || i.triggers => Vec3::new(0.04, 0.95, 1.),
                _ => continue,
            };
            let (r, t) = if shape.entity != 0
                && let Some(io) = io
            {
                if !map.entity_enabled(io, shape.entity) {
                    continue;
                }
                g.brush_pose(shape.entity, io)
            } else {
                (Mat3::IDENTITY, Vec3::ZERO)
            };
            let b = shape.bounds;
            let eye = r.transpose() * (cam.eye - t);
            if eye.distance_squared(eye.clamp(b.min, b.max)) > RADIUS * RADIUS {
                continue;
            }
            let mut line = |a, b, px| {
                if parts.len() < limit {
                    emit(
                        parts,
                        cam,
                        r * a + t,
                        r * b + t,
                        [0.18, scale * px],
                        color,
                        0.96,
                    );
                }
            };
            if let Kind::Push(dir) = shape.kind {
                let base = b.center();
                let tip = base + dir * 96.;
                let wing = dir.any_orthonormal_vector() * 12.;
                line(base, tip, 2.);
                for side in [wing, -wing, dir.cross(wing), -dir.cross(wing)] {
                    line(tip, tip - dir * 22. + side, 1.6);
                }
            }
            for &(a, b) in &self.edges[shape.edges.clone()] {
                line(a, b, 1.12);
            }
            if parts.len() >= limit {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::InspectCommand;
    use anyhow::Result;
    use carve_sim::game::Phase;

    #[test]
    fn outlines_are_cached_bounded_and_never_draw_over_a_ranked_run() -> Result<()> {
        let mut g = crate::test_level::inspection(0)?;
        let mut ui = Interface::default();
        let mut i = Inspector::default();
        let mut parts = Vec::with_capacity(MAX_PARTS);
        g.view.hud.phase = Phase::Practice;
        let cam = Camera {
            eye: Vec3::new(0., 0., 48.),
            yaw: 0.,
            pitch: 0.,
            fov: 90.,
            aspect: 1.,
        };
        ui.inspect(&g, InspectCommand::Clips);
        i.draw(&g, &ui, cam, 720, &mut parts);
        assert_eq!(parts.len(), 12, "one world clip, disabled clip hidden");
        ui.inspect(&g, InspectCommand::Clips);
        ui.inspect(&g, InspectCommand::Push);
        parts.clear();
        i.draw(&g, &ui, cam, 720, &mut parts);
        assert_eq!(parts.len(), 12 + 5);
        assert_eq!(parts[0].end[1] - parts[0].start[1], -96.);
        ui.inspect(&g, InspectCommand::Clips);
        ui.inspect(&g, InspectCommand::Triggers);
        parts.clear();
        assert_eq!(
            allocation_counter::measure(|| i.draw(&g, &ui, cam, 720, &mut parts)).count_total,
            0
        );
        assert_eq!(parts.len(), 4 * 12 + 5, "push never doubled");
        parts.clear();
        g.view.hud.phase = Phase::Running;
        i.draw(&g, &ui, cam, 720, &mut parts);
        assert!(
            parts.is_empty(),
            "use live stance even before Interface::update"
        );
        g.view.hud.phase = Phase::Practice;
        let far = Camera {
            eye: Vec3::X * 5000.,
            yaw: 180.,
            ..cam
        };
        i.draw(&g, &ui, far, 720, &mut parts);
        assert!(parts.is_empty());
        let mut dense = crate::test_level::inspection(300)?;
        dense.view.hud.phase = Phase::Practice;
        let mut dense_inspector = Inspector::default();
        dense_inspector.draw(&dense, &ui, cam, 720, &mut parts);
        assert_eq!(parts.len(), MAX_PARTS);
        assert!(dense_inspector.edges.len() <= MAX_EDGES);
        Ok(())
    }
}
