//! Original title scene. One static mesh for the course and its checkpoint
//! gates, with a fullscreen triangle for the sky, distant cliffs and water.
//! The menu caches a single resolved image. No game assets or simulation.
mod course;

use super::{
    DEPTH, Gpu,
    gpu::{binding, layout_entry},
};
use anyhow::Result;
use bytemuck::{Pod, Zeroable, cast_slice};
use wgpu::{
    util::{BufferInitDescriptor, DeviceExt},
    *,
};

#[derive(Pod, Zeroable, Clone, Copy)]
#[repr(C)]
struct Vertex {
    position: [f32; 3],
    uv: [f32; 2],
    color: [u8; 4],
    kind: f32,
}

pub(super) fn paint(gpu: &Gpu, [w, h]: [u32; 2]) -> Result<TextureView> {
    let scale = (1920.0 * 1080.0 / (w as f32 * h as f32)).sqrt().min(1.0);
    let width = (scale * w as f32).round().max(1.) as u32;
    let height = (scale * h as f32).round().max(1.) as u32;
    let format = TextureFormat::Rgba8UnormSrgb;
    let d = &gpu.device;
    let vertices = course::generate();
    let count = vertices.len() as u32;
    let vertices = d.create_buffer_init(&BufferInitDescriptor {
        label: Some("Coastline"),
        usage: BufferUsages::VERTEX,
        contents: cast_slice(&vertices),
    });
    let mail = BindingType::Buffer {
        ty: BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("Menu frame"),
        entries: &[layout_entry(0, ShaderStages::VERTEX_FRAGMENT, mail)],
    });
    let frame = d.create_buffer(&BufferDescriptor {
        label: Some("Menu frame"),
        size: 16,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group = d.create_bind_group(&BindGroupDescriptor {
        label: Some("Menu frame"),
        layout: &layout,
        entries: &[binding(0, frame.as_entire_binding())],
    });
    let layout = d.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: Some("Coastline"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let shader = d.create_shader_module(include_wgsl!("coast.wgsl"));
    if gpu.errors() != 0 {
        eprintln!("{:?}", pollster::block_on(shader.get_compilation_info()));
        gpu.check()?;
    }
    let pipeline = d.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("Coastline"),
        layout: Some(&layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[Some(VertexBufferLayout {
                array_stride: size_of::<Vertex>() as u64,
                step_mode: VertexStepMode::Vertex,
                attributes: &vertex_attr_array![0=>Float32x3,1=>Float32x2,2=>Unorm8x4,3=>Float32],
            })],
        },
        primitive: PrimitiveState::default(),
        depth_stencil: Some(DepthStencilState {
            format: DEPTH,
            depth_write_enabled: Some(true),
            depth_compare: Some(CompareFunction::GreaterEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        multisample: MultisampleState {
            count: 4,
            ..Default::default()
        },
        cache: None,
    });
    gpu.check()?;
    let size = super::gpu::extent(width, height);
    let temp = |format| {
        d.create_texture(&TextureDescriptor {
            label: Some("Coast transient MSAA"),
            size,
            mip_level_count: 1,
            sample_count: 4,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TRANSIENT_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default())
    };
    let target = gpu
        .texture(
            "Title art",
            size,
            1,
            format,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
        )
        .create_view(&Default::default());
    let color = temp(format);
    let depth = temp(DEPTH);
    gpu.queue.write_buffer(
        &frame,
        0,
        cast_slice(&[width as f32, height as f32, 0., 0.]),
    );
    let mut encoder = d.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("Coastline"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &color,
                depth_slice: None,
                resolve_target: Some(&target),
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(Operations {
                    load: LoadOp::Clear(0.),
                    store: StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.draw(0..count, 0..1);
    }
    gpu.submit(encoder)?;
    Ok(target)
}
