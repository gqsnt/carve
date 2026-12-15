use super::{DEPTH, gpu::*};
use crate::scene::Pass;
use wgpu::*;

pub(super) struct WorldPipelines {
    pub frame: BindGroupLayout,
    pub layer: BindGroupLayout,
    pub mask: RenderPipeline,
    pub opaque: RenderPipeline,
    pub blend: RenderPipeline,
    pub add: RenderPipeline,
}
impl WorldPipelines {
    pub fn new(device: &Device, format: TextureFormat) -> Self {
        use ShaderStages as Stage;
        let buffer = |ty| BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let filter = BindingType::Sampler(SamplerBindingType::Filtering);
        let frame = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("Camera, materials and lightmap"),
            entries: &[
                layout_entry(
                    0,
                    Stage::VERTEX_FRAGMENT,
                    buffer(BufferBindingType::Uniform),
                ),
                layout_entry(
                    1,
                    Stage::VERTEX,
                    buffer(BufferBindingType::Storage { read_only: true }),
                ),
                layout_entry(2, Stage::FRAGMENT, filtered(TextureViewDimension::D2)),
                layout_entry(3, Stage::FRAGMENT, filter),
                layout_entry(4, Stage::FRAGMENT, filter),
                layout_entry(
                    5,
                    Stage::VERTEX,
                    buffer(BufferBindingType::Storage { read_only: true }),
                ),
                layout_entry(
                    6,
                    Stage::VERTEX,
                    buffer(BufferBindingType::Storage { read_only: true }),
                ),
            ],
        });
        let layer = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("Texture sheet"),
            entries: &[layout_entry(
                0,
                Stage::FRAGMENT,
                filtered(TextureViewDimension::D2Array),
            )],
        });
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("Scene"),
            bind_group_layouts: &[Some(&frame), Some(&layer), Some(&layer)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(include_wgsl!("world.wgsl"));
        let pipeline = |label, mask: bool, blend: Option<BlendState>| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some(if mask { "portal" } else { "vs" }),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: PrimitiveState::default(),
                depth_stencil: Some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(blend.is_none()),
                    depth_compare: Some(CompareFunction::GreaterEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                fragment: Some(FragmentState {
                    module: &shader,
                    entry_point: Some(if mask { "depth" } else { "fs" }),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend,
                        write_mask: if mask {
                            ColorWrites::empty()
                        } else {
                            ColorWrites::ALL
                        },
                    })],
                }),
                multiview_mask: None,
                multisample: MultisampleState::default(),
                cache: None,
            })
        };
        let sum = BlendState {
            color: BlendComponent {
                src_factor: BlendFactor::SrcAlpha,
                dst_factor: BlendFactor::One,
                operation: BlendOperation::Add,
            },
            alpha: BlendComponent::OVER,
        };
        Self {
            frame,
            layer,
            mask: pipeline("Sky portal", true, None),
            opaque: pipeline("World", false, None),
            blend: pipeline("Translucent", false, Some(BlendState::ALPHA_BLENDING)),
            add: pipeline("Additive", false, Some(sum)),
        }
    }
    pub fn select(&self, pass: Pass) -> &RenderPipeline {
        match pass {
            Pass::Mask => &self.mask,
            Pass::Sky | Pass::Opaque => &self.opaque,
            Pass::Blend => &self.blend,
            Pass::Add => &self.add,
        }
    }
}
