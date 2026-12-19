//! Compact render-only ghosts. Gameplay never consumes quantized positions.
//! Positions are 1/64 unit, angles 1/128 degree. Second differences make
//! long air arcs cheap. A discontinuity resets the predictor.
mod brushes;
mod pack;
use anyhow::{Context, Result, ensure};
use arrayvec::ArrayVec;
use carve_db::{MAX_REPLAY, RecordId};
use carve_sim::{
    Player, TickRate, Vec3, buttons,
    game::{Map, MapState},
};
use pack::Pack;
use std::sync::{Arc, Weak};

// CGH2 reserves two bits unused by Source movement buttons. They prefix
// optional absolute camera height and BSP brush edits after the motion data.
// The view state persists over portals. No extra bytes on unchanged frames.
const EYE: u32 = 1;
const BRUSHES: u32 = 1 << 6;
// Attack occupies bit 0 in a command. Keep the old CGH eye sentinel by
// mapping only its button delta to the unused bit 11 on disk.
const SHOT: u32 = 1 << 11;
const _: () = assert!(buttons::ATTACK == EYE && buttons::ALL & (SHOT | BRUSHES) == 0);
const STANDING: u16 = 64 * 64;
use brushes::{Brushes, Tail};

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
    fn differences(&mut self, f: Frame, flags: u32) -> Option<[u32; 6]> {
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
        let delta = f.buttons ^ self.buttons;
        changes[5] = (delta & !buttons::ATTACK) | ((delta & buttons::ATTACK) << 11) | flags;
        self.buttons = f.buttons;
        self.pitch = pitch;
        self.yaw = yaw;
        Some(changes)
    }

    fn encode(&mut self, f: Frame, flags: u32) -> Option<ArrayVec<u8, 31>> {
        let changes = self.differences(f, flags)?;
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

    fn decode(&mut self, data: &[u8], pos: &mut usize) -> Option<(Frame, u32)> {
        let mask = *data.get(*pos)?;
        *pos += 1;
        let teleport = mask & 128 != 0;
        let mut bits = [0_u32; 6];
        for (i, x) in bits.iter_mut().enumerate() {
            if mask & (1 << i) != 0 {
                *x = read_var(data, pos)?;
            }
        }
        self.apply(bits, teleport, mask & 64 != 0)
    }

    fn apply(&mut self, bits: [u32; 6], teleport: bool, ducked: bool) -> Option<(Frame, u32)> {
        if teleport {
            *self = Self::default();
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
        let flags = bits[5] & (EYE | BRUSHES);
        let delta = bits[5] ^ flags;
        self.buttons ^= (delta & !SHOT) | ((delta & SHOT) >> 11);
        if !(-11520..=11520).contains(&self.pitch) || self.buttons & !buttons::ALL != 0 {
            return None;
        }
        Some((
            Frame {
                position: Vec3::from_array(self.xyz.map(|x| x as f32 / POSITION)),
                pitch: self.pitch as f32 / ANGLE,
                yaw: self.yaw as f32 / ANGLE,
                buttons: self.buttons,
                ducked,
                teleport,
            },
            flags,
        ))
    }
}

/// Only the live attempt owns filled pages. Exhaustion invalidates
/// the attempt so a partial recording cannot be published.
pub struct Recorder {
    pages: super::pages::Pages,
    limit: usize,
    data: Vec<u8>,
    count: u32,
    state: Predictor,
    pack: Pack,
    eye: u16,
    brushes: Brushes,
    finished: bool,
    failed: bool,
}

impl Drop for Recorder {
    fn drop(&mut self) {
        super::pages::release(&mut self.data)
    }
}
impl Recorder {
    pub fn new(rate: TickRate) -> Self {
        Self::with_budget(rate, RECORD_BYTES)
    }

    pub fn with_budget(rate: TickRate, bytes: usize) -> Self {
        let limit = bytes.clamp(HEADER + 4, MAX_REPLAY);
        let mut r = Self {
            pages: super::pages::Pages::new(limit, 1024),
            limit,
            data: super::pages::initial(),
            count: 0,
            state: Predictor::default(),
            pack: Pack::new(rate),
            eye: STANDING,
            brushes: Brushes::default(),
            finished: false,
            failed: false,
        };
        r.reset(rate);
        r
    }

    pub(super) fn len(&self) -> usize {
        if self.count == 0 {
            0
        } else {
            self.pages.used() + self.data.len()
        }
    }
    pub(super) fn discard(&mut self) {
        self.pages.clear();
        self.data.clear();
        self.count = 0;
        if self.data.capacity() > super::pages::PAGE {
            self.data = super::pages::initial();
        }
    }
    pub fn reset(&mut self, rate: TickRate) {
        self.discard();
        self.data.extend_from_slice(b"CGH1");
        self.data
            .extend_from_slice(&(rate.interval().as_nanos() as u32).to_le_bytes());
        self.data.extend_from_slice(&0_u32.to_le_bytes());
        self.count = 0;
        self.eye = STANDING;
        self.brushes.clear();
        self.finished = false;
        self.failed = false;
        self.state = Predictor::default();
        self.pack = Pack::new(rate);
    }

    pub fn frames(&self) -> u32 {
        self.count
    }

    /// Legacy input without a measured point of view.
    pub fn push(&mut self, frame: Frame) -> bool {
        self.write(frame, 0, &[])
    }

    /// Capture a measured first-person pose without any BSP edits.
    pub fn push_view(&mut self, frame: Frame, eye: f32) -> bool {
        self.capture_changes(frame, eye, std::iter::empty(), std::iter::empty())
    }

    pub(crate) fn capture(&mut self, frame: Frame, eye: f32, map: &Map, io: &MapState) -> bool {
        self.capture_changes(frame, eye, map.brush_changes(io), map.moved_brushes(io))
    }

    fn capture_changes(
        &mut self,
        frame: Frame,
        eye: f32,
        changes: impl Iterator<Item = (u32, bool)> + Clone,
        positions: impl Iterator<Item = (u32, f32)> + Clone,
    ) -> bool {
        if self.data.len() < HEADER || !(1.0..=128.).contains(&eye) {
            self.failed = true;
            return false;
        }
        if self.count == 0 {
            self.data[3] = b'3';
        } else if !matches!(self.data.get(3), Some(b'3' | b'4')) {
            self.failed = true;
            return false;
        }
        let mut flags = 0;
        let mut tail = Tail::new();
        let eye = (eye * POSITION).round() as u16;
        if eye != self.eye {
            flags |= EYE;
            self.eye = eye;
            tail.extend(eye.to_le_bytes());
        }
        let Some(changed) = self.brushes.update(changes, positions, &mut tail) else {
            self.failed = true;
            return false;
        };
        if changed {
            flags |= BRUSHES;
            if self.brushes.has_motion() {
                self.data[3] = b'4';
            }
        }
        self.write(frame, flags, &tail)
    }

    fn write(&mut self, mut frame: Frame, flags: u32, tail: &[u8]) -> bool {
        if self.data.len() < HEADER || self.finished || self.failed || self.count == MAX_FRAMES {
            self.failed = true;
            return false;
        }
        frame.teleport |= self.count == 0;
        if !self.pages.room(&mut self.data, 64 + tail.len() + 4, HEADER) {
            self.failed = true;
            return false;
        }
        if self.data[3] >= b'3' {
            if self
                .pack
                .encode(&mut self.data, &mut self.state, frame, flags)
                .is_none()
            {
                self.failed = true;
                return false;
            }
        } else {
            let Some(encoded) = self.state.encode(frame, flags) else {
                self.failed = true;
                return false;
            };
            if self.pages.used() + self.data.len() + encoded.len() + 4 > self.limit {
                self.failed = true;
                return false;
            }
            self.data.extend_from_slice(&encoded);
        }
        if self.pages.used() + self.data.len() + tail.len() + 4 > self.limit {
            self.failed = true;
            return false;
        }
        self.data.extend_from_slice(tail);
        self.count += 1;
        true
    }

    /// Gather a multi-page recording once at the cold finish boundary.
    pub(super) fn take(&mut self) -> Option<Vec<u8>> {
        self.seal()?;
        // A short section fits in a compact copy. Keep the hot capture
        // page instead of refilling it and shrinking the old one at admission.
        if self.data.len() < super::pages::PAGE / 2 {
            let out = self.data.clone();
            self.data.clear();
            return Some(out);
        }
        let next = super::pages::initial();
        Some(std::mem::replace(&mut self.data, next))
    }

    pub fn seal(&mut self) -> Option<&[u8]> {
        if self.count == 0 || self.failed {
            return None;
        }
        if !self.finished {
            self.pages.flatten(&mut self.data, HEADER);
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
    pack: Pack,
    tick: u32,
    eye: u16,
    // Keep an offset rather than a full brush list at every seek key.
    brushes: u32,
}

impl Cursor {
    fn next(&mut self, data: &[u8]) -> Option<Frame> {
        let (f, flags) = if data[3] >= b'3' {
            self.pack.decode(data, &mut self.pos, &mut self.state)?
        } else {
            self.state.decode(data, &mut self.pos)?
        };
        if flags != 0 {
            if self.eye == 0 {
                return None;
            }
            if flags & EYE != 0 {
                self.eye = u16::from_le_bytes(data.get(self.pos..self.pos + 2)?.try_into().ok()?);
                self.pos += 2;
                if !(64..=8192).contains(&self.eye) {
                    return None;
                }
            }
            if flags & BRUSHES != 0 {
                self.brushes = self.pos as u32;
                Brushes::read(data, &mut self.pos)?;
            }
        }
        self.tick += 1;
        Some(f)
    }
}

/// Validate the entire stream at load. Keep a sparse index for scrubbing
/// and a cursor for constant-time sequential playback.
struct Tape {
    rate: TickRate,
    count: u32,
    data: Arc<[u8]>,
    keys: Vec<Cursor>,
}

/// Session-local decoder. Seeking never changes any other viewer's cursor.
#[derive(Clone)]
pub struct Ghost {
    tape: Arc<Tape>,
    cursor: Cursor,
    last: Frame,
}

/// Cooperate from the instant of the first request (even while it is
/// queued). Retain neither recording nor index after the last viewer.
pub(super) struct Pool<T>(Vec<(RecordId, Weak<T>)>);

impl<T> Default for Pool<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}
impl<T> Pool<T> {
    pub(super) fn acquire(
        &mut self,
        id: RecordId,
        prepare: impl FnOnce() -> Result<Arc<T>>,
    ) -> Result<Arc<T>> {
        self.0.retain(|(_, ticket)| ticket.strong_count() != 0);
        if let Some(ticket) = self
            .0
            .iter()
            .find(|(k, _)| *k == id)
            .and_then(|(_, w)| w.upgrade())
        {
            return Ok(ticket);
        }
        let ticket = prepare()?;
        self.0.push((id, Arc::downgrade(&ticket)));
        Ok(ticket)
    }
}

impl Ghost {
    pub fn open(data: Vec<u8>) -> Result<Self> {
        Self::validate(data, None)
    }

    pub(super) fn validate(
        data: impl AsRef<[u8]> + Into<Arc<[u8]>>,
        map: Option<&Map>,
    ) -> Result<Self> {
        ensure!(
            (HEADER + 5..=MAX_REPLAY).contains(&data.as_ref().len()),
            "invalid ghost length"
        );
        let data = data.into();
        let u32_at = |offset: usize| -> Result<u32> {
            Ok(u32::from_le_bytes(
                data.get(offset..offset + 4)
                    .context("truncated ghost")?
                    .try_into()?,
            ))
        };
        let end = data.len() - 4;
        ensure!(
            matches!(&data[..4], b"CGH1" | b"CGH2" | b"CGH3" | b"CGH4")
                && crc32fast::hash(&data[..end]) == u32_at(end)?,
            "invalid ghost signature or checksum"
        );
        let step = u32_at(4)?;
        let rate = TickRate::ALL
            .into_iter()
            .find(|rate| rate.interval().as_nanos() == u128::from(step))
            .context("invalid ghost rate")?;
        let count = u32_at(8)?;
        ensure!(
            (1..=MAX_FRAMES).contains(&count)
                && count as usize <= (end - HEADER) * 8 / if data[3] >= b'3' { 6 } else { 8 },
            "invalid ghost count"
        );
        let mut keys = Vec::with_capacity((count as usize).div_ceil(KEY_INTERVAL));
        let cursor = Cursor {
            pos: HEADER,
            eye: if data[3] == b'1' { 0 } else { STANDING },
            pack: Pack::new(rate),
            ..Cursor::default()
        };
        let mut scan = cursor;
        for i in 0..count {
            if (i as usize).is_multiple_of(KEY_INTERVAL) {
                keys.push(scan);
            }
            let previous = scan.brushes;
            let frame = scan.next(&data[..end]).context("bad frame delta")?;
            if previous != scan.brushes
                && let Some(map) = map
            {
                let mut offset = scan.brushes as usize;
                let changes =
                    Brushes::read(&data[..end], &mut offset).context("invalid brush list")?;
                changes.apply(map, &mut MapState::default())?;
            }
            ensure!(i > 0 || frame.teleport, "missing initial keyframe");
        }
        ensure!(
            scan.pos == end && scan.pack.padded(&data, end),
            "trailing ghost data"
        );
        Ok(Self {
            tape: Arc::new(Tape {
                rate,
                count,
                data,
                keys,
            }),
            cursor,
            last: Frame::default(),
        })
    }

    pub fn rate(&self) -> TickRate {
        self.tape.rate
    }
    pub fn frames(&self) -> u32 {
        self.tape.count
    }
    pub fn frame(&mut self, tick: u32) -> Option<Frame> {
        if tick >= self.tape.count {
            return None;
        }
        if self.cursor.tick == tick + 1 {
            return Some(self.last);
        }
        if self.cursor.tick > tick || tick - self.cursor.tick >= KEY_INTERVAL as u32 {
            self.cursor = *self.tape.keys.get(tick as usize / KEY_INTERVAL)?;
        }
        while self.cursor.tick <= tick {
            self.last = self.cursor.next(&self.tape.data)?;
        }
        Some(self.last)
    }

    pub fn eye(&self) -> u16 {
        self.cursor.eye
    }

    /// The caller provides a dedicated, initially empty spectator state.
    /// The map is touched only on an actual change or seek across one.
    pub(super) fn sync_brushes(
        &self,
        map: &Map,
        io: &mut MapState,
        previous: &mut u32,
    ) -> Result<()> {
        let next = self.cursor.brushes;
        if next != *previous {
            if next == 0 {
                Brushes::default().apply(map, io)?;
            } else {
                let mut offset = next as usize;
                let changes =
                    Brushes::read(&self.tape.data, &mut offset).context("invalid brush list")?;
                changes.apply(map, io)?;
            }
            *previous = next;
        }
        Ok(())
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
    fn signed_door_positions_validate_against_the_current_mover() -> Result<()> {
        use carve_bsp::{
            Entities,
            collision::{CollisionBuilder, Level},
        };
        let map = Map::compile(Level {
            collision: CollisionBuilder::default().finish(),
            models: vec![],
            entities: Entities::parse(
                br#"
            {"classname" "worldspawn"}
            {"classname" "func_door_rotating" "distance" "90"}
            {"classname" "func_movelinear" "movedistance" "512"}
            {"classname" "func_door_rotating" "distance" "90" "spawnflags" "16"}
            "#
                .to_vec(),
            )?,
        })?;
        let mut r = Recorder::new(TickRate::Hundred);
        let mut io = MapState::default();
        for n in 0..=180 {
            map.replay_offsets(&mut io, &[(1, n as f32 - 90.), (2, 20.), (3, 10.)])?;
            assert!(r.capture(frame(n), 64., &map, &io));
        }
        let blob = r.seal().context("missing door ghost")?;
        let mut ghost = Ghost::validate(blob.to_vec(), Some(&map))?;
        let mut previous = 0;
        for i in [180, 90, 8, 179, 1, 122, 16, 0] {
            assert!(ghost.frame(i).is_some());
            ghost.sync_brushes(&map, &mut io, &mut previous)?;
            assert!(
                map.moved_brushes(&io)
                    .eq([(1, i as f32 - 90.), (2, 20.), (3, 10.)]
                        .into_iter()
                        .filter(|x| x.1 != 0.))
            );
        }
        for item in [(1, -91.), (2, -1.), (3, -1.)] {
            let mut r = Recorder::new(TickRate::Hundred);
            assert!(r.capture_changes(frame(0), 64., std::iter::empty(), [item].into_iter()));
            let blob = r.seal().context("missing invalid door fixture")?;
            assert!(Ghost::validate(blob.to_vec(), Some(&map)).is_err());
        }
        Ok(())
    }

    #[test]
    fn exact_platform_distance_survives_reversals_empty_lists_and_seeks() -> Result<()> {
        use carve_bsp::{
            Entities,
            collision::{CollisionBuilder, Level},
        };
        let map = Map::compile(Level {
            collision: CollisionBuilder::default().finish(),
            models: vec![],
            entities: Entities::parse(
                br#"
          {"classname" "worldspawn"}
          {"classname" "func_movelinear" "movedir" "-90 0 0" "movedistance" "512"}
          {"classname" "func_brush"}
        "#
                .to_vec(),
            )?,
        })?;
        let mut r = Recorder::new(TickRate::Hundred);
        let mut io = MapState::default();
        let edits = |i: u32| {
            if (90..520).contains(&i) {
                &[(2, false)][..]
            } else {
                &[][..]
            }
        };
        let position = |i: u32| {
            (132..930)
                .contains(&i)
                .then(|| (1, (399 - i.abs_diff(531)) as f32 * 1.125 + 0.125))
        };
        let info = allocation_counter::measure(|| {
            for i in 0..1024 {
                map.replay_brushes(&mut io, edits(i)).unwrap();
                map.replay_offsets(&mut io, position(i).as_slice()).unwrap();
                assert!(r.capture(frame(i), 47.125, &map, &io));
            }
        });
        assert_eq!(info.count_total, 0);
        let data = r.seal().context("missing replay")?;
        assert_eq!(&data[..4], b"CGH4");
        let mut ghost = Ghost::validate(data.to_vec(), Some(&map))?;
        let mut previous = 0;
        let info = allocation_counter::measure(|| {
            for i in (0..1024).chain([520, 120, 930, 929, 124, 145, 0, 319, 682, 42]) {
                assert!(ghost.frame(i).is_some());
                ghost.sync_brushes(&map, &mut io, &mut previous).unwrap();
                assert_eq!(ghost.eye(), 3016);
                assert!(map.brush_changes(&io).eq(edits(i).iter().copied()));
                assert_eq!(map.moved_brushes(&io).next(), position(i));
            }
        });
        assert_eq!(info.count_total, 0);
        let mut r = Recorder::new(TickRate::Hundred);
        assert!(r.capture_changes(frame(0), 64., std::iter::empty(), [(1, 514.)].into_iter()));
        let blob = r.seal().context("view")?;
        assert!(Ghost::validate(blob.to_vec(), Some(&map)).is_err());
        for shift in [0, 1, 2, 3] {
            let mut corrupted = blob.to_vec();
            let end = corrupted.len() - 4;
            match shift {
                0 => corrupted[3] = b'3',
                1 => corrupted[end - 4..end].copy_from_slice(&f32::NAN.to_le_bytes()),
                2 => corrupted[end - 5] = 0,
                _ => corrupted[end - 6] = 17,
            }
            let crc = crc32fast::hash(&corrupted[..end]);
            corrupted[end..].copy_from_slice(&crc.to_le_bytes());
            assert!(Ghost::open(corrupted).is_err());
        }
        Ok(())
    }

    #[test]
    fn camera_and_brush_keys_survive_portals_and_bidirectional_seeks() -> Result<()> {
        use carve_bsp::{
            Entities,
            collision::{CollisionBuilder, Level},
        };
        let map = Map::compile(Level {
            collision: CollisionBuilder::default().finish(),
            entities: Entities::parse(
                br#"
                { "classname" "worldspawn" }
                { "classname" "func_breakable" }
                { "classname" "func_brush" "StartDisabled" "1" }
            "#
                .to_vec(),
            )?,
            models: vec![],
        })?;
        let edits = |i| -> &[(u32, bool)] {
            match i {
                11..=220 => &[(1, false)],
                221..=680 => &[(1, false), (2, true)],
                _ => &[],
            }
        };
        let eye = |i| if (51..701).contains(&i) { 47.125 } else { 64. };
        let mut r = Recorder::new(TickRate::Hundred);
        let info = allocation_counter::measure(|| {
            for i in 0..1024 {
                assert!(r.capture_changes(
                    frame(i),
                    eye(i),
                    edits(i).iter().copied(),
                    std::iter::empty()
                ));
            }
        });
        assert_eq!(info.count_total, 0);
        let mut g = Ghost::open(r.seal().context("missing replay")?.to_vec())?;
        let mut io = MapState::default();
        let mut key = 0;
        let info = allocation_counter::measure(|| {
            for i in (0..1024).chain([220, 510, 9, 221, 11, 220, 10, 709, 166, 0]) {
                let pose = g.frame(i);
                assert_eq!(pose.map(|f| f.buttons), Some(frame(i).buttons));
                assert_eq!(g.eye(), (eye(i) * 64.) as u16);
                assert!(g.sync_brushes(&map, &mut io, &mut key).is_ok());
                assert!(map.brush_changes(&io).eq(edits(i).iter().copied()));
            }
        });
        assert_eq!(info.count_total, 0);
        assert!(
            map.replay_brushes(&mut io, &[(1, false), (1, true)])
                .is_err()
        );
        assert!(map.replay_brushes(&mut io, &[(u32::MAX, true)]).is_err());
        assert!(map.brush_changes(&io).next().is_none());
        Ok(())
    }

    #[test]
    fn concurrent_viewers_share_validation_but_not_cursors() -> Result<()> {
        use carve_bsp::{
            Entities,
            collision::{CollisionBuilder, Level},
        };
        let map = Map::compile(Level {
            collision: CollisionBuilder::default().finish(),
            entities: Entities::parse(br#"{ "classname" "worldspawn" }"#.to_vec())?,
            models: vec![],
        })?;
        let mut r = Recorder::new(TickRate::Hundred);
        for i in 0..400 {
            assert!(r.push(frame(i)));
        }
        let data = r.seal().context("missing replay")?;
        let mut pool = Pool::default();
        let first_ticket = pool.acquire(RecordId(1), || {
            Ghost::validate(data.to_vec(), Some(&map)).map(Arc::new)
        })?;
        let mut a = (*first_ticket).clone();
        assert!(a.frame(234).is_some());
        let second_ticket = pool.acquire(RecordId(1), || anyhow::bail!("second read"))?;
        let mut b = (*second_ticket).clone();
        assert!(Arc::ptr_eq(&a.tape, &b.tape));
        let first = b.frame(0);
        assert!(first.is_some() && first != a.frame(234));
        assert_eq!(a.frame(0), first);
        let c = pool.acquire(RecordId(2), || {
            Ghost::validate(data.to_vec(), Some(&map)).map(Arc::new)
        })?;
        assert!(!Arc::ptr_eq(&a.tape, &c.tape));
        let weak = Arc::downgrade(&a.tape);
        drop(first_ticket);
        drop(second_ticket);
        drop(a);
        assert!(weak.upgrade().is_some());
        drop(b);
        assert!(weak.upgrade().is_none());
        assert!(
            pool.acquire(RecordId(1), || anyhow::bail!("record removed"))
                .is_err()
        );
        assert_eq!(pool.0.len(), 1);
        Ok(())
    }

    #[test]
    fn view_extensions_are_validated_even_with_an_intact_checksum() -> Result<()> {
        for legacy in [true, false] {
            let mut r = Recorder::new(TickRate::Hundred);
            let expected: &[u8] = if legacy {
                r.data[3] = b'2';
                assert!(r.write(Frame::default(), EYE | BRUSHES, &[192, 11, 2, 2, 5]));
                &[160, 65, 192, 11, 2, 2, 5]
            } else {
                assert!(r.capture_changes(
                    Frame::default(),
                    47.,
                    [(1, false), (2, true)].into_iter(),
                    std::iter::empty()
                ));
                &[11, 20, 46, 192, 11, 2, 2, 5]
            };
            let blob = r.seal().context("missing replay")?;
            assert_eq!(&blob[HEADER..blob.len() - 4], expected);
            let mut ghost = Ghost::open(blob.to_vec())?;
            assert!(ghost.frame(0).is_some());
            assert_eq!(ghost.eye(), 47 * 64);
            let start = HEADER + expected.len() - 5;
            for (index, bad) in [
                (3, b'1'),
                (start + 1, 255),
                (start + 2, 65),
                (start + 3, 0),
                (start + 4, 3),
            ] {
                let mut corrupted = blob.to_vec();
                corrupted[index] = bad;
                let end = corrupted.len() - 4;
                let crc = crc32fast::hash(&corrupted[..end]);
                corrupted[end..].copy_from_slice(&crc.to_le_bytes());
                assert!(Ghost::open(corrupted).is_err());
            }
        }
        let mut r = Recorder::with_budget(TickRate::Source, HEADER + 10);
        assert!(!r.capture_changes(
            Frame::default(),
            47.,
            [(1, false), (2, true)].into_iter(),
            std::iter::empty()
        ));
        assert!(r.seal().is_none());
        Ok(())
    }

    #[test]
    fn lossless_compared_with_legacy_on_wide_deltas_and_random_seeks() -> Result<()> {
        let mut seed = 74835719u32;
        let mut random = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed
        };
        for rate in TickRate::ALL {
            let mut legacy = Recorder::new(rate);
            let mut compact = Recorder::new(rate);
            let mut heights = Vec::new();
            for i in 0..8192 {
                let mut f = frame(i);
                if i % 7 < 3 {
                    let mut coordinate = || match random() % 4 {
                        0 => 1_000_000.,
                        1 => -1_000_000.,
                        _ => random() as i32 as f32 * 0.0004,
                    };
                    f.position = Vec3::new(coordinate(), coordinate(), coordinate());
                    f.pitch = if i % 3 == 0 { 90. } else { -90. };
                    f.yaw = random() as i32 as f32 / 65536.;
                    f.buttons = random() & buttons::ALL;
                }
                let eye = 64 + (random() % 8129) as u16;
                heights.push(eye);
                assert!(legacy.push(f) && compact.push_view(f, f32::from(eye) / 64.));
            }
            let mut a = Ghost::open(legacy.seal().context("legacy")?.to_vec())?;
            let mut b = Ghost::open(compact.seal().context("packed")?.to_vec())?;
            for i in (0..8192).chain((0..400).map(|_| random() % 8192)) {
                let expected = a.frame(i).context("legacy frame")?;
                assert_eq!(b.frame(i), Some(expected));
                assert_eq!(b.eye(), heights[i as usize]);
            }
        }
        Ok(())
    }

    #[test]
    fn short_codes_work_to_the_last_byte_and_reject_nonzero_padding() -> Result<()> {
        let mut r = Recorder::new(TickRate::OneTwentyEight);
        for _ in 0..8000 {
            assert!(r.push_view(Frame::default(), 64.));
        }
        let blob = r.seal().context("empty")?;
        assert_eq!(blob.len(), HEADER + (8000usize * 6 + 4).div_ceil(8) + 4);
        let mut g = Ghost::open(blob.to_vec())?;
        assert_eq!(g.frame(7999), Some(Frame::default()));
        for b in 0..8 {
            let mut bad = blob.to_vec();
            let end = bad.len() - 4;
            bad[end - 1] ^= 1 << b;
            let crc = crc32fast::hash(&bad[..end]);
            bad[end..].copy_from_slice(&crc.to_le_bytes());
            assert!(Ghost::open(bad).is_err());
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
