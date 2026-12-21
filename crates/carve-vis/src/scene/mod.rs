//! Build render data from a separate client reader. A shaded load never
//! needs a pakfile, a material definition, or a mounted installation.
mod atlas;
mod atmosphere;
pub use atmosphere::{Atmosphere, Beam, Correction, LUT_EDGE};
mod camera;
mod contact;
pub use contact::Contacts;
pub mod cooked;
mod materials;
mod plan;
mod props;
mod proxy;
mod volume;
pub use props::Placement;

use anyhow::{Context, Result, ensure};
use bytemuck::{Pod, Zeroable};
use carve_assets::Assets;
use carve_bsp::{
    Bounds, Bsp, Entities, Entity, Vec3, Visibility,
    surface::{HIDDEN, SKY, SKY_2D},
};
use plan::{Members, Piece};
use std::io::{Read, Seek};

pub use atlas::Atlas;
pub use camera::Camera;
pub use materials::{
    BLEND_SHEETS, Batch, Dimensions, Layer, Library, MaterialRef, Paint, Pass, Semantic, Sheets,
    Stats,
};
pub use plan::{Draw, Plan};

const SKY_BOX: u32 = 1 << 16;
const SKY_WORLD: u32 = 1 << 17;
const ONE_SIDED: u32 = 1 << 19;
// Bits 20..28 encode aggregated translucent slabs. Studio front faces
// are normalized separately, leaving BSP clockwise culling untouched.
const SINGLE_SIDED: u32 = 1 << 28;
const MAX_VERTICES: usize = 3_650_000;
const MAX_INDICES: usize = 18_000_000;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub light: [f32; 2],
    pub normal: [i8; 4],
    pub id: u32,
}

#[derive(Clone, Copy)]
pub struct Fog {
    pub color: Vec3,
    pub start: f32,
    pub end: f32,
    pub density: f32,
}
impl Fog {
    fn new(e: Option<Entity<'_>>) -> Self {
        let Some(e) = e.filter(|e| e.int("fogenable", 0) != 0) else {
            return Self {
                color: Vec3::ONE,
                start: 0.,
                end: 1.,
                density: 0.,
            };
        };
        let start = e.number("fogstart", 0.).clamp(-1e6, 1e6);
        Self {
            color: (e.vector("fogcolor").unwrap_or(Vec3::splat(200.)) / 255.)
                .clamp(Vec3::ZERO, Vec3::ONE)
                .powf(2.2),
            start,
            end: e.number("fogend", 20_000.).clamp(start + 1., 2e6),
            density: e.number("fogmaxdensity", 1.).clamp(0., 1.),
        }
    }
}

pub struct Sky {
    pub name: String,
    pub sun: Vec3,
    pub origin: Vec3,
    pub scale: f32,
    pub area: Option<u16>,
    pub fog: Fog,
    pub world_fog: Fog,
}
impl Sky {
    fn read(e: &Entities, vis: &Visibility) -> Self {
        let find = |class: &str| e.iter().find(|e| e.class() == class);
        let name = e
            .get(0)
            .and_then(|e| e.get("skyname"))
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let camera = find("sky_camera");
        let origin = camera.map_or(Vec3::ZERO, |e| e.origin());
        let area = camera
            .and_then(|_| vis.locate(origin))
            .filter(|l| l.area != 0)
            .map(|l| l.area);
        let sun = find("light_environment").map_or(Vec3::new(-0.2, 0.5, 0.84).normalize(), |e| {
            let yaw = e.angles().y.to_radians();
            let pitch = -e.number("pitch", -45.).to_radians();
            Vec3::new(
                -yaw.cos() * pitch.cos(),
                -yaw.sin() * pitch.cos(),
                pitch.sin(),
            )
        });
        Self {
            name,
            sun,
            origin,
            scale: camera.map_or(1., |e| e.number("scale", 16.).clamp(1., 256.)),
            area,
            fog: Fog::new(camera),
            world_fog: Fog::new(find("env_fog_controller")),
        }
    }
    fn position(&self, p: Vec3) -> Vec3 {
        (p - self.origin) * self.scale
    }
}

#[derive(Default)]
pub struct Counts {
    pub proxies: usize,
    pub faces: usize,
    pub displacements: usize,
    pub sky_faces: usize,
    pub hidden: usize,
    pub hdr: bool,
    pub props: usize,
    pub missing_props: usize,
    pub invalid_props: usize,
    pub model_vertices: usize,
    pub expanded_vertices: usize,
    pub adjusted_uv: usize,
}

/// Dynamic brush placements occupy a prefix of the prop transform table.
/// Their vertices are already in world space at the initial position.
pub struct MovingBrush {
    pub entity: u32,
    pub base: u32,
    pub scale: f32,
    pub previous: Vec3,
    pub rotation: carve_bsp::Mat3,
    pub origin: Vec3,
}

pub struct Scene {
    pub vertices: Vec<Vertex>,
    pub placements: Vec<Placement>,
    pub moving: Vec<MovingBrush>,
    pub plan: Plan,
    pub atlas: Atlas,
    pub library: Library,
    pub sky: Sky,
    pub atmosphere: Atmosphere,
    pub counts: Counts,
}

fn renderable(e: Entity<'_>) -> bool {
    let class = e.class();
    !(class.starts_with("trigger_")
        || class.starts_with("func_areaportal")
        || matches!(
            class,
            "func_ladder"
                | "func_dustmotes"
                | "func_dustcloud"
                | "func_occluder"
                | "func_buyzone"
                | "func_clip_vphysics"
                | "func_noportal_volume"
                | "func_precipitation"
                | "func_fish_pool"
                | "func_friction"
        )
        || e.int("rendermode", 0) == 10
        || (e.int("rendermode", 0) != 0 && e.int("renderamt", 255) == 0))
}

fn parse_rendercolor(e: Entity<'_>) -> [u8; 3] {
    let Some(raw) = e.get("rendercolor") else {
        return [255; 3];
    };
    let mut it = raw.split_whitespace().filter_map(|s| s.parse::<f32>().ok());
    let (Some(r), Some(g), Some(b)) = (it.next(), it.next(), it.next()) else {
        return [255; 3];
    };
    [r, g, b].map(|v| v.round().clamp(0., 255.) as u8)
}

fn entity_blend(e: Entity<'_>) -> Option<(u8, [u8; 3], bool)> {
    let mode = e.int("rendermode", 0);
    if !matches!(mode, 1 | 2 | 5) {
        return None;
    }
    let alpha = e.int("renderamt", 255).clamp(1, 255) as u8;
    let color = if matches!(mode, 1 | 5) {
        parse_rendercolor(e)
    } else {
        [255; 3]
    };
    let additive = mode == 5;
    (additive || alpha < 255 || color != [255; 3]).then_some((alpha, color, additive))
}

fn polygon_normal(
    mesh: &carve_bsp::Geometry,
    face: &carve_bsp::Face,
    rotation: carve_bsp::Mat3,
) -> Option<Vec3> {
    let mut pts = mesh.polygon(face);
    let p0 = pts.next()?;
    let mut prev = pts.next()?;
    let mut area = Vec3::ZERO;
    for p in pts {
        area += (p - p0).cross(prev - p0);
        prev = p;
    }
    let len_sq = area.length_squared();
    (len_sq > 1e-6).then(|| rotation * (area / len_sq.sqrt()))
}

fn water_normal_visible(world_n: Vec3, beneath: bool) -> bool {
    if beneath {
        world_n.z < -0.7
    } else {
        world_n.z > 0.7
    }
}

fn water_face_visible(
    mesh: &carve_bsp::Geometry,
    face: &carve_bsp::Face,
    rotation: carve_bsp::Mat3,
    beneath: bool,
) -> bool {
    let Some(world_n) = polygon_normal(mesh, face, rotation) else {
        return true;
    };
    water_normal_visible(world_n, beneath)
}

fn normal_bytes(n: Vec3, alpha: f32) -> [i8; 4] {
    n.extend(alpha)
        .to_array()
        .map(|x| (x * 127.).round().clamp(-127., 127.) as i8)
}

impl Scene {
    /// Nearest surface per material. Account for instanced geometry and
    /// secondary texture banks before discarding the CPU vertices.
    pub fn spawn_distances(&mut self, eye: Vec3) -> Vec<f32> {
        let mut scores = vec![f32::INFINITY; self.library.entries.len()];
        self.plan.visible.resize(scores.len(), false);
        self.plan.painted.clear();
        for p in &self.plan.pieces {
            let Some(&v) = self.plan.source.get(p.indices.start as usize) else {
                continue;
            };
            let base = p
                .instance
                .checked_sub(props::PROP_START)
                .and_then(|i| self.placements.get((i >> 16) as usize))
                .map_or(0, |x| x.info[0]);
            let Some(vertex) = self.vertices.get(base.saturating_add(v) as usize) else {
                continue;
            };
            if let Some(score) = scores.get_mut((vertex.id & 65535) as usize) {
                self.plan.painted.push(vertex.id as u16);
                let distance = (p.center.distance(eye) - p.radius).max(0.);
                // The sky surrounds every camera. Its projected coverage
                // is independent of the distance to the sky geometry.
                *score = score.min(if vertex.id & SKY_BOX != 0 {
                    -1.
                } else {
                    distance
                });
            }
        }
        scores
    }

    pub fn load(
        bsp: &mut Bsp<impl Read + Seek>,
        mut assets: Option<&mut Assets>,
        limit: u32,
    ) -> Result<Self> {
        let entities = bsp.entities()?;
        let models = bsp.models(&entities)?;
        let surfaces = bsp.surfaces()?;
        let light = bsp.lighting(false)?;
        let mesh = bsp.geometry(light.hdr)?;
        let vis = bsp.visibility(models[0].head, mesh.faces.len())?;
        let sky = Sky::read(&entities, &vis);
        let mut atlas = Atlas::new(&mesh, &surfaces, &light)?;
        let mut counts = Counts {
            hdr: light.hdr,
            ..Counts::default()
        };
        drop(light);
        let mut plan = Plan::new(vis);
        let windows = plan::Windows::read(&entities);
        let mut vertices = Vec::with_capacity(mesh.corners.len().min(MAX_VERTICES));
        let mut library = Library::new(limit);
        let mut moving = Vec::<MovingBrush>::new();
        let mut seen = vec![false; mesh.faces.len()];
        let mut slices = Vec::new();
        for (m, model) in models.iter().enumerate() {
            let brush = model
                .entity
                .filter(|_| m != 0)
                .and_then(|id| entities.get(id));
            if brush.is_some_and(|e| !renderable(e)) {
                continue;
            }
            let blend = brush.and_then(entity_blend);
            // Closed func_water / func_water_analog volumes often wrap all six sides in
            // Water/beneath materials; require both a top upward face and non-upward
            // side/bottom faces so single-plane sheets (horizontal or vertical) are never
            // misclassified as closed volumes.
            let (mut has_top, mut has_side_or_bottom) = (false, false);
            if brush.is_some_and(|e| matches!(e.class(), "func_water" | "func_water_analog")) {
                for fi in model.faces.clone() {
                    if let Some(n) = mesh
                        .faces
                        .get(fi)
                        .and_then(|f| polygon_normal(&mesh, f, model.rotation))
                    {
                        if n.z > 0.7 {
                            has_top = true;
                        } else {
                            has_side_or_bottom = true;
                        }
                        if has_top && has_side_or_bottom {
                            break;
                        }
                    }
                }
            }
            let closed_water_brush = has_top && has_side_or_bottom;
            let gate = brush
                .and_then(|e| windows.closing(e))
                .map_or(0, |distance| plan.gate(model.bounds, distance, true));
            let travel = brush
                .and_then(|e| carve_sim::game::brush_travel(e, model.bounds).map(|d| (e.id, d)));
            let mut active: Option<usize> = None;
            for index in model.faces.clone() {
                let face = mesh.faces.get(index).context("face outside mesh")?;
                ensure!(!seen[index], "ambiguous render face membership");
                seen[index] = true;
                let Some((info, tex)) = surfaces.get(face) else {
                    counts.hidden += 1;
                    continue;
                };
                let portal = info.flags & (SKY | SKY_2D) != 0;
                if !portal
                    && (info.flags & HIDDEN != 0
                        || (tex.name.starts_with("tools/")
                            && !matches!(
                                &*tex.name,
                                "tools/toolsblack"
                                    | "tools/toolswhite"
                                    | "tools/toolsblocklight_color"
                            )))
                {
                    counts.hidden += 1;
                    continue;
                }
                let Some(local_normal) = surfaces.normal(face) else {
                    counts.hidden += 1;
                    continue;
                };
                let normal = model.rotation * local_normal;
                let disp = usize::try_from(face.displacement)
                    .ok()
                    .and_then(|i| mesh.displacements.get(i));
                let n = disp.map_or_else(|| face.corners.len(), |d| d.vertices.len());
                if n < 3 {
                    continue;
                }
                ensure!(
                    vertices.len() + n <= MAX_VERTICES && plan.source.len() + 6 * n <= MAX_INDICES,
                    "mesh budget"
                );
                let mut bounds = Bounds::EMPTY;
                let base = vertices.len() as u32;
                let first = plan.source.len() as u32;
                let leaves = plan.visibility.face(index);
                let is_sky = sky.area.is_some_and(|area| {
                    if !leaves.is_empty() {
                        return leaves.iter().all(|l| l.area == area);
                    }
                    let center = if let Some(d) = disp {
                        model.point(d.vertices[d.vertices.len() / 2].position) + normal
                    } else if m > 0 {
                        model.bounds.center()
                    } else {
                        model.point(mesh.polygon(face).sum::<Vec3>() / n as f32) + normal
                    };
                    plan.visibility
                        .locate(center)
                        .is_some_and(|l| l.area == area)
                });
                // Sky brushes are windows onto the separate backdrop. Write
                // their depth before the local world so distant sections of
                // the course cannot show through them, even with no PVS.
                let (material, batch) = if portal {
                    if is_sky {
                        continue;
                    }
                    (
                        0,
                        Batch {
                            pass: Pass::Mask,
                            primary: 0,
                            secondary: 0,
                        },
                    )
                } else {
                    let mut material =
                        library.resolve(assets.as_deref_mut(), &tex.name, tex.reflectivity)?;
                    let mut surface = library.entries[material as usize];
                    if surface.skip {
                        counts.hidden += 1;
                        continue;
                    }
                    if closed_water_brush
                        && surface.paint.params[2] & 64 != 0
                        && disp.is_none()
                        && !water_face_visible(
                            &mesh,
                            face,
                            model.rotation,
                            surface.paint.params[2] & materials::BENEATH != 0,
                        )
                    {
                        counts.hidden += 1;
                        continue;
                    }
                    if !is_sky
                        && surface.paint.params[2] & 64 == 0
                        && let Some((alpha, color, additive)) = blend
                    {
                        material =
                            library.resolve_entity_blend(material, alpha, color, additive)?;
                        surface = library.entries[material as usize];
                    }
                    let mut batch = surface.batch;
                    if is_sky {
                        batch.pass = Pass::Sky;
                    }
                    (material, batch)
                };
                let mut id = material | if is_sky { SKY_WORLD } else { 0 };
                if batch.pass >= Pass::Blend
                    && disp.is_none()
                    && library.entries[material as usize].paint.params[2] & materials::NO_CULL == 0
                {
                    id |= ONE_SIDED;
                }
                let mut add = |flat: Vec3, local: Vec3, normal: Vec3, alpha: f32| {
                    let p = model.point(local);
                    let p = if is_sky { sky.position(p) } else { p };
                    bounds = bounds.union(Bounds::point(p));
                    vertices.push(Vertex {
                        position: p.to_array(),
                        uv: info.uv(flat, tex),
                        light: atlas.uv(&mesh, index, info, flat),
                        normal: normal_bytes(normal, alpha),
                        id,
                    });
                };
                if let Some(d) = disp {
                    let mut normals = [Vec3::ZERO; 17 * 17];
                    ensure!(n <= normals.len(), "invalid displacement size");
                    for tri in d.triangles() {
                        let [a, b, c] = tri.map(|k| d.vertices[k].position);
                        let mut v = (b - a).cross(c - a);
                        if v.dot(local_normal) < 0. {
                            v = -v;
                        }
                        for k in tri {
                            normals[k] += v;
                            plan.source.push(base + k as u32);
                        }
                    }
                    for (v, n) in d.vertices.iter().zip(normals) {
                        add(
                            v.flat,
                            v.position,
                            model.rotation * n.normalize_or(local_normal),
                            // The BSP reader already normalizes displacement alpha.
                            v.alpha,
                        );
                    }
                    counts.displacements += 1;
                } else {
                    for v in mesh.polygon(face) {
                        add(v, v, normal, 0.);
                    }
                    ensure!(vertices.len() - base as usize == n, "incomplete polygon");
                    for k in 2..n as u32 {
                        plan.source.extend([base, base + k - 1, base + k]);
                    }
                }
                ensure!(bounds.valid(), "invalid face bounds");
                let members = if let Some(e) = brush {
                    let visible = match e.class() {
                        "func_brush" | "func_reflective_glass" => {
                            !e.disabled() || e.int("Solidity", 0) == 2
                        }
                        "func_wall_toggle" => e.flags() & 1 == 0 && !e.disabled(),
                        _ => !e.disabled(),
                    };
                    if visible
                        && batch.pass == Pass::Blend
                        && travel.is_none()
                        && disp.is_none()
                        && matches!(e.class(), "func_illusionary" | "func_brush")
                        && e.get("targetname").is_none()
                        && library.entries[material as usize].paint.tint[3] < 1.
                        && !matches!(
                            library.references[material as usize].semantic,
                            Semantic::Glass | Semantic::Water
                        )
                        && let Some(s) = volume::Slice::new(
                            bounds,
                            plan.pieces.len(),
                            base as usize,
                            &vertices[base as usize..],
                        )
                    {
                        slices.push(s);
                    }
                    Members::Brush {
                        entity: e.id,
                        visible,
                        leaves: 0..0,
                    }
                } else if is_sky || m > 0 || leaves.is_empty() {
                    Members::Free
                } else {
                    Members::Face(index)
                };
                let (instance, padding) = if let Some((entity, distance)) = travel {
                    ensure!(n <= 65536, "large moving brush face");
                    let scale = if is_sky { sky.scale } else { 1. };
                    let slot = if let Some(i) = active
                        && moving[i].scale == scale
                        && vertices.len() - moving[i].base as usize <= 65536
                    {
                        i
                    } else {
                        ensure!(moving.len() < 16384, "too many moving brush instances");
                        let i = moving.len();
                        moving.push(MovingBrush {
                            entity,
                            base,
                            scale,
                            previous: Vec3::ZERO,
                            rotation: carve_bsp::Mat3::IDENTITY,
                            origin: if is_sky { sky.origin } else { Vec3::ZERO },
                        });
                        active = Some(i);
                        i
                    };
                    for v in &mut plan.source[first as usize..] {
                        *v -= moving[slot].base;
                    }
                    (props::PROP_START + ((slot as u32) << 16), distance * scale)
                } else {
                    (0, 0.)
                };
                plan.pieces.push(Piece {
                    gate,
                    instance,
                    batch,
                    center: bounds.center(),
                    radius: bounds.half_size().length() + padding,
                    indices: first..plan.source.len() as u32,
                    members,
                });
                counts.faces += 1;
                counts.sky_faces += usize::from(is_sky);
            }
        }
        atlas.finish();
        drop(mesh);
        drop(surfaces);
        let mut scene = Self {
            placements: moving
                .iter()
                .map(|m| Placement::translated(m.base, Vec3::ZERO))
                .collect(),
            moving,
            vertices,
            plan,
            atlas,
            library,
            sky,
            atmosphere: Atmosphere::read(&entities, counts.hdr, assets.as_deref_mut()),
            counts,
        };
        scene.background(assets.as_deref_mut())?;
        if let Some(assets) = assets.as_deref_mut() {
            scene.props(assets, bsp.static_props()?, &entities)?;
        }
        volume::integrate(&mut slices, &mut scene.plan.pieces, &mut scene.vertices);
        scene.library.finish(assets, &mut scene.plan)?;
        // Some brush shells cover entire volumes with transparent backs.
        // Drop them before leaf indexing, even on a cold streaming frame.
        scene.plan.pieces.retain(|p| {
            if p.instance != 0 || p.batch.pass < Pass::Blend {
                return true;
            }
            let vertex = scene.plan.source[p.indices.start as usize];
            let material = scene.vertices[vertex as usize].id & 65535;
            !scene.library.entries[material as usize].skip
        });
        scene.plan.index_brushes(&scene.vertices);
        scene.plan.pieces.sort_by_key(|p| p.batch);
        scene.library.group_blends(&mut scene.plan);
        Ok(scene)
    }

    pub fn valid_vertex(&self, index: u32) -> bool {
        if index < 1 << 24 {
            return (index as usize) < self.vertices.len();
        }
        let id = (index - (1 << 24)) >> 16;
        self.placements
            .get(id as usize)
            .is_some_and(|item| (((index & 65535) + item.info[0]) as usize) < self.vertices.len())
    }

    fn background(&mut self, mut assets: Option<&mut Assets>) -> Result<()> {
        for (suffix, dir, right) in [
            ("rt", Vec3::X, -Vec3::Y),
            ("lf", -Vec3::X, Vec3::Y),
            ("bk", Vec3::Y, Vec3::X),
            ("ft", -Vec3::Y, -Vec3::X),
            ("up", Vec3::Z, -Vec3::Y),
            ("dn", -Vec3::Z, -Vec3::Y),
        ] {
            let up = right.cross(dir);
            let name = format!("skybox/{}{suffix}", self.sky.name);
            let layer = self
                .library
                .resolve(assets.as_deref_mut(), &name, Vec3::ONE)?;
            let mut batch = self.library.entries[layer as usize].batch;
            batch.pass = Pass::Sky;
            let base = self.vertices.len() as u32;
            for (u, v) in [(0., 0.), (1., 0.), (1., 1.), (0., 1.)] {
                let p = dir + right * (2. * u - 1.) + up * (1. - 2. * v);
                self.vertices.push(Vertex {
                    position: p.to_array(),
                    uv: [u, v],
                    light: [-1.; 2],
                    normal: [0; 4],
                    id: layer | SKY_BOX,
                });
            }
            let first = self.plan.source.len() as u32;
            self.plan
                .source
                .extend([base, base + 1, base + 2, base, base + 2, base + 3]);
            self.plan.pieces.push(Piece {
                gate: 0,
                instance: 0,
                center: Vec3::ZERO,
                radius: f32::MAX,
                indices: first..first + 6,
                batch,
                members: Members::Free,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod water_tests {
    use super::*;

    #[test]
    fn water_face_culling_keeps_top_pair_and_drops_sides_and_bottom() {
        assert!(water_normal_visible(Vec3::Z, false));
        assert!(!water_normal_visible(-Vec3::Z, false));
        assert!(!water_normal_visible(Vec3::X, false));
        assert!(water_normal_visible(-Vec3::Z, true));
        assert!(!water_normal_visible(Vec3::Z, true));
        assert!(!water_normal_visible(Vec3::Y, true));
    }
}
