//! Keep surface lifetimes independent of game state. Resizes do not
//! recreate scene pipelines, reconnect the client or rewind a run.
use super::Screen;
use anyhow::{Context, Result, bail, ensure};
use carve_client::{lobby::Lobby, options::Options, render::Gpu};
use std::sync::Arc;
use wgpu::{
    CurrentSurfaceTexture, Instance, PresentMode, Surface, SurfaceConfiguration, TextureView,
};
use winit::{
    dpi::PhysicalSize,
    event_loop::ActiveEventLoop,
    window::{Fullscreen, Window},
};

pub struct Display {
    pub window: Arc<Window>,
    pub gpu: Arc<Gpu>,
    fast: PresentMode,
    instance: Instance,
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    depth: TextureView,
    minimized: bool,
}

impl Display {
    pub fn new(el: &ActiveEventLoop, o: &Options) -> Result<Self> {
        let attrs = Window::default_attributes()
            .with_title("Carve")
            .with_min_inner_size(PhysicalSize::new(720, 405))
            .with_inner_size(PhysicalSize::new(o.size[0], o.size[1]))
            .with_fullscreen(o.fullscreen.then_some(Fullscreen::Borderless(None)));
        let window = Arc::new(el.create_window(attrs)?);
        let instance = Instance::default();
        let surface = instance.create_surface(Arc::clone(&window))?;
        let gpu = Arc::new(Gpu::new(&instance, Some(&surface), o.native_bc)?);
        let size = window.inner_size();
        let [w, h] = [size.width.max(1), size.height.max(1)];
        let caps = surface.get_capabilities(&gpu.adapter);
        let mut config = surface
            .get_default_config(&gpu.adapter, w, h)
            .context("incompatible surface")?;
        config.format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Rgba8UnormSrgb
                )
            })
            .context("window needs an sRGB surface")?;
        let fast = [
            PresentMode::Immediate,
            PresentMode::Mailbox,
            PresentMode::FifoRelaxed,
        ]
        .into_iter()
        .find(|mode| caps.present_modes.contains(mode))
        .unwrap_or(PresentMode::Fifo);
        config.present_mode = if o.vsync { PresentMode::Fifo } else { fast };
        config.desired_maximum_frame_latency = 1;
        let info = gpu.adapter.get_info();
        println!(
            "Window  {} {:?}  {}  BC {}  {w}x{h}  {:?} {:?}",
            info.name,
            info.backend,
            info.driver_info,
            gpu.bc(),
            config.format,
            config.present_mode
        );
        surface.configure(&gpu.device, &config);
        gpu.check()?;
        let depth = gpu.depth(w, h);
        Ok(Self {
            window,
            gpu,
            fast,
            instance,
            surface,
            config,
            depth,
            minimized: false,
        })
    }
    pub fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }
    pub fn size(&self) -> [u32; 2] {
        [self.config.width, self.config.height]
    }
    pub fn sync(&mut self, vsync: bool) {
        let mode = if vsync { PresentMode::Fifo } else { self.fast };
        if mode != self.config.present_mode {
            self.config.present_mode = mode;
            self.surface.configure(&self.gpu.device, &self.config);
        }
    }

    pub fn resize(&mut self, screen: &mut Screen, size: PhysicalSize<u32>) -> Result<()> {
        self.minimized = size.width == 0 || size.height == 0;
        if self.minimized {
            return Ok(());
        }
        let max = self.gpu.device.limits().max_texture_dimension_2d;
        let [w, h] = [size.width.min(max), size.height.min(max)];
        let changed = self.size() != [w, h];
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&self.gpu.device, &self.config);
        if changed {
            self.depth = self.gpu.depth(w, h);
            screen.resize(&self.gpu, [w, h])?;
        }
        self.gpu.check()
    }

    pub fn visible(&self) -> bool {
        !self.minimized
    }
    pub fn draw(&mut self, screen: &mut Screen, lobby: &mut Lobby) -> Result<bool> {
        use CurrentSurfaceTexture::*;
        if self.minimized {
            return Ok(false);
        }
        let before = std::time::Instant::now();
        let (frame, suboptimal) = match self.surface.get_current_texture() {
            Success(f) => (f, false),
            Suboptimal(f) => (f, true),
            Timeout | Occluded => return Ok(false),
            Outdated => {
                lobby.invalidate_geometry();
                self.resize(screen, self.window.inner_size())?;
                return Ok(false);
            }
            Lost => {
                self.surface = self.instance.create_surface(self.window.clone())?;
                ensure!(
                    self.gpu.adapter.is_surface_supported(&self.surface),
                    "surface incompatible after recovery"
                );
                lobby.invalidate_geometry();
                self.resize(screen, self.window.inner_size())?;
                return Ok(false);
            }
            Validation => bail!("surface validation failed"),
        };
        if let Screen::Game(play) = screen {
            play.acquired(before.elapsed());
        }
        let view = frame.texture.create_view(&Default::default());
        match screen {
            Screen::Game(play) => play.draw(
                &self.gpu,
                &view,
                &self.depth,
                play.paused().then_some(lobby),
            )?,
            Screen::Menu(hud) => {
                let (id, output) = hud.menu_frame(&self.gpu, lobby, &view, &self.depth)?;
                lobby.submitted(output, self.size(), None);
                id
            }
        };
        // A Wayland frame callback couples redraw requests to compositor
        // refresh. Only request that throttle in a FIFO presentation mode.
        if self.config.present_mode == PresentMode::Fifo {
            self.window.pre_present_notify();
        }
        self.gpu.present(frame)?;
        if suboptimal {
            lobby.invalidate_geometry();
            self.resize(screen, self.window.inner_size())?;
        }
        Ok(true)
    }
}
