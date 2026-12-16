//! Row 9. Read, hash and inflate the actual frame directory with no map objects.
//! For cold cache, the driver first issues DONTNEED on its own scratch copies.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{fs::File, hint::black_box, io::Read, time::Instant};

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let null = args.iter().any(|a| a == "--null");
    let mut count = 0;
    for file in args.iter().filter(|a| *a != "--null") {
        let start = Instant::now();
        let mut bytes = vec![];
        File::open(file)?
            .take((256 << 20) + 1)
            .read_to_end(&mut bytes)?;
        let read = start.elapsed();
        ensure!((148..=256 << 20).contains(&bytes.len()), "map size");
        let (stride, n, fields) = match &bytes[..8] {
            b"CVMAPSIM" => (20, 5, 8),
            b"CVMAPVIS" => (8, 6, 0),
            _ => anyhow::bail!("expected CVMAPSIM or CVMAPVIS"),
        };
        let mut offset = 48 + stride * n;
        let mut expanded = 0;
        let mut hash = Sha256::new();
        let mut decoder = zstd::bulk::Decompressor::new()?;
        decoder.set_parameter(zstd::zstd_safe::DParameter::WindowLogMax(27))?;
        for entry in bytes[48..offset].chunks_exact(stride) {
            let mut fields = entry[fields..]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| u32::from_le_bytes(*b) as usize);
            let mut size = fields.next().context("raw bytes")?;
            let mut len = fields.next().context("frame size")?;
            if stride == 20 {
                std::mem::swap(&mut len, &mut size);
            }
            ensure!(
                size <= (384 << 20) - expanded && len <= bytes.len() - offset,
                "budget"
            );
            let frame = &bytes[offset..offset + len];
            if null {
                black_box(frame);
            } else {
                let data = decoder.decompress(frame, size)?;
                ensure!(data.len() == size, "size");
                hash.update(&data);
            }
            offset += len;
            expanded += size;
        }
        ensure!(offset == bytes.len(), "tail");
        let sha = hash.finalize();
        let elapsed = start.elapsed().as_nanos();
        println!(
            "floor_cvmap diagnostic null={null} bytes={offset} decoded={} sha256={sha:x} read_ns={} total_ns={elapsed}",
            if null { 0 } else { expanded },
            read.as_nanos()
        );
        count += 1;
    }
    ensure!(count > 0, "pass cooked files and optional --null");
    Ok(())
}
