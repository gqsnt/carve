//! The world, live runners and ghosts share the same camera and depth buffer.
//! Each limb or zone edge is one tapered segment. Upload only poses on screen.
mod course;
mod pose;

use super::{DEPTH, Gpu, World};
use crate::{game::Game, scene::Camera};
use bytemuck::{Pod, Zeroable, cast_slice};
use carve_net::PLAYERS;
use carve_sim::Vec3;
use pose::Gait;
use wgpu::{
    util::{BufferInitDescriptor, DeviceExt},
    *,
};

const RUNNERS: usize = PLAYERS + 2;
const RING: u16 = 8;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Part {
    start: [f32; 4],
    end: [f32; 4],
    width: [f32; 4],
    tint: [f32; 4],
}
impl Part {
    fn new(a: Vec3, b: Vec3, r: [f32; 2], side: Vec3, aspect: f32, tint: Vec3, alpha: f32) -> Self {
        Self {
            start: a.extend(r[0]).to_array(),
            end: b.extend(r[1]).to_array(),
            width: side.extend(aspect).to_array(),
            tint: tint.extend(alpha).to_array(),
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
    mesh: Buffer,
    buffer: Buffer,
    parts: Vec<Part>,
    motions: [Gait; RUNNERS],
    pub runners: usize,
    pub zones: usize,
    lines: course::Lines,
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
    pub fn new(gpu: &Gpu, world: &World, format: TextureFormat) -> Self {
        let d = &gpu.device;
        let shader = d.create_shader_module(include_wgsl!("runner.wgsl"));
        let layout = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("Runner view"),
            bind_group_layouts: &[Some(&world.pipeline.frame)],
            immediate_size: 0,
        });
        const INPUT: [VertexAttribute; 4] = vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4
        ];
        let pipeline = d.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("Runners and courses"),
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
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs"),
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
        });
        let mesh = d.create_buffer_init(&BufferInitDescriptor {
            label: Some("Unit tapered cylinder"),
            contents: cast_slice(&indices()),
            usage: BufferUsages::INDEX,
        });
        Self {
            pipeline,
            mesh,
            buffer: stream(d, 128),
            parts: Vec::with_capacity(128),
            motions: [Gait::default(); RUNNERS],
            runners: 0,
            zones: 0,
            lines: course::Lines::default(),
        }
    }
    pub(crate) fn sample(&mut self, game: &Game) {
        let mut ghosts = if game.view.hud.watching.is_some() {
            [None, None]
        } else {
            game.ghosts()
        };
        if ghosts[0] == ghosts[1] {
            ghosts[1] = None;
        }
        let people = ghosts.into_iter().chain(game.peers());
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
    pub fn prepare(&mut self, gpu: &Gpu, game: &Game, cam: Camera, zones: bool) {
        self.parts.clear();
        self.zones = 0;
        self.runners = 0;
        self.sample(game);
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

            self.runners += 1;
            motion.emit(
                &mut self.parts,
                p,
                hull.max.z,
                tint,
                (0.024 * (edge - 3.)).min(0.89),
            );
        }
        if zones {
            self.zones = self.lines.draw(
                &game.arena.map.collision,
                game.zones(),
                cam.eye,
                &mut self.parts,
            );
        }
        if self.visible() {
            let bytes = cast_slice(&self.parts);
            if bytes.len() as u64 > self.buffer.size() {
                self.buffer = stream(&gpu.device, self.parts.len().next_power_of_two());
            }
            gpu.queue.write_buffer(&self.buffer, 0, bytes);
        }
    }
    pub fn visible(&self) -> bool {
        !self.parts.is_empty()
    }
    pub fn draw(&self, pass: &mut RenderPass<'_>, world: &World) {
        if !self.visible() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &world.frame, &[]);
        pass.set_index_buffer(self.mesh.slice(..), IndexFormat::Uint16);
        pass.set_vertex_buffer(0, self.buffer.slice(..));
        pass.draw_indexed(0..u32::from(RING) * 12, 0, 0..self.parts.len() as u32);
    }
}
