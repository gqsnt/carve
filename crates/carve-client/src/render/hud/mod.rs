//! Single overlay draw. Procedural rounded shapes and pixel-aligned glyphs
//! share one instance stream, with no widget tree or platform font lookup.
mod atlas;
mod layout;
pub use layout::scoreboard::ScoreAction;
mod lobby;
#[cfg(test)]
mod qualification;
mod reticle;
mod theme;
use super::{DEPTH, gpu::*, upload::upload};
use crate::{game::Game, interface::Interface};
use anyhow::Result;
use atlas::{Atlas, Face};
use bytemuck::{Pod, Zeroable, cast_slice};
use wgpu::*;

type Color = [u8; 4];

fn plural(n: u32) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn course_name(track: u16, stage: u16) -> arrayvec::ArrayString<16> {
    use std::fmt::Write as _;
    let mut name = arrayvec::ArrayString::new();
    if track > 0 {
        let _ = write!(name, "B{track}");
    } else if stage > 0 {
        let _ = write!(name, "S{stage}");
    } else {
        name.push_str("Main");
    }
    name
}

#[test]
fn shell_labels_distinguish_one_result_linear_staged_and_bonus_courses() {
    assert_eq!([0, 1, 2, 5001].map(plural), ["s", "", "s", "s"]);
    for (track, stage, stages, single_stage, name) in [
        (0, 0, 0, false, "Main"),
        (0, 1, 1, false, "Main"),
        (0, 1, 1, true, "S1"),
        (0, 1, 3, false, "S1"),
        (0, 3, 3, false, "S3"),
        (1, 1, 1, false, "B1"),
        (u16::MAX, 1, 3, false, "B65535"),
    ] {
        let h = carve_net::Readout {
            stages,
            single_stage,
            ..Default::default()
        };
        assert_eq!(course_name(track, h.display_stage(stage)).as_str(), name);
    }
}

const PR_HEADING: &str = "PERSONAL RECORD";
const PR_BUTTON: &str = "Personal record";

#[test]
fn personal_record_labels_agree_and_fit_the_board_button() -> Result<()> {
    assert_eq!(PR_HEADING, "PERSONAL RECORD");
    assert_eq!(PR_BUTTON, "Personal record");
    let atlas = Atlas::new(1., true)?;
    let width: f32 = PR_BUTTON
        .chars()
        .map(|c| atlas.glyph(Face::Body, c).advance)
        .sum();
    assert!(width < 163.);
    Ok(())
}

#[derive(Pod, Zeroable, Clone, Copy)]
#[repr(C)]
struct Quad {
    rect: [f32; 4],
    uv: [f32; 4],
    style: [f32; 4],
    color: Color,
}

const LIMIT: usize = 8192;
const _: () = assert!(size_of::<Quad>() == 52);

pub struct Hud {
    #[cfg(test)]
    pub(crate) calls: std::cell::Cell<u64>,
    #[cfg(test)]
    pub(crate) uploads: u64,
    #[cfg(all(test, feature = "audio"))]
    pub(crate) prepare_ns: u128,
    pipeline: RenderPipeline,
    layout: BindGroupLayout,
    group: BindGroup,
    resolution: Buffer,
    buffer: Buffer,
    atlas: Atlas,
    menu: lobby::MenuOutput,
    data: Vec<Quad>,
    /// Sticky across frames and atlas changes. The buffer length cannot
    /// distinguish an exactly full frame from one that lost primitives.
    dropped: usize,
    viewport: [u32; 2],
    pub logical: [f32; 2],
    prepared_scores: layout::scoreboard::Scores,
    scores: layout::scoreboard::Scores,
    prepared_boxes: crate::interface::studio::Regions,
    /// Studio input must follow the submitted frame, even when a newer
    /// layout was prepared and discarded.
    pub boxes: crate::interface::studio::Regions,
    aspect: Option<f32>,
    multiplier: f32,
}

fn group(
    gpu: &Gpu,
    layout: &BindGroupLayout,
    resolution: &Buffer,
    a: &mut Atlas,
    art: Option<&TextureView>,
) -> BindGroup {
    let size = extent(a.width as u32, a.height as u32);
    let tex = gpu.texture(
        "Glyphs",
        size,
        1,
        TextureFormat::Rg8Unorm,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    );
    upload(gpu, &tex, &a.pixels, size.width * 2, size, 0, 0);
    a.pixels = Vec::new();
    let view = tex.create_view(&Default::default());
    let edge = sampler(&gpu.device, AddressMode::ClampToEdge, 1);
    gpu.device.create_bind_group(&BindGroupDescriptor {
        label: Some("HUD"),
        layout,
        entries: &[
            binding(0, BindingResource::TextureView(&view)),
            binding(1, BindingResource::Sampler(&edge)),
            binding(2, resolution.as_entire_binding()),
            binding(3, BindingResource::TextureView(art.unwrap_or(&view))),
        ],
    })
}

fn overlay_scale(w: u32, h: u32, scale: f32) -> f32 {
    (atlas::scale(w, h) * scale)
        .min(w as f32 / 630.)
        .min(h as f32 / 338.)
        .clamp(0.35, 2.25)
}

impl Hud {
    pub fn new(gpu: &Gpu, format: TextureFormat, size: [u32; 2], multiplier: f32) -> Result<Self> {
        Self::create(gpu, format, size, false, multiplier)
    }
    pub fn menu(gpu: &Gpu, format: TextureFormat, size: [u32; 2]) -> Result<Self> {
        Self::create(gpu, format, size, true, 1.)
    }
    fn create(
        gpu: &Gpu,
        format: TextureFormat,
        size: [u32; 2],
        menu: bool,
        multiplier: f32,
    ) -> Result<Self> {
        let d = &gpu.device;
        let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("HUD"),
            entries: &[
                layout_entry(
                    0,
                    ShaderStages::FRAGMENT,
                    filtered(TextureViewDimension::D2),
                ),
                layout_entry(
                    1,
                    ShaderStages::FRAGMENT,
                    BindingType::Sampler(SamplerBindingType::Filtering),
                ),
                layout_entry(
                    2,
                    ShaderStages::VERTEX,
                    BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                layout_entry(
                    3,
                    ShaderStages::FRAGMENT,
                    filtered(TextureViewDimension::D2),
                ),
            ],
        });
        let pipeline_layout = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("HUD"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = d.create_shader_module(include_wgsl!("overlay.wgsl"));
        if gpu.errors() != 0 {
            eprintln!("{:?}", pollster::block_on(shader.get_compilation_info()));
            gpu.check()?;
        }
        let pipeline=d.create_render_pipeline(&RenderPipelineDescriptor{
            label:Some("HUD"),layout:Some(&pipeline_layout),vertex:VertexState{
                module:&shader,entry_point:Some("vs"),compilation_options:Default::default(),
                buffers:&[Some(VertexBufferLayout{array_stride:size_of::<Quad>() as u64,step_mode:VertexStepMode::Instance,
                    attributes:&vertex_attr_array![0=>Float32x4,1=>Float32x4,2=>Float32x4,3=>Unorm8x4]})]
            },
            primitive:PrimitiveState::default(),depth_stencil:Some(DepthStencilState{
                format:DEPTH,depth_write_enabled:Some(false),depth_compare:Some(CompareFunction::Always),stencil:Default::default(),bias:Default::default()
            }),
            fragment:Some(FragmentState{module:&shader,entry_point:Some("fs"),compilation_options:Default::default(),
                targets:&[Some(ColorTargetState{format,blend:Some(BlendState::ALPHA_BLENDING),write_mask:ColorWrites::ALL})]}),
            multiview_mask:None,multisample:MultisampleState::default(),cache:None
        });
        let resolution = d.create_buffer(&BufferDescriptor {
            label: Some("Overlay scale"),
            size: 16,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let buffer = d.create_buffer(&BufferDescriptor {
            label: Some("Overlay quads"),
            size: (LIMIT * size_of::<Quad>()) as u64,
            usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let art = menu.then(|| super::coast::paint(gpu, size)).transpose()?;
        let aspect = menu.then_some(size[0] as f32 / size[1].max(1) as f32);
        let scale = if menu {
            atlas::menu_scale(size[0], size[1])
        } else {
            overlay_scale(size[0], size[1], multiplier)
        };
        let mut atlas = Atlas::new(scale, menu)?;
        let group = group(gpu, &layout, &resolution, &mut atlas, art.as_ref());
        let mut hud = Self {
            #[cfg(test)]
            calls: Default::default(),
            #[cfg(test)]
            uploads: 0,
            #[cfg(all(test, feature = "audio"))]
            prepare_ns: 0,
            pipeline,
            layout,
            resolution,
            buffer,
            atlas,
            group,
            data: Vec::with_capacity(LIMIT),
            dropped: 0,
            viewport: size,
            logical: [0.; 2],
            prepared_scores: Default::default(),
            scores: Default::default(),
            prepared_boxes: Default::default(),
            boxes: Default::default(),
            menu: lobby::MenuOutput::new(),
            aspect,
            multiplier,
        };
        hud.resize(gpu, size)?;
        gpu.check()?;
        Ok(hud)
    }

    pub(crate) fn sync_viewport(
        &mut self,
        gpu: &Gpu,
        size: [u32; 2],
        multiplier: f32,
    ) -> Result<()> {
        if self.viewport != size || self.multiplier != multiplier {
            self.multiplier = multiplier;
            self.resize(gpu, size)?;
        }
        Ok(())
    }

    pub fn resize(&mut self, gpu: &Gpu, [w, h]: [u32; 2]) -> Result<()> {
        let menu = self.aspect.is_some();
        let scale = if menu {
            atlas::menu_scale(w, h)
        } else {
            overlay_scale(w, h, self.multiplier)
        };
        let ratio = w as f32 / h.max(1) as f32;
        if scale != self.atlas.scale || self.aspect.is_some_and(|a| (a - ratio).abs() > 0.05) {
            let art = menu.then(|| super::coast::paint(gpu, [w, h])).transpose()?;
            self.atlas = Atlas::new(scale, menu)?;
            self.group = group(
                gpu,
                &self.layout,
                &self.resolution,
                &mut self.atlas,
                art.as_ref(),
            );
            self.aspect = menu.then_some(ratio);
        }
        self.viewport = [w, h];
        let (w, h) = (w.max(1) as f32, h.max(1) as f32);
        self.logical = [w / scale, h / scale];
        gpu.write_buffer(&self.resolution, 0, cast_slice(&[2. / w, -2. / h, 0., 0.]));
        #[cfg(test)]
        {
            self.uploads += 1;
        }
        Ok(())
    }

    pub fn prepare(&mut self, gpu: &Gpu, game: &Game, ui: &Interface) {
        self.data.clear();
        let mut canvas = Canvas {
            dropped: &mut self.dropped,
            data: &mut self.data,
            a: &self.atlas,
            size: self.logical,
            halo: true,
            field: None,
        };
        self.prepared_scores = if game.controls.scores {
            layout::scoreboard::Scores::for_game(self.logical, game, ui)
        } else {
            Default::default()
        };
        self.prepared_boxes = Default::default();
        canvas.layout(game, ui, &mut self.prepared_boxes);
        canvas.confirmation(ui.protection.prompt(std::time::Instant::now()));
        self.upload_quads(gpu);
    }
    pub fn score_click(
        &self,
        game: &mut Game,
        point: [f32; 2],
    ) -> Option<layout::scoreboard::ScoreAction> {
        if !game.controls.score_cursor() {
            return None;
        }
        if let Some(next) = self.scores.page_hit(point, game.view.world_epoch) {
            self.turn_scores(game, next);
            return None;
        }
        self.scores.action(point, game.view.world_epoch)
    }
    pub fn turn_scores(&self, game: &mut Game, next: bool) {
        if game.controls.scores {
            self.scores.apply(game, next);
        }
    }
    pub(crate) fn publish_studio(&mut self) {
        self.scores = self.prepared_scores;
        self.boxes = self.prepared_boxes;
    }
    fn upload_quads(&mut self, gpu: &Gpu) {
        #[cfg(test)]
        assert_eq!(self.dropped(), 0, "HUD quad budget exceeded");
        if self.data.is_empty() {
            return;
        }
        gpu.write_buffer(&self.buffer, 0, cast_slice(&self.data));
        #[cfg(test)]
        {
            self.uploads += 1;
        }
    }
    pub fn visible(&self) -> bool {
        !self.data.is_empty()
    }
    pub fn draw(&self, pass: &mut RenderPass<'_>) {
        if !self.visible() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.set_vertex_buffer(0, self.buffer.slice(..));
        pass.draw(0..6, 0..self.data.len() as u32);
        #[cfg(test)]
        self.calls.set(self.calls.get() + 1);
    }
}

struct Canvas<'a> {
    dropped: &'a mut usize,
    halo: bool,
    /// Optional fixed layout bounds for dynamic numeric content.
    field: Option<[f32; 4]>,
    a: &'a Atlas,
    data: &'a mut Vec<Quad>,
    size: [f32; 2],
}

impl Canvas<'_> {
    fn add(&mut self, q: Quad) {
        if self.data.len() < LIMIT {
            self.data.push(q);
        } else {
            *self.dropped = self.dropped.saturating_add(1);
        }
    }
    fn opacity(&mut self, start: usize, opacity: f32) {
        if opacity <= 0. {
            self.data.truncate(start);
        } else if opacity < 1. {
            for q in &mut self.data[start..] {
                q.color = theme::fade(q.color, opacity);
            }
        }
    }
    fn scrim(&mut self, [x, y, w, h]: [f32; 4]) {
        let s = self.a.scale;
        self.add(Quad {
            rect: [(x + w * 0.5) * s, (y + h * 0.5) * s, w * s, h * s],
            uv: [0.; 4],
            style: [-4., 0., 1., 0.],
            color: theme::alpha(theme::BACKDROP, 77),
        });
    }
    fn shape(
        &mut self,
        [x, y, w, h]: [f32; 4],
        radius: f32,
        border: f32,
        angle: f32,
        color: Color,
    ) {
        let s = self.a.scale;
        let (sin, cos) = angle.sin_cos();
        self.add(Quad {
            rect: [(x + w * 0.5) * s, (y + h * 0.5) * s, w * s, h * s],
            uv: [0.; 4],
            style: [radius.min(w.min(h) * 0.5) * s, border * s, cos, sin],
            color,
        });
    }
    fn rect(&mut self, bounds: [f32; 4], radius: f32, color: Color) {
        self.shape(bounds, radius, 0., 0., color);
    }
    fn width(&self, f: Face, s: &str) -> f32 {
        s.chars().map(|c| self.a.glyph(f, c).advance).sum::<f32>() / self.a.scale
    }
    fn text(&mut self, f: Face, s: &str, x: f32, y: f32, color: Color) {
        let scale = self.a.scale;
        let mut pen = x * scale;
        for c in s.chars() {
            let g = self.a.glyph(f, c);
            #[cfg(test)]
            if c != '?'
                && !c.is_whitespace()
                && (g.advance == 0.
                    || g.uv == self.a.glyph(f, '?').uv
                    || g.uv == self.a.glyph(f, '\u{fffd}').uv)
            {
                self.a.missing.set(Some(c));
            }
            let [w, h] = g.size;
            if w * h > 0. {
                let px = (pen + g.offset[0]).round();
                let py = (y * scale + g.offset[1]).round();
                self.add(Quad {
                    rect: [px + w * 0.5, py + h * 0.5, w, h],
                    uv: g.uv,
                    style: [if self.halo { -3. } else { -1. }, 0., 1., 0.],
                    color,
                });
            }
            pen += g.advance;
        }
    }
    fn center(&mut self, f: Face, s: &str, x: f32, y: f32, color: Color) {
        self.text(f, s, x - self.width(f, s) * 0.5, y, color);
    }
    fn right(&mut self, f: Face, s: &str, x: f32, y: f32, color: Color) {
        self.text(f, s, x - self.width(f, s), y, color);
    }
    fn fit<'a>(&self, f: Face, s: &'a str, limit: f32) -> &'a str {
        let mut width = 0.;
        let px = limit * self.a.scale;
        for (i, c) in s.char_indices() {
            width += self.a.glyph(f, c).advance;
            if width > px {
                return &s[..i];
            }
        }
        s
    }
}

pub use layout::Scrub;
