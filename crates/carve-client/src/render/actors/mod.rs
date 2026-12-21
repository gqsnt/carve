//! The world, live runners and ghosts share the same camera and depth buffer.
//! Each limb or zone edge is one tapered segment. Upload only poses on screen.
mod course;
pub(super) use course::ZONE_KEY;
mod pose;

use super::{DEPTH, Gpu, World};
use crate::{game::Game, scene::Camera};
use bytemuck::{Pod, Zeroable, cast_slice};
use carve_net::{AvatarStyle, VISIBLE_PEERS, tools::GHOSTS};
use carve_sim::Vec3;
use pose::Gait;
use wgpu::{
    util::{BufferInitDescriptor, DeviceExt},
    *,
};

const RUNNERS: usize = VISIBLE_PEERS + GHOSTS;
const TINTS: [[u8; 3]; GHOSTS] = [
    [36, 255, 177],
    [255, 161, 36],
    [56, 155, 255],
    [255, 104, 170],
    [172, 125, 255],
    [95, 235, 248],
];
const RING: u16 = 8;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Part {
    start: [f32; 4],
    end: [f32; 4],
    width: [f32; 4],
    tint: [f32; 4],
    fade_near: f32,
}
impl Part {
    fn new(a: Vec3, b: Vec3, r: [f32; 2], side: Vec3, aspect: f32, tint: Vec3, alpha: f32) -> Self {
        Self {
            start: a.extend(r[0]).to_array(),
            end: b.extend(r[1]).to_array(),
            width: side.extend(aspect).to_array(),
            tint: tint.extend(alpha).to_array(),
            fade_near: 0.,
        }
    }
}
const MINT: Vec3 = Vec3::new(0.06, 1.0, 0.69);
const GOLD: Vec3 = Vec3::new(1.0, 0.58, 0.085);
const BLUE: Vec3 = Vec3::new(0.13, 0.55, 1.0);

fn indices() -> [u16; RING as usize * 12] {
    let mut out = [0; RING as usize * 12];
    for (i, s) in out.as_chunks_mut::<12>().0.iter_mut().enumerate() {
        let a = i as u16;
        let b = (a + 1) % RING;
        s.copy_from_slice(&[
            a,
            b,
            RING + b,
            a,
            RING + b,
            RING + a,
            RING * 2,
            b,
            a,
            RING * 2 + 1,
            RING + a,
            RING + b,
        ]);
    }
    out
}

pub struct Actors {
    pipeline: RenderPipeline,
    translucent: RenderPipeline,
    solid_end: u32,
    pub ghost_count: usize,
    pub(crate) peer_style: AvatarStyle,
    #[cfg(all(test, feature = "audio"))]
    pub(crate) ghost_calls: std::cell::Cell<usize>,
    mesh: Buffer,
    buffer: Buffer,
    parts: Vec<Part>,
    motions: [Gait; RUNNERS],
    pub runners: usize,
    pub zones: usize,
    lines: course::Lines,
    inspector: course::Inspector,
    beams: Vec<crate::scene::Beam>,
}

fn stream(d: &Device, count: usize) -> Buffer {
    d.create_buffer(&BufferDescriptor {
        label: Some("Runner and course poses"),
        size: (count * size_of::<Part>()) as u64,
        usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl Actors {
    #[cfg(all(test, feature = "audio"))]
    pub(crate) fn solid_parts(&self) -> u32 {
        self.solid_end
    }

    pub fn new(
        gpu: &Gpu,
        world: &World,
        format: TextureFormat,
        beams: Vec<crate::scene::Beam>,
    ) -> Self {
        let capacity = 128 + beams.len() + 16;
        let d = &gpu.device;
        let shader = d.create_shader_module(include_wgsl!("runner.wgsl"));
        let layout = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("Runner view"),
            bind_group_layouts: &[Some(&world.pipeline.frame)],
            immediate_size: 0,
        });
        const INPUT: [VertexAttribute; 5] = vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4,4=>Float32
        ];
        let pipeline = |ghost: bool| {
            d.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(if ghost {
                    "Peer ghost silhouettes"
                } else {
                    "Runners and courses"
                }),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(VertexBufferLayout {
                        array_stride: size_of::<Part>() as u64,
                        step_mode: VertexStepMode::Instance,
                        attributes: &INPUT,
                    })],
                },
                primitive: PrimitiveState {
                    cull_mode: Some(Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(!ghost),
                    depth_compare: Some(CompareFunction::Greater),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                fragment: Some(FragmentState {
                    module: &shader,
                    entry_point: Some(if ghost { "fs_ghost" } else { "fs" }),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend: Some(BlendState::ALPHA_BLENDING),
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                multisample: MultisampleState::default(),
                cache: None,
            })
        };
        let mesh = d.create_buffer_init(&BufferInitDescriptor {
            label: Some("Unit tapered cylinder"),
            contents: cast_slice(&indices()),
            usage: BufferUsages::INDEX,
        });
        Self {
            pipeline: pipeline(false),
            translucent: pipeline(true),
            solid_end: 0,
            ghost_count: 0,
            peer_style: AvatarStyle::Solid,
            #[cfg(all(test, feature = "audio"))]
            ghost_calls: Default::default(),
            mesh,
            buffer: stream(d, capacity),
            parts: Vec::with_capacity(capacity),
            beams,
            motions: [Gait::default(); RUNNERS],
            runners: 0,
            zones: 0,
            lines: course::Lines::default(),
            inspector: Default::default(),
        }
    }
    pub(crate) fn sample(&mut self, game: &Game) {
        let people = game.comparisons().into_iter().chain(game.peers());
        let t = (game.ticks as f64 + f64::from(game.fraction()))
            * game.physics.rate.interval().as_secs_f64();
        for (motion, pose) in self.motions.iter_mut().zip(people) {
            if let Some(p) = pose {
                motion.update(p, t, game);
            } else {
                *motion = Gait::default();
            }
        }
    }
    pub fn prepare(
        &mut self,
        gpu: &Gpu,
        game: &Game,
        cam: Camera,
        height: u32,
        ui: &crate::interface::Interface,
    ) {
        self.parts.clear();
        self.zones = 0;
        self.runners = 0;
        self.ghost_count = 0;
        self.sample(game);
        let mut ghosts = arrayvec::ArrayVec::<_, RUNNERS>::new();
        let front = cam.axes().0;
        for (i, motion) in self.motions.iter().enumerate() {
            let Some(p) = motion.last else {
                continue;
            };
            let tint = match i {
                0 => MINT,
                1 => GOLD,
                _ => BLUE.lerp(Vec3::new(0.5, 0.25, 1.), ((i * 5) % 11) as f32 * 0.1),
            };
            let hull = game.physics.body.hull(p.ducked);
            let center = p.position + Vec3::Z * hull.max.z * 0.5;
            let diff = center - cam.eye;
            if diff.dot(front) < -48. || diff.length_squared() > 8192. * 8192. {
                continue;
            }
            let edge = cam
                .eye
                .distance(cam.eye.clamp(p.position + hull.min, p.position + hull.max));
            if edge < 3. {
                continue;
            }

            let style = if let Some(&tint) = TINTS.get(i) {
                AvatarStyle::Ghost {
                    alpha: 165,
                    fade_near: 300,
                    tint,
                }
            } else {
                self.peer_style
            };
            match style {
                AvatarStyle::Hidden => continue,
                AvatarStyle::Ghost {
                    tint,
                    alpha,
                    fade_near,
                } => {
                    if alpha > 0 {
                        ghosts.push((diff.dot(front), i, p, hull.max.z, tint, alpha, fade_near));
                    }
                    continue;
                }
                AvatarStyle::Solid => {}
            }
            self.runners += 1;
            motion.emit(
                &mut self.parts,
                p,
                hull.max.z,
                tint,
                (0.024 * (edge - 3.)).min(0.89),
            );
        }
        for beam in &self.beams {
            course::emit(
                &mut self.parts,
                cam,
                beam.start,
                beam.end,
                [beam.width * 0.5, cam.slope() / height.max(1) as f32],
                beam.color * 1.5,
                beam.alpha,
            );
        }
        if ui.zones_visible() {
            self.zones =
                self.lines
                    .draw(&game.arena.map, game.zones(), cam, height, &mut self.parts);
        }
        self.inspector.draw(game, ui, cam, height, &mut self.parts);
        if let Some((draft, face)) = ui.zone.preview() {
            course::draft(&mut self.parts, cam, height, draft.zone, face);
        }
        self.solid_end = self.parts.len() as u32;
        // A bounded far-to-near sort, stable for equal depth by slot.
        ghosts.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        for (_, i, p, height, tint, alpha, fade) in ghosts {
            let begin = self.parts.len();
            let tint = Vec3::from_array(tint.map(|c| f32::from(c) / 255.));
            self.motions[i].emit(&mut self.parts, p, height, tint, f32::from(alpha) / 255.);
            for part in &mut self.parts[begin..] {
                part.fade_near = f32::from(fade);
            }
            self.ghost_count += 1;
            self.runners += 1;
        }
        if self.visible() {
            let bytes = cast_slice(&self.parts);
            if bytes.len() as u64 > self.buffer.size() {
                self.buffer = stream(&gpu.device, self.parts.len().next_power_of_two());
            }
            gpu.write_buffer(&self.buffer, 0, bytes);
        }
    }
    pub fn visible(&self) -> bool {
        !self.parts.is_empty()
    }
    pub fn ghost_draws(&self) -> usize {
        usize::from(self.parts.len() > self.solid_end as usize)
    }
    pub fn draws(&self) -> usize {
        usize::from(self.solid_end > 0) + self.ghost_draws()
    }
    fn bind(
        &self,
        pass: &mut RenderPass<'_>,
        world: &World,
        parts: &Buffer,
    ) -> std::ops::Range<u32> {
        pass.set_bind_group(0, &world.frame, &[]);
        pass.set_index_buffer(self.mesh.slice(..), IndexFormat::Uint16);
        pass.set_vertex_buffer(0, parts.slice(..));
        0..u32::from(RING) * 12
    }

    /// The software driver can defer compilation until the first visible
    /// fragment. Exercise both variants before any network input is due.
    pub(crate) fn warm(&self, gpu: &Gpu, pass: &mut RenderPass<'_>, world: &World, cam: Camera) {
        let (forward, side, up) = cam.axes();
        let p = cam.eye + forward * 16.;
        let part = Part::new(p - up * 4., p + up * 4., [2.; 2], side, 1., MINT, 1.);
        let probe = gpu.device.create_buffer_init(&BufferInitDescriptor {
            label: Some("Runner pipeline warmup"),
            contents: bytemuck::bytes_of(&part),
            usage: BufferUsages::VERTEX,
        });
        let mesh = self.bind(pass, world, &probe);
        // Draw the translucent variant before the solid one writes depth.
        for pipeline in [&self.translucent, &self.pipeline] {
            pass.set_pipeline(pipeline);
            pass.draw_indexed(mesh.clone(), 0, 0..1);
        }
    }

    pub fn draw(&self, pass: &mut RenderPass<'_>, world: &World) {
        if !self.visible() {
            return;
        }
        let mesh = self.bind(pass, world, &self.buffer);
        if self.solid_end != 0 {
            pass.set_pipeline(&self.pipeline);
            pass.draw_indexed(mesh.clone(), 0, 0..self.solid_end);
        }
        if self.ghost_draws() != 0 {
            pass.set_pipeline(&self.translucent);
            pass.draw_indexed(mesh, 0, self.solid_end..self.parts.len() as u32);
            #[cfg(all(test, feature = "audio"))]
            self.ghost_calls.set(self.ghost_calls.get() + 1);
        }
    }
}
