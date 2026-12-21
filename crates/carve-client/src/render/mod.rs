//! Shared offscreen and native GPU resources.
pub mod actors;
mod coast;
mod gpu;
pub mod hud;
mod pipeline;
mod stream;
#[cfg(any(test, feature = "qualification"))]
mod target;
#[cfg(any(test, feature = "qualification"))]
mod timing;
#[cfg(any(test, feature = "qualification"))]
pub(crate) use timing::PassTimer;
mod upload;

use crate::scene::{Camera, Correction, Fog, Paint, Plan, Scene, Sky, Stats};
use anyhow::Result;
use bytemuck::{Pod, Zeroable, bytes_of, cast_slice};
use gpu::{binding, sampler};
use pipeline::WorldPipelines;
use std::time::Duration;
use wgpu::{
    util::{BufferInitDescriptor, DeviceExt},
    *,
};

pub use gpu::Gpu;
#[cfg(any(test, feature = "qualification"))]
pub use target::Target;
#[cfg(any(test, feature = "qualification"))]
pub(crate) use target::opaque_scene;
const DEPTH: TextureFormat = TextureFormat::Depth32Float;

#[repr(C, align(16))]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Frame {
    clip: [[f32; 4]; 4],
    eye: [f32; 4],
    sun: [f32; 4],
    fog: [f32; 4],
    distance: [f32; 4],
    sky_fog: [f32; 4],
    sky_distance: [f32; 4],
    render_flags: [u32; 4],
}
const _: () = assert!(std::mem::offset_of!(Frame, render_flags) % 16 == 0);

impl Frame {
    fn new(camera: Camera, sky: &Sky, exposure: f32, weight: f32, render_flags: [u32; 4]) -> Self {
        let color = |f: Fog| f.color.extend(f.density).to_array();
        let range = |f: Fog| [f.start, (f.end - f.start).recip(), 0., 0.];
        Self {
            clip: camera.matrix().to_cols_array_2d(),
            eye: camera.eye.extend(exposure).to_array(),
            sun: sky.sun.extend(weight).to_array(),
            fog: color(sky.world_fog),
            distance: range(sky.world_fog),
            sky_fog: color(sky.fog),
            sky_distance: range(sky.fog),
            render_flags,
        }
    }
}

pub struct World {
    pub sky: Sky,
    pub plan: Plan,
    pub exposure: f32,
    map_exposure: f32,
    render_flags: [u32; 4],
    correction: Option<Correction>,
    pub(crate) age: Duration,
    pub assets: Stats,
    pub image_bytes: usize,
    pub geometry_bytes: usize,
    pipeline: WorldPipelines,
    stream: stream::Stream,

    indices: Buffer,
    transforms: Buffer,
    moving: Vec<crate::scene::MovingBrush>,
    params: Buffer,
    frame: BindGroup,
    arrays: Vec<BindGroup>,
    blend_sheets: BindGroup,
}

impl World {
    pub fn new(gpu: &Gpu, scene: Scene, format: TextureFormat) -> Result<Self> {
        let mut world = Self::streaming(
            gpu,
            scene,
            format,
            Default::default(),
            carve_bsp::Vec3::ZERO,
        )?;
        // Synchronous path for callers requesting a resident static scene.
        world.age = Duration::MAX;
        while world.pending() {
            world.stream.advance(gpu, &mut world.assets);
            gpu.queue.submit([]);
            gpu.drain()?;
            std::thread::yield_now();
        }
        Ok(world)
    }
    pub fn pending(&self) -> bool {
        self.stream.pending()
    }
    pub fn resident(&self) -> usize {
        self.stream.resident
    }
    pub fn streaming(
        gpu: &Gpu,
        mut scene: Scene,
        format: TextureFormat,
        mut assets: carve_assets::Assets,
        spawn: carve_bsp::Vec3,
    ) -> Result<Self> {
        let distances = scene.spawn_distances(spawn);
        let Scene {
            plan,
            vertices,
            mut placements,
            moving,
            atlas,
            library,
            sky,
            atmosphere,
            ..
        } = scene;
        let d = &gpu.device;
        let pipeline = WorldPipelines::new(d, format);
        gpu.check()?;
        let init = |label, usage, contents| {
            d.create_buffer_init(&BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let buffer = |label, usage, size| {
            d.create_buffer(&BufferDescriptor {
                label: Some(label),
                size,
                usage: usage | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let params = buffer("Camera", BufferUsages::UNIFORM, size_of::<Frame>() as u64);
        let paints: Vec<Paint> = library
            .entries
            .iter()
            .zip(&library.fallback)
            .map(|(m, &tint)| {
                let mut paint = m.paint;
                if paint.params[2] & 3 != 0 {
                    paint.tint = tint;
                    paint.params[2] &= !15;
                }
                paint
            })
            .collect();
        let materials = init(
            "Material table",
            BufferUsages::STORAGE | BufferUsages::COPY_DST,
            cast_slice(&paints),
        );
        if placements.is_empty() {
            placements.push(crate::scene::Placement::zeroed());
        }
        let index_bytes = 4 * plan.capacity();
        let geometry_bytes =
            size_of_val(vertices.as_slice()) + size_of_val(placements.as_slice()) + index_bytes;
        let usage = if moving.is_empty() {
            BufferUsages::STORAGE
        } else {
            BufferUsages::STORAGE | BufferUsages::COPY_DST
        };
        let transforms = init("Placements", usage, cast_slice(&placements));
        let vertex_buffer = init(
            "Static geometry",
            BufferUsages::STORAGE,
            cast_slice(&vertices),
        );
        drop(vertices);
        drop(placements);
        let indices = buffer("Visible indices", BufferUsages::INDEX, index_bytes as u64);
        let wrap = sampler(d, AddressMode::Repeat, 4);
        let clamp = sampler(d, AddressMode::ClampToEdge, 1);
        let light = upload::lightmap(gpu, &atlas);
        let mut image_bytes = atlas.data.len();
        drop(atlas);
        let pixels = atmosphere
            .lut
            .or_else(|| atmosphere.correction.as_ref()?.load(&mut assets));
        let correction = atmosphere.correction.filter(|_| pixels.is_some());
        let lut = upload::lut(gpu, pixels.as_deref(), &mut image_bytes);
        drop(pixels);
        let frame = d.create_bind_group(&BindGroupDescriptor {
            label: Some("World uniforms"),
            layout: &pipeline.frame,
            entries: &[
                binding(0, params.as_entire_binding()),
                binding(1, materials.as_entire_binding()),
                binding(2, BindingResource::TextureView(&light)),
                binding(3, BindingResource::Sampler(&wrap)),
                binding(4, BindingResource::Sampler(&clamp)),
                binding(5, vertex_buffer.as_entire_binding()),
                binding(6, transforms.as_entire_binding()),
                binding(7, BindingResource::TextureView(&lut)),
            ],
        });
        let mut views = Vec::with_capacity(library.groups.len());
        let mut textures = Vec::with_capacity(library.groups.len());
        for group in &library.groups {
            let (texture, view) = upload::array(gpu, group, &mut image_bytes)?;
            textures.push(texture);
            views.push(view);
        }
        let fixed = library.blend_sheets;
        let (stream, stats) =
            stream::Stream::start(assets, library, distances, textures, materials)?;
        let arrays = views
            .iter()
            .map(|view| {
                d.create_bind_group(&BindGroupDescriptor {
                    label: Some("Layered surfaces"),
                    layout: &pipeline.layer,
                    entries: &[binding(0, BindingResource::TextureView(view))],
                })
            })
            .collect();
        let entries: [_; crate::scene::BLEND_SHEETS] = std::array::from_fn(|i| {
            binding(
                i as u32,
                BindingResource::TextureView(&views[usize::from(fixed[i])]),
            )
        });
        let blend_sheets = d.create_bind_group(&BindGroupDescriptor {
            label: Some("Translucent textures"),
            layout: &pipeline.blend_sheets,
            entries: &entries,
        });
        gpu.queue.submit([]);
        gpu.check()?;
        Ok(Self {
            sky,
            plan,
            assets: stats,
            stream,
            image_bytes,
            geometry_bytes,
            pipeline,
            indices,
            transforms,
            moving,
            params,
            frame,
            arrays,
            blend_sheets,
            exposure: atmosphere.exposure,
            map_exposure: atmosphere.exposure,
            render_flags: [0; 4],
            correction,
            age: Duration::ZERO,
        })
    }

    pub(crate) fn set_video(&mut self, video: &crate::config::Video, exposure: f32) {
        self.set_exposure(exposure);
        self.render_flags = [
            u32::from(video.fullbright),
            u32::from(video.no_fog),
            u32::from(video.slope_tint),
            0,
        ];
    }

    pub(crate) fn set_exposure(&mut self, value: f32) {
        self.exposure = if value == crate::config::Video::default().exposure {
            self.map_exposure
        } else {
            value
        };
    }

    pub(crate) fn moved_brushes(&self) -> impl Iterator<Item = (u32, carve_bsp::Vec3)> + '_ {
        self.moving
            .iter()
            .filter(|m| m.previous != carve_bsp::Vec3::ZERO)
            .map(|m| (m.entity, m.previous))
    }

    pub(crate) fn rotated_brushes(&self) -> impl Iterator<Item = (u32, carve_bsp::Mat3)> + '_ {
        self.moving
            .iter()
            .filter(|m| m.rotation != carve_bsp::Mat3::IDENTITY)
            .map(|m| (m.entity, m.rotation))
    }

    pub fn sync_brushes(&mut self, gpu: &Gpu, game: &crate::game::Game) {
        use crate::scene::Placement;
        let Some(io) = game.map_state() else { return };
        self.plan.sync_brushes(&game.arena.map, io);
        for (i, m) in self.moving.iter_mut().enumerate() {
            let (r, shift) = game.brush_pose(m.entity, io);
            let offset = (shift + (r * m.origin - m.origin)) * m.scale;
            if offset != m.previous || r != m.rotation {
                m.previous = offset;
                m.rotation = r;
                let entry = Placement::transformed(m.base, r, offset);
                gpu.write_buffer(
                    &self.transforms,
                    (i * size_of::<Placement>()) as u64,
                    bytes_of(&entry),
                );
            }
        }
    }

    pub(crate) fn correction_weight(&self, eye: carve_bsp::Vec3) -> f32 {
        self.correction
            .as_ref()
            .map_or(0., |c| c.weight(eye, self.age.as_secs_f32()))
    }
    pub fn prepare(&mut self, gpu: &Gpu, camera: Camera) {
        self.stream.advance(gpu, &mut self.assets);
        if self.plan.update(camera) {
            debug_assert!(4 * self.plan.indices.len() as u64 <= self.indices.size());
            gpu.write_buffer(&self.indices, 0, cast_slice(&self.plan.indices));
        }
        let weight = self.correction_weight(camera.eye);
        gpu.write_buffer(
            &self.params,
            0,
            bytes_of(&Frame::new(
                camera,
                &self.sky,
                self.exposure,
                weight,
                self.render_flags,
            )),
        );
    }
    pub fn draw(&self, pass: &mut RenderPass<'_>) {
        pass.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
        pass.set_bind_group(0, &self.frame, &[]);
        let mut stage = None;
        let mut first = u16::MAX;
        let mut second = u16::MAX;
        for draw in &self.plan.draws {
            let batch = draw.batch;
            if stage != Some(batch.pass) {
                pass.set_pipeline(self.pipeline.select(batch.pass));
                if batch.pass >= crate::scene::Pass::Blend {
                    pass.set_bind_group(3, &self.blend_sheets, &[]);
                }
                stage = Some(batch.pass);
            }
            if batch.primary != first {
                first = batch.primary;
                pass.set_bind_group(1, &self.arrays[usize::from(first)], &[]);
            }
            if batch.secondary != second {
                second = batch.secondary;
                pass.set_bind_group(2, &self.arrays[usize::from(second)], &[]);
            }
            pass.draw_indexed(draw.indices.clone(), 0, 0..1);
        }
    }
}

pub fn begin<'a>(
    encoder: &'a mut CommandEncoder,
    color: &TextureView,
    depth: &TextureView,
) -> RenderPass<'a> {
    view_pass(encoder, color, depth, None)
}
pub(crate) fn view_pass<'a>(
    encoder: &'a mut CommandEncoder,
    color: &TextureView,
    depth: &TextureView,
    timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
) -> RenderPass<'a> {
    encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("View"),
        timestamp_writes,
        color_attachments: &[Some(RenderPassColorAttachment {
            view: color,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: LoadOp::Clear(Color::BLACK),
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
            view: depth,
            depth_ops: Some(Operations {
                load: LoadOp::Clear(0.),
                store: StoreOp::Discard,
            }),
            stencil_ops: None,
        }),
        ..Default::default()
    })
}

#[cfg(any(test, feature = "qualification"))]
impl World {
    pub(crate) fn published(&self) -> usize {
        self.stream.published
    }
    pub(crate) fn fallback(&self, gpu: &Gpu, on: bool) {
        self.stream.fallback(gpu, on)
    }
    pub(crate) fn materials(&self) -> usize {
        self.stream.materials()
    }
    pub(crate) fn swap(&self, gpu: &Gpu, i: usize, on: bool) -> bool {
        self.plan.material_in_view(i) && self.stream.swap(gpu, i, on)
    }
}
