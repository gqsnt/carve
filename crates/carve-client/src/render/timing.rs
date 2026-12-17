//! Timestamp the actual world + actors + HUD pass. Resolve the queries only
//! after all measured fence times have been recorded, in submission order.
use super::Gpu;
use anyhow::{Context, Result, ensure};
use wgpu::*;

pub(crate) struct PassTimer {
    sets: Vec<QuerySet>,
    count: u32,
}
impl PassTimer {
    pub fn new(gpu: &Gpu) -> Result<Self> {
        ensure!(
            gpu.device.features().contains(Features::TIMESTAMP_QUERY),
            "TIMESTAMP_QUERY unavailable"
        );
        Ok(Self {
            sets: vec![],
            count: 0,
        })
    }
    pub fn reserve(&mut self, gpu: &Gpu, frames: u32) {
        let n = frames.saturating_mul(2).div_ceil(QUERY_SET_MAX_QUERIES);
        while self.sets.len() < n as usize {
            self.sets
                .push(gpu.device.create_query_set(&QuerySetDescriptor {
                    label: Some("Carve pass times"),
                    ty: QueryType::Timestamp,
                    count: QUERY_SET_MAX_QUERIES,
                }));
        }
    }
    pub fn stamp(&mut self, gpu: &Gpu) -> RenderPassTimestampWrites<'_> {
        let i = self.count % QUERY_SET_MAX_QUERIES;
        if i == 0 {
            self.reserve(gpu, self.count / 2 + 1);
        }
        let query_set = &self.sets[(self.count / QUERY_SET_MAX_QUERIES) as usize];
        self.count += 2;
        RenderPassTimestampWrites {
            query_set,
            beginning_of_pass_write_index: Some(i),
            end_of_pass_write_index: Some(i + 1),
        }
    }
    pub fn nanoseconds(self, gpu: &Gpu) -> Result<Vec<u64>> {
        ensure!(self.count > 0, "empty timestamp stream");
        let size = u64::from(self.count) * 8;
        let buffer = |usage| {
            gpu.device.create_buffer(&BufferDescriptor {
                label: None,
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let query = buffer(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
        let stage = buffer(BufferUsages::MAP_READ | BufferUsages::COPY_DST);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut offset = 0;
        for set in &self.sets {
            let n = (self.count - offset).min(QUERY_SET_MAX_QUERIES);
            encoder.resolve_query_set(set, 0..n, &query, 8 * u64::from(offset));
            offset += n;
        }
        encoder.copy_buffer_to_buffer(&query, 0, &stage, 0, size);
        let id = gpu.submit(encoder)?;
        let (tx, rx) = std::sync::mpsc::channel();
        stage.slice(..).map_async(MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        gpu.wait(id)?;
        rx.recv_timeout(std::time::Duration::from_secs(5))??;
        let data = stage.slice(..).get_mapped_range()?;
        let ns = f64::from(gpu.queue.get_timestamp_period());
        ensure!(ns.is_finite() && ns > 0., "invalid timestamp period");
        data.as_chunks::<16>()
            .0
            .iter()
            .map(|pair| {
                let (a, b) = pair.split_at(8);
                let d = u64::from_ne_bytes(b.try_into()?)
                    .checked_sub(u64::from_ne_bytes(a.try_into()?))
                    .context("GPU timestamp order")?;
                let elapsed = (d as f64 * ns).round() as u64;
                ensure!(elapsed > 0, "empty GPU pass");
                Ok(elapsed)
            })
            .collect()
    }
}
