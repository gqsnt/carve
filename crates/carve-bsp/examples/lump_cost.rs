//! Attribute fresh gameplay load time to each requested lump. Never open
//! asset data. Exercise the normal parser separately as a control.
use anyhow::{Context, Result, ensure};
use carve_bsp::Bsp;
use std::{hint::black_box, time::Instant};

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().context("lump_cost <map.bsp> [repetitions]")?;
    let n = args
        .next()
        .and_then(|s| s.to_str()?.parse::<usize>().ok())
        .unwrap_or(5)
        .clamp(1, 100);
    let mut totals = vec![];
    let mut mask = 0;
    for _ in 0..n {
        let now = Instant::now();
        let mut b = Bsp::open(&path)?;
        let level = b.level()?;
        totals.push(now.elapsed().as_micros());
        black_box(level);
        ensure!(!b.stats().read_assets());
        mask |= b.stats().mask;
    }
    totals.sort_unstable();
    println!("full level median {} us", totals[n / 2]);
    let mut b = Bsp::open(&path)?;
    let mut sum = 0;
    println!("lump,bytes,expanded,median_us");
    for id in 0..64 {
        if mask & (1 << id) == 0 {
            continue;
        }
        let l = b.header().lumps[id];
        let mut samples = vec![];
        for _ in 0..n {
            let now = Instant::now();
            let data = b.read_lump(id)?;
            samples.push(now.elapsed().as_micros());
            black_box(data);
        }
        samples.sort_unstable();
        let t = samples[n / 2];
        sum += t;
        println!("{id},{},{},{t}", l.size, l.uncompressed_size.max(l.size));
    }
    println!("sum of separate read medians {sum} us");
    Ok(())
}
