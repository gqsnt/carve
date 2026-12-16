//! Row 9. Swapchain acquire, clear, present and wait for this submission.
use anyhow::{Context, Result, bail, ensure};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
use wgpu::*;
use winit::{application::ApplicationHandler, event::WindowEvent, event_loop::*, window::*};

struct Probe(Option<Result<()>>);
impl ApplicationHandler for Probe {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        self.0 = Some(clear(el));
        el.exit();
    }
    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}
fn main() -> Result<()> {
    let mut probe = Probe(None);
    EventLoop::new()?.run_app(&mut probe)?;
    probe.0.context("no swapchain")?
}
fn clear(el: &ActiveEventLoop) -> Result<()> {
    let win = el.create_window(
        Window::default_attributes().with_inner_size(winit::dpi::PhysicalSize::new(1920, 1080)),
    )?;
    let instance = Instance::default();
    let surface = instance.create_surface(&win)?;
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        compatible_surface: Some(&surface),
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::TIMESTAMP_QUERY,
        ..Default::default()
    }))?;
    let size = win.inner_size();
    let conf = surface
        .get_default_config(&adapter, size.width, size.height)
        .context("surface")?;
    surface.configure(&device, &conf);
    let query = device.create_query_set(&QuerySetDescriptor {
        label: None,
        ty: QueryType::Timestamp,
        count: 2,
    });
    let buffer = |usage| {
        device.create_buffer(&BufferDescriptor {
            label: None,
            size: 16,
            usage,
            mapped_at_creation: false,
        })
    };
    let times = buffer(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
    let output = buffer(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    let start = Instant::now();
    let frame = match surface.get_current_texture() {
        CurrentSurfaceTexture::Success(f) | CurrentSurfaceTexture::Suboptimal(f) => f,
        _ => bail!("no frame acquired"),
    };
    let acquired = start.elapsed().as_nanos();
    let view = frame.texture.create_view(&Default::default());
    let mut e = device.create_command_encoder(&Default::default());
    drop(e.begin_render_pass(&RenderPassDescriptor {
        color_attachments: &[Some(RenderPassColorAttachment {
            view: &view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load: LoadOp::Clear(Color::BLUE),
                store: StoreOp::Store,
            },
        })],
        timestamp_writes: Some(RenderPassTimestampWrites {
            query_set: &query,
            beginning_of_pass_write_index: Some(0),
            end_of_pass_write_index: Some(1),
        }),
        ..Default::default()
    }));
    e.resolve_query_set(&query, 0..2, &times, 0);
    e.copy_buffer_to_buffer(&times, 0, &output, 0, 16);
    let submission = queue.submit([e.finish()]).context("invalid submission")?;
    win.pre_present_notify();
    queue.present(frame);
    let (tx, rx) = mpsc::channel();
    output.slice(..).map_async(MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(PollType::Wait {
        submission_index: Some(submission),
        timeout: Some(Duration::from_secs(5)),
    })?;
    let wall = start.elapsed().as_nanos();
    rx.recv_timeout(Duration::from_secs(1))??;
    let data = output.slice(..).get_mapped_range()?;
    let times = data.as_chunks::<8>().0;
    let ns = (u64::from_ne_bytes(times[1])
        .checked_sub(u64::from_ne_bytes(times[0]))
        .context("timer order")? as f64)
        * queue.get_timestamp_period() as f64;
    ensure!(ns > 0. && ns.is_finite(), "TIMESTAMP_QUERY unavailable");
    println!(
        "floor_present diagnostic adapter={:?} size={size:?} acquire_ns={acquired} gpu_ns={ns} fence_ns={wall}",
        adapter.get_info().name
    );
    Ok(())
}
