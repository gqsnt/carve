//! CGH3. Lossless packing of the same integer motion deltas as CGH1/2.
//! An unchanged button/stance/pitch group takes one bit. Signed residuals
//! use zigzag + order-zero Exp-Golomb (low bits first). Byte-align only
//! for the occasional view or brush list. All predictor state fits a key.
use super::{BRUSHES, EYE, Frame, Predictor, TURN, TickRate, signed, unsign};

struct Bits<'a> {
    dst: &'a mut Vec<u8>,
    value: u64,
    width: u32,
}

impl<'a> Bits<'a> {
    fn new(dst: &'a mut Vec<u8>, shift: u8) -> Option<Self> {
        let value = if shift == 0 { 0 } else { u64::from(dst.pop()?) };
        Some(Self {
            dst,
            value,
            width: u32::from(shift),
        })
    }

    fn emit(&mut self, n: usize) -> Option<()> {
        if self.dst.len() + n + 4 > self.dst.capacity() {
            return None;
        }
        self.dst.extend_from_slice(&self.value.to_le_bytes()[..n]);
        Some(())
    }

    #[inline]
    fn put(&mut self, bits: u32, width: u32) -> Option<()> {
        // At most 31 held bits and 31 new ones.
        self.value |= u64::from(bits) << self.width;
        self.width += width;
        if self.width >= 32 {
            self.emit(4)?;
            self.value >>= 32;
            self.width -= 32;
        }
        Some(())
    }

    #[inline]
    fn code(&mut self, n: u32) -> Option<()> {
        let v = n.checked_add(1)?;
        let k = v.ilog2();
        // Legal motion residuals span less than 30 magnitude bits.
        if k > 30 {
            return None;
        }
        self.put(1 << k, k + 1)?;
        self.put(v - (1 << k), k)
    }

    fn finish(mut self) -> Option<u8> {
        self.emit(self.width.div_ceil(8) as usize)?;
        Some((self.width & 7) as u8)
    }
}

struct Read<'a> {
    data: &'a [u8],
    bit: usize,
}

impl Read<'_> {
    #[inline]
    fn peek(&self) -> Option<u32> {
        let remaining = self.data.get(self.bit / 8..)?;
        let value = if let Some(window) = remaining.first_chunk::<8>() {
            u64::from_le_bytes(*window)
        } else {
            let mut end = [0; 8];
            end[..remaining.len()].copy_from_slice(remaining);
            u64::from_le_bytes(end)
        };
        Some((value >> (self.bit & 7)) as u32)
    }

    #[inline]
    fn take(&mut self, n: u32) -> Option<u32> {
        let value = self.peek()? & ((1 << n) - 1);
        self.bit += n as usize;
        (self.bit <= self.data.len() * 8).then_some(value)
    }

    #[inline]
    fn code(&mut self) -> Option<u32> {
        let k = self.peek()?.trailing_zeros();
        if k > 30 {
            return None;
        }
        self.bit += k as usize + 1;
        Some((1 << k) - 1 + self.take(k)?)
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Pack {
    shift: u8,
    duck: bool,
    gravity: i8,
    flip: [bool; 2],
    accel: [i32; 3],
    headings: [i32; 4],
}

fn turn(d: i32) -> i32 {
    (d + TURN / 2).rem_euclid(TURN) - TURN / 2
}

impl Pack {
    pub fn new(rate: TickRate) -> Self {
        let gravity = match rate {
            TickRate::Source => -12,
            TickRate::Hundred => -5,
            TickRate::OneTwentyEight => -3,
        };
        Self {
            gravity,
            ..Self::default()
        }
    }

    // Near the apex the position second difference remains approximately
    // gravity * dt². Side input often holds or alternates between ticks.
    fn estimate(&self, axis: usize) -> i32 {
        let a = self.accel[axis];
        if axis == 2 {
            let g = i32::from(self.gravity);
            if a != 0 && (a - g).abs() <= 3 { g } else { 0 }
        } else if a.abs() <= 2 {
            0
        } else if self.flip[axis] {
            -a
        } else {
            a
        }
    }

    // Code the nearest of a few short-term predictors. A constant heading
    // takes two bits. Linear turns and alternating strafes also stay small.
    fn angles(&self) -> [i32; 7] {
        let [a, b, c, d] = self.headings;
        [a, b, 2 * a - b, 2 * b - d, 0, c, d]
    }

    fn advance(&mut self, changes: [u32; 6], duck: bool, yaw: i32) {
        for (i, &n) in changes[..3].iter().enumerate() {
            let a = unsign(n);
            if i < 2 {
                let b = self.accel[i];
                self.flip[i] = a != 0 && b != 0 && (a ^ b) < 0;
            }
            self.accel[i] = a;
        }
        self.headings.rotate_right(1);
        self.headings[0] = yaw;
        self.duck = duck;
    }

    pub fn encode(
        &mut self,
        dst: &mut Vec<u8>,
        state: &mut Predictor,
        frame: Frame,
        flags: u32,
    ) -> Option<()> {
        let mut bits = Bits::new(dst, self.shift)?;
        let v = state.differences(frame, flags)?;
        let extra = frame.teleport || frame.ducked != self.duck || v[3] != 0 || v[5] != 0;
        bits.put(u32::from(extra), 1)?;
        if extra {
            bits.put(
                u32::from(frame.teleport) | (u32::from(frame.ducked) << 1),
                2,
            )?;
            bits.code(v[3])?;
            bits.code(v[5])?;
        }
        for (i, &n) in v[..3].iter().enumerate() {
            bits.code(signed(unsign(n) - self.estimate(i)))?;
        }
        let mut best = (u32::MAX, 0, 0, 0);
        // Prefixes in transmission order: 0, 100, 101, 110, 1110, 11110, 11111.
        for (guess, (prefix, width)) in self.angles().into_iter().zip([
            (0, 1),
            (1, 3),
            (5, 3),
            (3, 3),
            (7, 4),
            (15, 5),
            (31, 5),
        ]) {
            let delta = signed(turn(state.yaw - guess));
            let cost = width + 2 * (delta + 1).ilog2() + 1;
            if cost < best.0 {
                best = (cost, prefix, width, delta);
            }
            if cost == 2 {
                break;
            }
        }
        bits.put(best.1, best.2)?;
        bits.code(best.3)?;
        let shift = bits.finish()?;
        self.shift = if flags != 0 { 0 } else { shift };
        self.advance(v, frame.ducked, state.yaw);
        Some(())
    }

    pub fn decode(
        &mut self,
        data: &[u8],
        pos: &mut usize,
        state: &mut Predictor,
    ) -> Option<(Frame, u32)> {
        let mut bits = Read {
            data,
            bit: *pos * 8 - (8 - self.shift as usize) % 8,
        };
        let mut v = [0; 6];
        let (teleport, ducked) = if bits.take(1)? != 0 {
            let flags = bits.take(2)?;
            v[3] = bits.code()?;
            v[5] = bits.code()?;
            (flags & 1 != 0, flags & 2 != 0)
        } else {
            (false, self.duck)
        };
        for (i, d) in v[..3].iter_mut().enumerate() {
            let a = unsign(bits.code()?).checked_add(self.estimate(i))?;
            if !(-256_000_000..=256_000_000).contains(&a) {
                return None;
            }
            *d = signed(a);
        }
        let guess = if bits.take(1)? == 0 {
            0
        } else {
            match bits.take(2)? {
                0 => 1,
                2 => 2,
                1 => 3,
                _ if bits.take(1)? == 0 => 4,
                _ => 5 + bits.take(1)? as usize,
            }
        };
        let delta = unsign(bits.code()?);
        if !(-TURN / 2..TURN / 2).contains(&delta) {
            return None;
        }
        let angle = self.angles()[guess] + delta;
        v[4] = signed(turn(angle - if teleport { 0 } else { state.yaw }));
        let f = state.apply(v, teleport, ducked)?;
        self.advance(v, ducked, state.yaw);
        *pos = bits.bit.div_ceil(8);
        self.shift = (bits.bit & 7) as u8;
        if v[5] & (EYE | BRUSHES) != 0 {
            if !self.padded(data, *pos) {
                return None;
            }
            self.shift = 0;
        }
        Some(f)
    }

    pub fn padded(&self, data: &[u8], pos: usize) -> bool {
        self.shift == 0
            || pos
                .checked_sub(1)
                .and_then(|i| data.get(i))
                .is_some_and(|b| b >> self.shift == 0)
    }
}
