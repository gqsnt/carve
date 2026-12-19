//! Per-world cancellable CPU decode. Never expose a partially populated
//! texture to the shader, including two-sheet blend materials.
use super::{Gpu, gpu::extent};
use crate::scene::{Dimensions, Layer, Library, Paint, Stats};
use anyhow::{Context, Result, ensure};
use carve_assets::Assets;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender, TryRecvError},
};
use wgpu::{Buffer, TexelCopyBufferLayout, Texture};

const CHUNK: usize = 256 << 10;
const PER_FRAME: usize = 2 << 20;
const MAX_CALLS: usize = 96;

struct Request {
    bank: usize,
    layer: u32,
    score: f32,
    dimensions: Dimensions,
    native: bool,
    image: Layer,
}
struct Rows {
    bank: usize,
    layer: u32,
    mip: u32,
    y: u32,
    w: u32,
    h: u32,
    stride: u32,
    pixels: Vec<u8>,
    last: bool,
}

fn produce(
    job: Request,
    assets: &mut Assets,
    limit: u32,
    tx: &SyncSender<Result<Rows>>,
    cancel: &AtomicBool,
) -> Result<()> {
    let Request {
        bank,
        layer,
        dimensions: d,
        native,
        image,
        ..
    } = job;
    let v = if let Some(source) = image.vtf {
        source
    } else {
        assets
            .surface(&image.path, image.frame, limit)
            .with_context(|| image.path.clone())?
    };
    ensure!(
        v.width() == d.width
            && v.height() == d.height
            && v.levels() == d.mips
            && (!native || d.block == v.block()),
        "incompatible local surface {}",
        image.path
    );
    let block = if native { 4 } else { 1 };
    for level in 0..d.mips {
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let m = v.mip(level).context("missing mip")?;
        let rgba;
        let (data, row) = if native {
            (m.bytes(), m.row_bytes())
        } else {
            rgba = m.rgba8()?;
            (&rgba[..], m.width() as usize * 4)
        };
        let w = m.width().next_multiple_of(block);
        let h = m.height().next_multiple_of(block);
        ensure!(
            row > 0 && row <= CHUNK && data.len() == row * (h / block) as usize,
            "texture row layout"
        );
        let mut y = 0;
        for chunk in data.chunks(CHUNK / row * row) {
            let n = (chunk.len() / row) as u32 * block;
            let part = Rows {
                bank,
                layer,
                mip: level.into(),
                y,
                w,
                h: n,
                stride: row as u32,
                pixels: chunk.to_vec(),
                last: level + 1 == d.mips && y + n == h,
            };
            if cancel.load(Ordering::Acquire) || tx.send(Ok(part)).is_err() {
                return Ok(());
            }
            y += n;
        }
    }
    Ok(())
}

pub(super) struct Stream {
    input: Option<Receiver<Result<Rows>>>,
    cancel: Arc<AtomicBool>,
    textures: Vec<Texture>,
    table: Buffer,
    paints: Vec<Paint>,
    #[cfg(any(test, feature = "qualification"))]
    fallback: Vec<[f32; 4]>,
    #[cfg(any(test, feature = "qualification"))]
    primary: Vec<u16>,
    #[cfg(any(test, feature = "qualification"))]
    pub published: usize,
    dependencies: Vec<Vec<Vec<usize>>>,
    incomplete: Vec<u8>,
    ready: Vec<usize>,
    pub resident: usize,
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        // Release a worker blocked on its small staging queue.
        self.input.take();
    }
}
impl Stream {
    pub fn start(
        mut assets: Assets,
        library: Library,
        distances: Vec<f32>,
        textures: Vec<Texture>,
        table: Buffer,
    ) -> Result<(Self, Stats)> {
        let mut paints = Vec::with_capacity(library.entries.len());
        let mut incomplete = Vec::with_capacity(library.entries.len());
        let mut dependencies: Vec<_> = library
            .groups
            .iter()
            .map(|g| vec![Vec::<usize>::new(); g.layers.len()])
            .collect();
        for (i, s) in library.entries.iter().enumerate() {
            paints.push(s.paint);
            let mut n = 0;
            for (p, g) in [s.batch.primary, s.batch.secondary].into_iter().enumerate() {
                if g != 0 {
                    let layer = (s.paint.params[p] & 65535) as usize;
                    dependencies
                        .get_mut(usize::from(g))
                        .and_then(|d| d.get_mut(layer))
                        .context("missing layer reference")?
                        .push(i);
                    n += 1;
                }
            }
            incomplete.push(n);
        }
        #[cfg(any(test, feature = "qualification"))]
        let primary = library.entries.iter().map(|m| m.batch.primary).collect();
        let mut jobs = vec![];
        for (bank, sheet) in library.groups.into_iter().enumerate() {
            let native = textures[bank].format().block_dimensions().0 == 4;
            for (z, image) in sheet.layers.into_iter().enumerate() {
                let score = dependencies[bank][z]
                    .iter()
                    .map(|&i| distances[i])
                    .fold(f32::INFINITY, f32::min);
                jobs.push(Request {
                    bank,
                    layer: z as u32,
                    score,
                    dimensions: sheet.dimensions,
                    native,
                    image,
                });
            }
        }
        let bytes = jobs
            .iter()
            .filter(|j| j.image.vtf.is_none())
            .map(|j| assets.byte_len(&j.image.path).unwrap_or_default() as u64)
            .sum::<u64>();
        ensure!(bytes <= 384 << 20, "streamed texture expansion budget");
        jobs.sort_by(|a, b| a.score.total_cmp(&b.score));
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let limit = library.limit;
        let input = if jobs.is_empty() {
            None
        } else {
            let (tx, rx) = mpsc::sync_channel(8);
            std::thread::Builder::new()
                .name("carve-surfaces".into())
                .spawn(move || {
                    let profiled = std::env::var_os("CARVE_TRACE_STREAM").is_some();
                    let epoch = std::time::Instant::now();
                    for (n, job) in jobs.into_iter().enumerate() {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        if profiled {
                            eprintln!(
                                "layer n={n} t_us={} score={} dims={}x{} {}",
                                epoch.elapsed().as_micros(),
                                job.score,
                                job.dimensions.width,
                                job.dimensions.height,
                                job.image.path
                            );
                        }
                        if let Err(e) = produce(job, &mut assets, limit, &tx, &stop)
                            && tx.send(Err(e)).is_err()
                        {
                            break;
                        }
                        if profiled {
                            eprintln!("layer completed n={n} t_us={}", epoch.elapsed().as_micros());
                        }
                    }
                })?;
            Some(rx)
        };
        Ok((
            Self {
                input,
                cancel,
                textures,
                table,
                paints,
                #[cfg(any(test, feature = "qualification"))]
                primary,
                #[cfg(any(test, feature = "qualification"))]
                fallback: library.fallback,
                #[cfg(any(test, feature = "qualification"))]
                published: 0,
                dependencies,
                incomplete,
                ready: vec![],
                resident: 0,
            },
            library.stats,
        ))
    }
    pub fn pending(&self) -> bool {
        self.input.is_some()
    }
    pub fn advance(&mut self, gpu: &Gpu, stats: &mut Stats) {
        let Some(input) = &self.input else { return };
        let mut budget = PER_FRAME;
        for _ in 0..MAX_CALLS {
            if budget < CHUNK {
                break;
            }
            if let Some(i) = self.ready.pop() {
                gpu.queue.write_buffer(
                    &self.table,
                    (i * size_of::<Paint>()) as u64,
                    bytemuck::bytes_of(&self.paints[i]),
                );
                self.incomplete[i] = 0;
                #[cfg(any(test, feature = "qualification"))]
                {
                    self.published += 1;
                }
                budget -= size_of::<Paint>();
                continue;
            }
            let r = match input.try_recv() {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => {
                    stats.errors += 1;
                    stats.note(format!("surface fallback • {e:#}"));
                    continue;
                }
                Err(TryRecvError::Disconnected) => {
                    self.input = None;
                    break;
                }
                Err(TryRecvError::Empty) => break,
            };
            let mut dst = self.textures[r.bank].as_image_copy();
            dst.mip_level = r.mip;
            dst.origin.y = r.y;
            dst.origin.z = r.layer;
            gpu.queue.write_texture(
                dst,
                &r.pixels,
                TexelCopyBufferLayout {
                    bytes_per_row: Some(r.stride),
                    ..Default::default()
                },
                extent(r.w, r.h),
            );
            budget -= r.pixels.len();
            if r.last {
                self.resident += 1;
                for &i in &self.dependencies[r.bank][r.layer as usize] {
                    self.incomplete[i] -= 1;
                    if self.incomplete[i] == 0 {
                        // One slot may serve thousands of paints. Their
                        // publication shares the same per-frame call budget.
                        self.incomplete[i] = u8::MAX;
                        self.ready.push(i);
                    }
                }
            }
        }
    }
}

#[cfg(any(test, feature = "qualification"))]
impl Stream {
    /// Reproduce the actual start-of-stream table, hold all other inputs
    /// constant, and isolate only the pixels changed by texture publication.
    pub fn fallback(&self, gpu: &Gpu, enable: bool) {
        for (i, p) in self.paints.iter().enumerate() {
            if self.incomplete[i] != 0 || p.params[2] & 3 == 0 {
                continue;
            }
            let mut paint = *p;
            if enable {
                paint.tint = self.fallback[i];
                paint.params[2] &= !15;
            }
            self.write(gpu, i, paint);
        }
    }
    fn write(&self, gpu: &Gpu, i: usize, p: Paint) {
        gpu.queue.write_buffer(
            &self.table,
            (i * size_of::<Paint>()) as u64,
            bytemuck::bytes_of(&p),
        );
    }
    /// Use a different complete layer from the same texture array. Changing
    /// a uniform or a screen overlay would not test the underlying sampler.
    pub fn swap(&self, gpu: &Gpu, material: usize, enable: bool) -> bool {
        let Some(mut p) = self.paints.get(material).copied() else {
            return false;
        };
        if p.params[2] & 1 == 0 || self.incomplete[material] != 0 {
            return false;
        }
        if enable {
            let layer = (p.params[0] & 65535) as usize;
            let Some(bank) = self.dependencies.get(self.primary[material] as usize) else {
                return false;
            };
            let Some(other) = bank
                .iter()
                .enumerate()
                .find(|(i, ids)| *i != layer && ids.iter().any(|&id| self.incomplete[id] == 0))
                .map(|(i, _)| i)
            else {
                return false;
            };
            p.params[0] = (p.params[0] & 0xffff0000) | other as u32;
        }
        self.write(gpu, material, p);
        true
    }
    pub fn materials(&self) -> usize {
        self.paints.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> Result<Request> {
        // Original RGBA8 VTF fixture larger than one staging chunk.
        let mut bytes = vec![0; 80 + 512 * 512 * 4];
        bytes[..4].copy_from_slice(b"VTF\0");
        bytes[4] = 7;
        bytes[8] = 2;
        bytes[12] = 80;
        bytes[17] = 2;
        bytes[19] = 2;
        bytes[24] = 1;
        bytes[56] = 1;
        bytes[63] = 1;
        let vtf = carve_assets::vtf::Vtf::parse(bytes)?;
        Ok(Request {
            bank: 1,
            layer: 0,
            score: 0.,
            native: false,
            dimensions: Dimensions {
                width: 512,
                height: 512,
                mips: 1,
                block: None,
            },
            image: Layer {
                path: "test.vtf".into(),
                frame: 0,
                vtf: Some(vtf),
            },
        })
    }
    #[test]
    fn upload_rows_bounded_and_cancel_releases_blocked_sender() -> Result<()> {
        let cancel = AtomicBool::new(false);
        let (tx, rx) = mpsc::sync_channel(8);
        produce(request()?, &mut Assets::default(), 1024, &tx, &cancel)?;
        let rows = rx.try_iter().collect::<Result<Vec<_>>>()?;
        assert_eq!(rows.len(), 4);
        for (i, p) in rows.iter().enumerate() {
            assert_eq!(p.pixels.len(), CHUNK);
            assert_eq!(p.y, i as u32 * 128);
            assert_eq!(p.last, i == 3);
        }
        let (tx, rx) = mpsc::sync_channel(0);
        std::thread::scope(|scope| -> Result<()> {
            let flag = &cancel;
            let source = request()?;
            let join =
                scope.spawn(move || produce(source, &mut Assets::default(), 1024, &tx, flag));
            let part = rx.recv_timeout(std::time::Duration::from_secs(3))??;
            assert!(!part.last);
            cancel.store(true, Ordering::Release);
            drop(rx);
            join.join()
                .map_err(|_| anyhow::anyhow!("decoder did not cancel"))??;
            Ok(())
        })
    }
}
