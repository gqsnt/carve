//! Compact render-only ghosts. Gameplay never consumes quantized positions.
//! Positions are 1/64 unit, angles 1/128 degree. Second differences make
//! long air arcs cheap. A discontinuity resets the predictor.
use anyhow::{Context, Result, ensure};
use arrayvec::ArrayVec;
use carve_db::MAX_REPLAY;
use carve_sim::{Player, TickRate, Vec3, buttons};

const HEADER: usize = 12;
const KEY_INTERVAL: usize = 128;
const MAX_FRAMES: u32 = 4_000_001;
const POSITION: f32 = 64.;
const ANGLE: f32 = 128.;
const TURN: i32 = 360 * 128;
const SPACE: i32 = 64_000_000;
pub const RECORD_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Frame {
    pub position: Vec3,
    pub pitch: f32,
    pub yaw: f32,
    pub buttons: u32,
    pub ducked: bool,
    pub teleport: bool,
}

impl Frame {
    pub fn from_player(p: &Player, teleport: bool) -> Self {
        Self {
            position: p.position,
            pitch: p.pitch,
            yaw: p.yaw,
            buttons: p.old_buttons & buttons::ALL,
            ducked: p.ducked,
            teleport,
        }
    }

    pub fn interpolate(self, to: Self, alpha: f32) -> Self {
        if to.teleport {
            return if alpha >= 1. { to } else { self };
        }
        let t = alpha.clamp(0., 1.);
        Self {
            position: self.position.lerp(to.position, t),
            pitch: self.pitch + (to.pitch - self.pitch) * t,
            yaw: self.yaw + ((to.yaw - self.yaw + 180.).rem_euclid(360.) - 180.) * t,
            ..if t < 1. { self } else { to }
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Predictor {
    xyz: [i32; 3],
    delta: [i32; 3],
    pitch: i32,
    yaw: i32,
    buttons: u32,
}

fn signed(d: i32) -> u32 {
    ((d as u32) << 1) ^ ((d >> 31) as u32)
}

fn unsign(n: u32) -> i32 {
    ((n >> 1) as i32) ^ (-((n & 1) as i32))
}

fn read_var(src: &[u8], pos: &mut usize) -> Option<u32> {
    let mut value = 0;
    for shift in [0, 7, 14, 21, 28] {
        let v = *src.get(*pos)?;
        *pos += 1;
        if shift == 28 && v >= 16 {
            return None;
        }
        value |= u32::from(v & 127) << shift;
        if v < 128 {
            return Some(value);
        }
    }
    None
}

impl Predictor {
    fn encode(&mut self, f: Frame) -> Option<ArrayVec<u8, 31>> {
        if !f.position.is_finite()
            || f.position.abs().max_element() > SPACE as f32 / POSITION
            || !f.pitch.is_finite()
            || !f.yaw.is_finite()
            || f.pitch.abs() > 90.
            || f.yaw.abs() > 36000.
            || f.buttons & !buttons::ALL != 0
        {
            return None;
        }
        if f.teleport {
            *self = Self::default();
        }
        let mut changes = [0; 6];
        for (i, p) in f.position.to_array().into_iter().enumerate() {
            let at = (p * POSITION).round() as i32;
            let d = at - self.xyz[i];
            changes[i] = signed(d - self.delta[i]);
            self.delta[i] = if f.teleport { 0 } else { d };
            self.xyz[i] = at;
        }
        let pitch = (f.pitch * ANGLE).round() as i32;
        let yaw = ((f.yaw * ANGLE).round() as i32).rem_euclid(TURN);
        changes[3] = signed(pitch - self.pitch);
        changes[4] = signed((yaw - self.yaw + TURN / 2).rem_euclid(TURN) - TURN / 2);
        changes[5] = f.buttons ^ self.buttons;
        self.buttons = f.buttons;
        self.pitch = pitch;
        self.yaw = yaw;
        let mut result = ArrayVec::new();
        // One mask and six varints, each at most five bytes.
        result.push((u8::from(f.teleport) << 7) | (u8::from(f.ducked) << 6));
        for (i, mut n) in changes.into_iter().enumerate() {
            if n == 0 {
                continue;
            }
            result[0] |= 1 << i;
            while n >= 128 {
                result.push((n as u8) | 128);
                n >>= 7;
            }
            result.push(n as u8);
        }
        Some(result)
    }

    fn decode(&mut self, data: &[u8], pos: &mut usize) -> Option<Frame> {
        let mask = *data.get(*pos)?;
        *pos += 1;
        let teleport = mask & 128 != 0;
        if teleport {
            *self = Self::default();
        }
        let mut bits = [0_u32; 6];
        for (i, x) in bits.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                *x = read_var(data, pos)?;
            }
        }
        for (i, x) in bits[..3].iter().enumerate() {
            let d = self.delta[i].checked_add(unsign(*x))?;
            let at = self.xyz[i].checked_add(d)?;
            if !(-SPACE..=SPACE).contains(&at) {
                return None;
            }
            self.xyz[i] = at;
            self.delta[i] = if teleport { 0 } else { d };
        }
        self.pitch = self.pitch.checked_add(unsign(bits[3]))?;
        self.yaw = self.yaw.checked_add(unsign(bits[4]))?.rem_euclid(TURN);
        self.buttons ^= bits[5];
        if !(-11520..=11520).contains(&self.pitch) || self.buttons & !buttons::ALL != 0 {
            return None;
        }
        Some(Frame {
            position: Vec3::from_array(self.xyz.map(|x| x as f32 / POSITION)),
            pitch: self.pitch as f32 / ANGLE,
            yaw: self.yaw as f32 / ANGLE,
            buttons: self.buttons,
            ducked: mask & 64 != 0,
            teleport,
        })
    }
}

/// Reserve the recording buffer once per active slot. Reuse it for retries.
/// A full buffer invalidates the run instead of writing a partial ghost.
pub struct Recorder {
    data: Vec<u8>,
    count: u32,
    state: Predictor,
    finished: bool,
    failed: bool,
}

impl Recorder {
    pub fn new(rate: TickRate) -> Self {
        Self::with_budget(rate, RECORD_BYTES)
    }

    pub fn with_budget(rate: TickRate, bytes: usize) -> Self {
        let mut r = Self {
            data: Vec::with_capacity(bytes.clamp(HEADER + 4, MAX_REPLAY)),
            count: 0,
            state: Predictor::default(),
            finished: false,
            failed: false,
        };
        r.reset(rate);
        r
    }

    pub fn reset(&mut self, rate: TickRate) {
        self.data.clear();
        self.data.extend_from_slice(b"CGH1");
        self.data
            .extend_from_slice(&(rate.interval().as_nanos() as u32).to_le_bytes());
        self.data.extend_from_slice(&0_u32.to_le_bytes());
        self.count = 0;
        self.finished = false;
        self.failed = false;
        self.state = Predictor::default();
    }

    pub fn frames(&self) -> u32 {
        self.count
    }

    pub fn push(&mut self, mut frame: Frame) -> bool {
        if self.finished || self.failed || self.count == MAX_FRAMES {
            self.failed = true;
            return false;
        }
        frame.teleport |= self.count == 0;
        let Some(encoded) = self.state.encode(frame) else {
            self.failed = true;
            return false;
        };
        if self.data.len() + encoded.len() + 4 > self.data.capacity().min(MAX_REPLAY) {
            self.failed = true;
            return false;
        }
        self.data.extend_from_slice(&encoded);
        self.count += 1;
        true
    }

    pub fn seal(&mut self) -> Option<&[u8]> {
        if self.count == 0 || self.failed {
            return None;
        }
        if !self.finished {
            self.data[8..12].copy_from_slice(&self.count.to_le_bytes());
            let crc = crc32fast::hash(&self.data);
            self.data.extend_from_slice(&crc.to_le_bytes());
            self.finished = true;
        }
        Some(&self.data)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Cursor {
    pos: usize,
    state: Predictor,
    tick: u32,
}

impl Cursor {
    fn next(&mut self, data: &[u8]) -> Option<Frame> {
        let f = self.state.decode(data, &mut self.pos)?;
        self.tick += 1;
        Some(f)
    }
}

/// Validate the entire stream at load. Keep a sparse index for scrubbing
/// and a cursor for constant-time sequential playback.
pub struct Ghost {
    rate: TickRate,
    count: u32,
    data: Vec<u8>,
    keys: Vec<Cursor>,
    cursor: Cursor,
    last: Frame,
}

impl Ghost {
    pub fn open(data: Vec<u8>) -> Result<Self> {
        ensure!(
            (HEADER + 5..=MAX_REPLAY).contains(&data.len()),
            "invalid ghost length"
        );
        let u32_at = |offset: usize| -> Result<u32> {
            Ok(u32::from_le_bytes(
                data.get(offset..offset + 4)
                    .context("truncated ghost")?
                    .try_into()?,
            ))
        };
        let end = data.len() - 4;
        ensure!(
            &data[..4] == b"CGH1" && crc32fast::hash(&data[..end]) == u32_at(end)?,
            "invalid ghost signature or checksum"
        );
        let step = u32_at(4)?;
        let rate = TickRate::ALL
            .into_iter()
            .find(|rate| rate.interval().as_nanos() == u128::from(step))
            .context("invalid ghost rate")?;
        let count = u32_at(8)?;
        ensure!(
            (1..=MAX_FRAMES).contains(&count) && count as usize <= end - HEADER,
            "invalid ghost count"
        );
        let mut keys = Vec::with_capacity((count as usize).div_ceil(KEY_INTERVAL));
        let cursor = Cursor {
            pos: HEADER,
            ..Cursor::default()
        };
        let mut scan = cursor;
        for i in 0..count {
            if (i as usize).is_multiple_of(KEY_INTERVAL) {
                keys.push(scan);
            }
            let frame = scan.next(&data[..end]).context("bad frame delta")?;
            ensure!(i > 0 || frame.teleport, "missing initial keyframe");
        }
        ensure!(scan.pos == end, "trailing ghost data");
        Ok(Self {
            rate,
            count,
            data,
            keys,
            cursor,
            last: Frame::default(),
        })
    }

    pub fn rate(&self) -> TickRate {
        self.rate
    }
    pub fn frames(&self) -> u32 {
        self.count
    }
    pub fn frame(&mut self, tick: u32) -> Option<Frame> {
        if tick >= self.count {
            return None;
        }
        if self.cursor.tick == tick + 1 {
            return Some(self.last);
        }
        if self.cursor.tick > tick || tick - self.cursor.tick >= KEY_INTERVAL as u32 {
            self.cursor = *self.keys.get(tick as usize / KEY_INTERVAL)?;
        }
        while self.cursor.tick <= tick {
            self.last = self.cursor.next(&self.data)?;
        }
        Some(self.last)
    }

    pub fn sample(&mut self, tick: u32, alpha: f32) -> Option<Frame> {
        let a = self.frame(tick)?;
        let b = self.frame(tick + 1).unwrap_or(a);
        Some(a.interpolate(b, alpha))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_sim::buttons::{JUMP, RIGHT};

    fn frame(i: u32) -> Frame {
        let t = i as f32 * 0.01;
        Frame {
            position: Vec3::new(
                t * 500.,
                (t * 9.).sin() * 100.,
                200. * t.fract() - 400. * t.fract().powi(2),
            ),
            yaw: t * 90. - 10.,
            pitch: t.sin() * 89.,
            buttons: if i.is_multiple_of(2) { JUMP } else { RIGHT },
            teleport: i.is_multiple_of(100),
            ducked: i % 70 < 3,
        }
    }

    #[test]
    fn bounded_accuracy_and_zero_steady_allocations() -> Result<()> {
        for rate in TickRate::ALL {
            let mut recorder = Recorder::new(rate);
            let info = allocation_counter::measure(|| {
                for i in 0..2048 {
                    assert!(recorder.push(frame(i)));
                }
            });
            assert_eq!(info.count_total, 0);
            let data = recorder.seal().context("missing replay")?;
            assert!(data.len() < 2048 * 12);
            let mut g = Ghost::open(data.to_vec())?;
            assert_eq!(g.rate(), rate);
            assert_eq!(g.frames(), 2048);
            let info = allocation_counter::measure(|| {
                for i in (0..2048).chain([1822, 7, 931, 931, 27, 42, 12]) {
                    let Some(actual) = g.frame(i) else {
                        panic!("missing frame {i}")
                    };
                    let expected = frame(i);
                    assert_eq!(actual.buttons, expected.buttons);
                    assert_eq!(actual.ducked, expected.ducked);
                    assert_eq!(actual.teleport, expected.teleport);
                    assert!((actual.position - expected.position).abs().max_element() <= 1. / 128.);
                    let yaw = (expected.yaw - actual.yaw + 180.).rem_euclid(360.) - 180.;
                    assert!(
                        yaw.abs() <= 0.00394 && (actual.pitch - expected.pitch).abs() <= 1. / 256.
                    );
                }
                assert!(g.frame(2048).is_none());
                assert_eq!(g.sample(99, 0.9), g.frame(99));
            });
            assert_eq!(info.count_total, 0);
        }
        Ok(())
    }

    #[test]
    fn no_wrap_interpolation_across_zero_and_no_partial_recording() {
        let a = Frame {
            yaw: 359.,
            ..Frame::default()
        };
        let b = Frame {
            yaw: 1.,
            ..Frame::default()
        };
        assert_eq!(a.interpolate(b, 0.5).yaw, 360.);
        let mut limited = Recorder::with_budget(TickRate::Hundred, HEADER + 6);
        assert!(limited.push(Frame::default()));
        assert!(!limited.push(a));
        assert!(limited.seal().is_none());
        limited.reset(TickRate::Source);
        assert!(!limited.push(Frame { yaw: f32::NAN, ..a }));
    }

    #[test]
    fn malformed_deltas_and_truncated_streams_are_rejected() -> Result<()> {
        let mut r = Recorder::new(TickRate::Source);
        assert!(r.push(frame(1)));
        assert!(r.push(frame(2)));
        let good = r.seal().context("missing ghost")?;
        for len in 0..good.len() {
            assert!(Ghost::open(good[..len].to_vec()).is_err());
        }
        let mut bytes = good.to_vec();
        bytes[HEADER..HEADER + 6].fill(255);
        let end = bytes.len() - 4;
        let checksum = crc32fast::hash(&bytes[..end]);
        bytes[end..].copy_from_slice(&checksum.to_le_bytes());
        assert!(Ghost::open(bytes).is_err());
        Ok(())
    }
}
