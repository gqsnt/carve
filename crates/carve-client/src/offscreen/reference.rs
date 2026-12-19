//! A frozen, camera-specific set of real texture pixels. Membership requires
//! the final image to change when the exact streaming fallback is restored.
//! This rejects occluded surfaces, static HUD, flat lighting and the clear.
use super::*;
use crate::render::opaque_scene;
use anyhow::{Context, bail};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

const TAG: &[u8; 4] = b"TXR1";
const MIN_CHANGE: u8 = 8;
const MATCH: u8 = 2;
fn delta(a: &[u8; 4], b: &[u8; 4]) -> u8 {
    a[0].abs_diff(b[0])
        .max(a[1].abs_diff(b[1]))
        .max(a[2].abs_diff(b[2]))
}
fn view(play: &Play) -> [u8; 32] {
    let content = play.game.arena.map.collision.content;
    let cam = play.camera();
    let mut sha = Sha256::new();
    sha.update(TAG);
    sha.update(content.map_sha256);
    sha.update(content.supplement_sha256);
    for dim in play.size {
        sha.update(dim.to_le_bytes());
    }
    for v in [
        cam.eye.x,
        cam.eye.y,
        cam.eye.z,
        cam.pitch,
        cam.yaw,
        cam.fov,
        play.world.exposure,
    ] {
        sha.update(v.to_le_bytes());
    }
    sha.finalize().into()
}
fn pixels(play: &mut Play, gpu: &Gpu, target: &Target) -> Result<Vec<u8>> {
    gpu.wait(play.frame(gpu, &target.color, &target.depth)?)?;
    target.pixels(gpu)
}
pub(super) struct Reference {
    signature: [u8; 32],
    // Each alpha byte is the boolean membership bit in this private file.
    samples: Vec<u8>,
    material: usize,
    count: usize,
}
impl Reference {
    fn from_masks(signature: [u8; 32], mut rgb: Vec<u8>, flat: &[u8]) -> Result<Self> {
        opaque_scene(&rgb)?;
        opaque_scene(flat)?;
        ensure!(rgb.len() == flat.len(), "image extent mismatch");
        let mut count = 0;
        for (a, b) in rgb
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(flat.as_chunks::<4>().0)
        {
            a[3] = u8::from(delta(a, b) >= MIN_CHANGE);
            count += a[3] as usize;
        }
        ensure!(
            count >= rgb.len().div_ceil(400),
            "insufficient texture-dependent pixels"
        );
        Ok(Self {
            signature,
            samples: rgb,
            count,
            material: 0,
        })
    }
    fn matches(&self, rgb: &[u8]) -> Result<usize> {
        ensure!(self.samples.len() == rgb.len(), "wrong image extent");
        opaque_scene(rgb)?;
        Ok(self
            .samples
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rgb.as_chunks::<4>().0)
            .filter(|(a, b)| a[3] == 1 && delta(a, b) <= MATCH)
            .count())
    }
    fn measure(&self, gpu: &Gpu, target: &Target) -> Result<usize> {
        target.with_pixels(gpu, |p| self.matches(&p))
    }
    fn redraw(&self, play: &mut Play, gpu: &Gpu, target: &Target) -> Result<usize> {
        gpu.wait(play.frame(gpu, &target.color, &target.depth)?)?;
        self.measure(gpu, target)
    }
    // Require a genuine replacement from another fully resident layer and
    // verify recovery after swapping back. Do this outside the timed interval.
    fn swap(&self, play: &mut Play, gpu: &Gpu, target: &Target, id: usize) -> Result<bool> {
        if !play.world.swap(gpu, id, true) {
            return Ok(false);
        }
        let changed = self.redraw(play, gpu, target);
        ensure!(play.world.swap(gpu, id, false), "failed to restore layer");
        let n = changed?;
        if n * 100 >= self.count * 95 {
            return Ok(false);
        }
        let restored = self.redraw(play, gpu, target)?;
        ensure!(restored == self.count, "unstable reference after restore");
        println!(
            "material control id={id} matched={n} restored={restored} visible={} wrong_texture=REJECT",
            self.count
        );
        Ok(true)
    }
    pub(super) fn verify(&self, play: &mut Play, gpu: &Gpu, target: &Target) -> Result<()> {
        ensure!(
            self.measure(gpu, target)? == self.count,
            "incomplete settled frame"
        );
        ensure!(
            self.swap(play, gpu, target, self.material)?,
            "visible material perturbation failed"
        );
        Ok(())
    }
    pub(super) fn freeze(play: &mut Play, gpu: &Gpu, target: &Target, file: &Path) -> Result<()> {
        ensure!(
            !play.world.pending() && play.world.assets.errors == 0,
            "cannot freeze incomplete textures"
        );
        let reference = target.pixels(gpu)?;
        play.world.fallback(gpu, true);
        let flat = pixels(play, gpu, target);
        play.world.fallback(gpu, false);
        let mut probe = Self::from_masks(view(play), reference, &flat?)?;
        for id in 0..play.world.materials() {
            if probe.swap(play, gpu, target, id)? {
                probe.material = id;
                let mut out = File::create_new(file)?;
                out.write_all(TAG)?;
                out.write_all(&probe.signature)?;
                out.write_all(&u32::try_from(id)?.to_le_bytes())?;
                out.write_all(&probe.checksum())?;
                out.write_all(&probe.samples)?;
                out.sync_all()?;
                println!("froze {} texture pixels  {}", probe.count, file.display());
                return Ok(());
            }
        }
        bail!("no visible layer swap rejected by the reference")
    }
    fn checksum(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(self.signature);
        h.update((self.material as u64).to_le_bytes());
        h.update(&self.samples);
        h.finalize().into()
    }
    pub(super) fn open(play: &Play, path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let len = play.size[0] as usize * play.size[1] as usize * 4;
        ensure!(
            file.metadata()?.len() == (72 + len) as u64,
            "bad frozen reference size"
        );
        let mut header = [0; 72];
        file.read_exact(&mut header)?;
        let signature = view(play);
        ensure!(
            &header[..4] == TAG && header[4..36] == signature,
            "reference belongs to another view"
        );
        let material = u32::from_le_bytes(header[36..40].try_into()?) as usize;
        ensure!(
            material < play.world.materials(),
            "reference material missing"
        );
        let mut samples = vec![0; len];
        file.read_exact(&mut samples)?;
        let mut count = 0;
        for p in samples.as_chunks::<4>().0 {
            ensure!(p[3] <= 1, "invalid texture membership");
            count += p[3] as usize;
        }
        ensure!(count >= len.div_ceil(400), "empty reference");
        let probe = Self {
            signature,
            samples,
            count,
            material,
        };
        ensure!(probe.checksum() == header[40..], "corrupt frozen reference");
        Ok(probe)
    }
}

pub(super) fn startup(
    o: &Options,
    play: &mut Play,
    gpu: &Gpu,
    target: &Target,
    mut settings: Option<&mut Lobby>,
    start: Instant,
) -> Result<()> {
    let reference = match &o.capture.reference {
        Some((path, false)) => Some(Reference::open(play, path)?),
        _ => None,
    };
    let mut timer = o
        .capture
        .reference
        .as_ref()
        .map(|_| PassTimer::new(gpu))
        .transpose()?;
    let profile = std::env::var_os("CARVE_TRACE_STREAM").is_some();
    let mut checks = 0;
    let mut readback_time = Duration::ZERO;
    let mut samples = 0;
    let mut first = None;
    let mut last_revision = None;
    let mut worst = Duration::ZERO;
    loop {
        let t = Instant::now();
        let id = play.draw_with_timestamps(
            gpu,
            &target.color,
            &target.depth,
            settings.as_deref_mut(),
            timer.as_mut().map(|t| t.stamp(gpu)),
        )?;
        gpu.wait(id)?;
        let elapsed = start.elapsed();
        samples += 1usize;
        if samples == 1 {
            println!(
                "first controllable frame {:.3} ms  resident layers {}",
                elapsed.as_secs_f64() * 1000.,
                play.world.resident()
            );
        } else {
            worst = worst.max(t.elapsed());
        }
        // With a frozen camera, HUD and tick, no image can change between
        // material publications. A readback of a failed candidate still
        // contributes to wall time before the next qualifying submission.
        if let Some(probe) = &reference
            && first.is_none()
            && last_revision.replace(play.world.published()) != Some(play.world.published())
        {
            let at = Instant::now();
            let n = probe.measure(gpu, target)?;
            let total = probe.count;
            checks += 1;
            readback_time += at.elapsed();
            if profile {
                eprintln!(
                    "coverage n={} t_us={} matched={n} published={}",
                    play.world.resident(),
                    elapsed.as_micros(),
                    play.world.published()
                );
            }
            if n * 100 >= total * 95 {
                first = Some((samples - 1, elapsed, n, total));
            }
        }
        if !play.world.pending() {
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(180),
            "stream did not settle"
        );
    }
    let complete = start.elapsed();
    println!(
        "first complete frame {:.3} ms  streaming frames {}  worst {:.3} ms  resident layers {}  surface errors {}",
        complete.as_secs_f64() * 1000.,
        samples - 1,
        worst.as_secs_f64() * 1000.,
        play.world.resident(),
        play.world.assets.errors
    );
    if let Some(timer) = timer {
        ensure!(play.world.assets.errors == 0, "incomplete stream");
        let times = timer.nanoseconds(gpu)?;
        ensure!(times.len() == samples, "startup timestamp count");
        if let Some(probe) = reference {
            let (index, elapsed, n, total) = first.context("no qualifying textured frame")?;
            println!(
                "first textured frame {:.3} ms  frame={} matched={n} visible={total} gpu_ns={} TIMESTAMP_QUERY passes={samples}",
                elapsed.as_secs_f64() * 1000.,
                index + 1,
                times[index]
            );
            println!(
                "image samples={checks} readback_us={}",
                readback_time.as_micros()
            );
            probe.verify(play, gpu, target)?;
        } else if let Some((file, true)) = &o.capture.reference {
            Reference::freeze(play, gpu, target, file)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frozen_pixels_reject_occlusion_black_and_partial_publication() -> Result<()> {
        let mut flat = [89, 88, 23, 255].repeat(500);
        let mut rgb = flat.clone();
        rgb[..400].copy_from_slice(&[21, 52, 84, 255].repeat(100));
        let probe = Reference::from_masks([0; 32], rgb.clone(), &flat)?;
        assert_eq!(probe.count, 100);
        assert!(Reference::from_masks([0; 32], rgb.clone(), &rgb).is_err());
        assert_eq!(probe.matches(&flat)?, 0);
        flat[..4 * 94].copy_from_slice(&rgb[..4 * 94]);
        assert_eq!(probe.matches(&flat)?, 94);
        flat[..4 * 95].copy_from_slice(&rgb[..4 * 95]);
        assert_eq!(probe.matches(&flat)?, 95);
        assert!(probe.matches(&[0, 0, 0, 255].repeat(500)).is_err());
        Ok(())
    }
}
