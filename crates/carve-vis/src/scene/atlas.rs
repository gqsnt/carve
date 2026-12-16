use anyhow::{Context, Result, ensure};
use carve_bsp::{
    Geometry,
    surface::{HIDDEN, Lighting, NO_LIGHT, SKY, SKY_2D, Surfaces, TexInfo, linear},
};

pub struct Atlas {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub(super) positions: Vec<Option<[u16; 2]>>,
    pub charts: usize,
}

#[derive(Clone, Copy)]
struct Chart {
    index: usize,
    width: usize,
    height: usize,
}

fn pack(
    charts: &[Chart],
    width: usize,
    mut place: impl FnMut(Chart, usize, usize),
) -> Option<usize> {
    let (mut x, mut y, mut h) = (0, 0, 0);
    for &chart in charts {
        if chart.width > width {
            return None;
        }
        if x + chart.width > width {
            y += h;
            x = 0;
            h = 0;
        }
        if y + chart.height > 8192 {
            return None;
        }
        place(chart, x + 1, y + 1);
        x += chart.width;
        h = h.max(chart.height);
    }
    Some((y + h).max(1))
}

impl Atlas {
    pub fn new(geometry: &Geometry, surfaces: &Surfaces, source: &Lighting) -> Result<Self> {
        let mut charts = vec![];
        for (index, f) in geometry.faces.iter().enumerate() {
            let Some((info, _)) = surfaces.get(f) else {
                continue;
            };
            if info.flags & (HIDDEN | SKY | SKY_2D | NO_LIGHT) != 0 {
                continue;
            }
            if let Some(s) = source.samples(f) {
                charts.push(Chart {
                    index,
                    width: s.width + 2,
                    height: s.height + 2,
                });
            }
        }
        // Tallest-first shelves. Reserve a one-texel duplicate gutter for
        // linear samples, without allocating a square power-of-two image.
        charts.sort_unstable_by_key(|r| (std::cmp::Reverse(r.height), r.index));
        let (_, width, height) = [256, 512, 1024, 1536, 2048, 3072, 4096, 6144, 8192]
            .into_iter()
            .filter_map(|w| pack(&charts, w, |_, _, _| {}).map(|h| (w * h, w, h)))
            .min()
            .context("lightmap atlas exceeds 8192²")?;
        ensure!(
            width * height <= 32 * 1024 * 1024,
            "lightmap atlas exceeds 128 MiB"
        );
        let mut positions = vec![None; geometry.faces.len()];
        pack(&charts, width, |c, x, y| {
            positions[c.index] = Some([x as u16, y as u16])
        });
        let mut data = vec![0u8; width * height * 4];
        for chart in &charts {
            let [x, y] = positions[chart.index]
                .context("missing atlas position")?
                .map(usize::from);
            let samples = source
                .samples(&geometry.faces[chart.index])
                .context("invalid chart")?;
            for j in 0..samples.height {
                let base = ((y + j) * width + x) * 4;
                let end = base + samples.width * 4;
                let row = &mut data[base..end];
                for (p, &src) in row
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(&samples.rgb_exp[j * samples.width..])
                {
                    let [r, g, b] = linear(src)
                        .to_array()
                        .map(|n| (n.sqrt() * 127.5 + 0.5) as u8);
                    *p = [r, g, b, 255];
                }
                data.copy_within(base..base + 4, base - 4);
                data.copy_within(end - 4..end, end);
            }
            let start = (y * width + x - 1) * 4;
            let finish = start + (samples.height - 1) * width * 4;
            data.copy_within(start..start + chart.width * 4, start - width * 4);
            data.copy_within(finish..finish + chart.width * 4, finish + width * 4);
        }
        Ok(Self {
            width: width as u32,
            height: height as u32,
            data,
            positions,
            charts: charts.len(),
        })
    }
    pub fn uv(
        &self,
        mesh: &Geometry,
        face: usize,
        info: &TexInfo,
        flat: carve_bsp::Vec3,
    ) -> [f32; 2] {
        let Some([x, y]) = self.positions[face] else {
            return [-1.; 2];
        };
        let [u, v] = info.luxel(flat, &mesh.faces[face]);
        [
            (f32::from(x) + u + 0.5) / self.width as f32,
            (f32::from(y) + v + 0.5) / self.height as f32,
        ]
    }
    pub fn finish(&mut self) {
        self.positions = Vec::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shelves_keep_every_gutter_in_bounds_without_overlap() {
        let mut charts = (0..1000)
            .map(|i| Chart {
                index: i,
                width: 3 + (i * 19) % 54,
                height: 3 + (i * 13) % 45,
            })
            .collect::<Vec<_>>();
        charts.sort_unstable_by_key(|r| std::cmp::Reverse(r.height));
        let h = pack(&charts, 256, |_, _, _| {}).unwrap();
        let mut used = vec![false; 256 * h];
        pack(&charts, 256, |chart, x, y| {
            for j in 0..chart.height {
                for i in 0..chart.width {
                    let slot = &mut used[(y - 1 + j) * 256 + x - 1 + i];
                    assert!(!*slot);
                    *slot = true;
                }
            }
        });
    }
}
