use anyhow::{Context, Result, ensure};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use wgpu::*;

/// Clones share the same wgpu device, submission queue and validation counter.
#[derive(Clone)]
pub struct Gpu {
    pub adapter: Adapter,
    pub device: Device,
    pub queue: Queue,
    faults: Arc<AtomicU32>,
}

// The renderer owns the bytes and dispatch. wgpu owns allocation of
// the staging region inside Queue::write_buffer. Measure that exact call
// as a nested scope, keeping all allocations in the outer total too.
#[cfg(all(test, feature = "audio"))]
thread_local! {
    static UPLOAD: std::cell::Cell<(u64,u64,u64)> = const { std::cell::Cell::new((0,0,0)) };
}
impl Gpu {
    #[cfg(all(test, feature = "audio"))]
    pub(crate) fn upload_counts(&self) -> (u64, u64, u64) {
        UPLOAD.replace((0, 0, 0))
    }
    pub(super) fn write_buffer(&self, buffer: &Buffer, offset: u64, bytes: &[u8]) {
        let write = || self.queue.write_buffer(buffer, offset, bytes);
        #[cfg(all(test, feature = "audio"))]
        {
            let driver = allocation_counter::measure(write);
            let (n, b, alloc) = UPLOAD.get();
            UPLOAD.set((n + 1, b + bytes.len() as u64, alloc + driver.count_total));
        }
        #[cfg(not(all(test, feature = "audio")))]
        write();
    }

    pub fn new(
        instance: &Instance,
        surface: Option<&Surface<'_>>,
        native_bc: bool,
    ) -> Result<Self> {
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            compatible_surface: surface,
            ..Default::default()
        }))
        .context("no compatible GPU")?;
        let mut requested = Features::empty();
        if cfg!(any(test, feature = "qualification")) {
            requested |= Features::TIMESTAMP_QUERY;
        }
        if native_bc {
            requested |= Features::TEXTURE_COMPRESSION_BC;
        }
        let features = adapter.features() & requested;
        let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
            label: Some("Carve"),
            required_features: features,
            // A small number of staging buffers should not reserve a
            // performance-sized host-visible heap for the whole session.
            memory_hints: MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .context("request device")?;
        let faults = Arc::new(AtomicU32::new(0));
        let counter = faults.clone();
        device.on_uncaptured_error(Arc::new(move |err: wgpu::Error| {
            if counter.fetch_add(1, Ordering::Relaxed) < 4 {
                eprintln!("wgpu  {err}");
            }
        }));
        Ok(Self {
            adapter,
            device,
            queue,
            faults,
        })
    }
    pub fn bc(&self) -> bool {
        self.device
            .features()
            .contains(Features::TEXTURE_COMPRESSION_BC)
    }
    pub fn errors(&self) -> u32 {
        self.faults.load(Ordering::Relaxed)
    }
    pub fn check(&self) -> Result<()> {
        ensure!(self.errors() == 0, "{} wgpu errors", self.errors());
        Ok(())
    }
    pub fn present(&self, frame: SurfaceTexture) -> Result<()> {
        self.queue.present(frame);
        self.check()
    }
    /// Close the same submission that drew the sampled input.
    pub fn wait(&self, id: SubmissionIndex) -> Result<()> {
        self.device.poll(PollType::Wait {
            submission_index: Some(id),
            timeout: Some(std::time::Duration::from_secs(30)),
        })?;
        self.check()
    }
    pub fn drain(&self) -> Result<()> {
        self.device.poll(PollType::wait_indefinitely())?;
        self.check()
    }
    pub fn texture(
        &self,
        label: &str,
        size: Extent3d,
        mips: u32,
        format: TextureFormat,
        usage: TextureUsages,
    ) -> Texture {
        self.device.create_texture(&TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: mips,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }
    pub fn depth(&self, width: u32, height: u32) -> TextureView {
        self.texture(
            "Reversed depth",
            extent(width, height),
            1,
            super::DEPTH,
            TextureUsages::RENDER_ATTACHMENT,
        )
        .create_view(&Default::default())
    }
    pub fn submit(&self, encoder: CommandEncoder) -> Result<SubmissionIndex> {
        let index = self.queue.submit([encoder.finish()]);
        self.check()?;
        index.context("GPU submission failed")
    }
}
pub(super) fn extent(width: u32, height: u32) -> Extent3d {
    Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}
pub(super) fn sampler(device: &Device, mode: AddressMode, anisotropy_clamp: u16) -> Sampler {
    device.create_sampler(&SamplerDescriptor {
        address_mode_u: mode,
        address_mode_v: mode,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        mipmap_filter: MipmapFilterMode::Linear,
        anisotropy_clamp,
        ..Default::default()
    })
}

pub(super) fn layout_entry(
    binding: u32,
    visibility: ShaderStages,
    ty: BindingType,
) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    }
}
pub(super) fn binding(binding: u32, resource: BindingResource<'_>) -> BindGroupEntry<'_> {
    BindGroupEntry { binding, resource }
}
pub(super) fn filtered(view_dimension: TextureViewDimension) -> BindingType {
    BindingType::Texture {
        sample_type: TextureSampleType::Float { filterable: true },
        view_dimension,
        multisampled: false,
    }
}
