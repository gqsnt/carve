//! SourcePawn cells are four little-endian bytes. Ignore names and account
//! numbers in the trajectory digest. No external files are resolved from a name.
use super::*;
use sha2::{Digest, Sha256};
const MAX_FRAMES: usize = 2_000_000;
const MAGIC: u32 = 0xbaad_f00d;
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (data, rest) = self.0.split_at_checked(n).context("truncated replay")?;
        self.0 = rest;
        Ok(data)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?))
    }
    fn float(&mut self) -> Result<f32> {
        let f = f32::from_bits(self.u32()?);
        ensure!(f.is_finite(), "non-finite sample");
        Ok(f)
    }
    fn until(&mut self, sep: u8, max: usize) -> Result<&'a str> {
        let n = self
            .0
            .iter()
            .take(max)
            .position(|v| *v == sep)
            .context("missing string terminator")?;
        Ok(std::str::from_utf8(&self.take(n + 1)?[..n])?)
    }
    fn small(&mut self) -> Result<&'a [u8]> {
        let size = self.byte()?;
        self.take(usize::from(size))
    }
    fn pose(&mut self) -> Result<([f32; 3], [f32; 2])> {
        let p = [self.float()?, self.float()?, self.float()?];
        let a = [self.float()?, self.float()?];
        ensure!(
            p.iter().all(|v| v.abs() <= 1_048_576.) && a[0].abs() <= 90. && a[1].abs() <= 36000.,
            "out-of-range pose"
        );
        Ok((p, a))
    }
}
struct Recording<'a> {
    kind: &'static str,
    ns: u64,
    tickrate: Option<f64>,
    frames: &'a [u8],
    stride: usize,
    pre: usize,
    count: usize,
    post: usize,
    version: u8,
    style: Option<(u8, u8)>,
    map: Option<&'a str>,
    offsets: [f32; 2],
}

impl<'a> Recording<'a> {
    fn parse(data: &'a [u8]) -> Result<Self> {
        let mut r = Reader(data);
        let mut rec = if data.starts_with(&MAGIC.to_le_bytes()) {
            r.u32()?;
            let version = r.byte()?;
            ensure!(version == 2, "unsupported SurfTimer version");
            let ns = time_ns(std::str::from_utf8(r.small()?)?)?;
            r.small()?;
            r.u32()?;
            r.pose()?;
            Self {
                kind: "SurfTimer",
                version,
                ns,
                tickrate: None,
                frames: &[],
                stride: 32,
                pre: 0,
                count: r.u32()? as usize,
                post: 0,
                style: None,
                map: None,
                offsets: [0.; 2],
            }
        } else {
            let line = r.until(b'\n', 64)?.trim_end_matches('\r');
            let (ver, tag) = line.split_once(':').context("unknown recording format")?;
            let version = ver.parse::<u8>()?;
            ensure!(
                tag == "{SHAVITREPLAYFORMAT}{FINAL}" && (7..=12).contains(&version),
                "unsupported Shavit version"
            );
            let name = r.until(0, 260)?;
            ensure!(
                !name.is_empty() && !name.chars().any(char::is_control),
                "bad map"
            );
            let style = Some((r.byte()?, r.byte()?));
            let pre = r.u32()? as usize;
            let count = r.u32()? as usize;
            let secs = r.float()?;
            ensure!(secs > 0. && secs <= 86400., "bad recorded time");
            let ns = (f64::from(secs) * 1e9).round() as u64;
            r.u32()?;
            let post = r.u32()? as usize;
            let hz = r.float()?;
            ensure!((10.0..=1024.0).contains(&hz), "bad tickrate");
            let offsets = if version >= 8 {
                [r.float()?, r.float()?]
            } else {
                [0.; 2]
            };
            if version >= 12 {
                r.u32()?;
            }
            Self {
                kind: "Shavit",
                version,
                ns,
                tickrate: Some(f64::from(hz)),
                frames: &[],
                stride: 40,
                pre,
                count,
                post,
                style,
                map: Some(name),
                offsets,
            }
        };
        let n = rec
            .pre
            .checked_add(rec.post)
            .and_then(|a| a.checked_add(rec.count))
            .context("frame count overflow")?;
        ensure!(
            rec.count > 0 && n <= MAX_FRAMES && n * rec.stride == r.0.len(),
            "invalid frame count, stride, or trailing bytes"
        );
        rec.frames = r.0;
        Ok(rec)
    }
    fn check(&self, opt: &Options, other: Option<&Self>) -> Result<carve_sim::Hash> {
        if let Some(b) = other {
            ensure!(
                (self.pre, self.count, self.post) == (b.pre, b.count, b.post),
                "frame spans differ"
            );
            ensure!(self.ns == b.ns, "recorded times differ");
            if self.kind == b.kind {
                ensure!(
                    self.tickrate == b.tickrate
                        && self.style == b.style
                        && self.map == b.map
                        && self.offsets == b.offsets,
                    "header mismatch"
                );
            }
        }
        let hz = self.tickrate.or(opt.tickrate);
        if let (Some(a), Some(b)) = (self.tickrate, opt.tickrate) {
            ensure!(a as f32 == b as f32, "unexpected tickrate");
        }
        let mut h = Sha256::new();
        let mut distance = 0f64;
        let mut previous: Option<[f32; 3]> = None;
        let mut changes = 0usize;
        let mut last = 0;
        for (i, frame) in self.frames.chunks_exact(self.stride).enumerate() {
            let mut r = Reader(frame);
            let (p, _) = r.pose().with_context(|| format!("bad frame {i}"))?;
            let buttons = r.u32()?;
            ensure!(buttons & 0xf800_0000 == 0, "invalid buttons at frame {i}");
            r.u32()?;
            ensure!(r.u32()? <= 11, "invalid movement type at frame {i}");
            if let Some(b) = other {
                let base = i * b.stride;
                let other = &b.frames[base..base + 32];
                ensure!(
                    frame[..12] == other[..12],
                    "trajectory differs at frame {i}"
                );
                ensure!(frame[12..20] == other[12..20], "angles differ at frame {i}");
                ensure!(
                    frame[20..24] == other[20..24],
                    "buttons differ at frame {i}"
                );
                ensure!(
                    frame[24..32] == other[24..],
                    "flags or move type differ at frame {i}"
                );
            }
            h.update(&frame[..32]);
            if let Some(old) = previous {
                distance += p
                    .iter()
                    .zip(old)
                    .map(|(&a, b)| f64::from(a - b).powi(2))
                    .sum::<f64>()
                    .sqrt();
            }
            previous = Some(p);
            changes += usize::from(buttons != last);
            last = buttons;
        }
        let hash = h.finalize().into();
        println!(
            "{} v{} frames={}+{}+{} map={:?} style_track={:?} path_units={:.3} button_changes={} time_ns={} zone_offsets={:?} trajectory_sha256={}",
            self.kind,
            self.version,
            self.pre,
            self.count,
            self.post,
            self.map,
            self.style,
            distance,
            changes,
            self.ns,
            self.offsets,
            carve_db::blob::hex(hash)
        );
        if let Some(hz) = hz {
            println!(
                "Hz={hz:.6} recorded_span_s={:.9} header_minus_span_s={:.9}",
                self.count as f64 / hz,
                self.ns as f64 / 1e9 - self.count as f64 / hz
            );
        }
        if let Some(expected) = opt.expected {
            let matches = if self.tickrate.is_some() {
                // Shavit stores seconds as a single IEEE-754 value.
                (expected as f64 / 1e9) as f32 == (self.ns as f64 / 1e9) as f32
            } else {
                expected == self.ns
            };
            ensure!(matches, "expected {expected} ns, recorded {} ns", self.ns);
        }
        ensure!(
            opt.sha256.is_none_or(|v| v == hash),
            "trajectory digest mismatch"
        );
        Ok(hash)
    }
}

pub(super) fn verify(source: &Path, opt: &Options) -> Result<()> {
    let limit = MAX_FRAMES * 40 + 512;
    let raw = read(source, limit)?;
    let against = opt.against.as_ref().map(|p| read(p, limit)).transpose()?;
    let other = against.as_deref().map(Recording::parse).transpose()?;
    Recording::parse(&raw)?.check(opt, other.as_ref())?;
    println!(
        "trajectory={} (observation format, no physics re-simulation)",
        if other.is_some() || opt.sha256.is_some() {
            "matched reference"
        } else {
            "structurally checked only"
        }
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(shavit: bool) -> Vec<u8> {
        let mut v = vec![];
        if shavit {
            v.extend(b"12:{SHAVITREPLAYFORMAT}{FINAL}\nsurf_test\0\0\0");
            for n in [0, 2, 0.02f32.to_bits(), 42, 0, 100f32.to_bits(), 0, 0, 1] {
                v.extend(n.to_le_bytes());
            }
        } else {
            v.extend(MAGIC.to_le_bytes());
            v.extend(b"\x02\x080:00.020\x04Test");
            v.extend([0; 24]);
            v.extend(2u32.to_le_bytes());
        }
        for i in [0u32, 1] {
            for n in [
                (i as f32 * 3.).to_bits(),
                0,
                1f32.to_bits(),
                0,
                90f32.to_bits(),
                2 * i,
                1,
                2,
            ] {
                v.extend(n.to_le_bytes());
            }
            if shavit {
                v.extend([0; 8]);
            }
        }
        v
    }
    #[test]
    fn both_binary_dialects_compare_each_channel_and_time() -> Result<()> {
        for shavit in [true, false] {
            let raw = fixture(shavit);
            for len in 0..raw.len() {
                assert!(Recording::parse(&raw[..len]).is_err());
            }
            let reference = fixture(!shavit);
            let other = Recording::parse(&reference)?;
            let rec = Recording::parse(&raw)?;
            let mut opts = Options {
                expected: Some(time_ns("0:00.020")?),
                ..Default::default()
            };
            let digest = rec.check(&opts, Some(&other))?;
            opts.sha256 = Some(digest);
            for off in [0, 12, 20, 24] {
                let mut changed = raw.clone();
                changed[raw.len() - rec.stride + off] ^= 1;
                let b = Recording::parse(&changed)?;
                assert!(b.check(&opts, Some(&other)).is_err());
                assert!(b.check(&opts, None).is_err());
            }
            opts.expected = Some(19_000_000);
            assert!(rec.check(&opts, None).is_err());
            let mut bad = raw.clone();
            bad[raw.len() - rec.stride..][..4].copy_from_slice(&f32::NAN.to_le_bytes());
            assert!(
                Recording::parse(&bad)?
                    .check(&Options::default(), None)
                    .is_err()
            );
        }
        Ok(())
    }
}
