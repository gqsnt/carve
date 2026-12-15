use anyhow::{Result, bail, ensure};

/// Source bit buffers advance from low to high bits within a byte. A nested
/// reader shares storage but cannot read outside its declared message.
#[derive(Clone, Copy)]
pub(super) struct Bits<'a> {
    bytes: &'a [u8],
    pub pos: usize,
    limit: usize,
}

impl<'a> Bits<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            limit: bytes.len().saturating_mul(8),
        }
    }
    pub fn left(self) -> usize {
        self.limit - self.pos
    }

    pub fn take(&mut self, n: usize) -> Result<Self> {
        let start = self.pos;
        self.skip(n)?;
        Ok(Self {
            bytes: self.bytes,
            pos: start,
            limit: self.pos,
        })
    }

    pub fn skip(&mut self, n: usize) -> Result<()> {
        ensure!(
            n <= self.left(),
            "cannot skip {n} bits at {} ({} left)",
            self.pos,
            self.left()
        );
        self.pos += n;
        Ok(())
    }

    pub fn skip_field(&mut self, width: u32) -> Result<()> {
        let n = self.read(width)?;
        self.skip(n as usize)
    }

    #[inline]
    pub fn read(&mut self, n: u32) -> Result<u32> {
        ensure!(
            n <= 32 && n as usize <= self.left(),
            "cannot read {n} bits at {} ({} left)",
            self.pos,
            self.left()
        );
        let index = self.pos / 8;
        let shift = self.pos % 8;
        self.pos += n as usize;
        let mut bytes = [0; 8];
        let count = (self.bytes.len() - index).min(8);
        bytes[..count].copy_from_slice(&self.bytes[index..index + count]);
        Ok(((u64::from_le_bytes(bytes) >> shift) & ((1_u64 << n) - 1)) as u32)
    }

    pub fn flag(&mut self) -> Result<bool> {
        Ok(self.read(1)? != 0)
    }
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.read(32)?))
    }
    pub fn var(&mut self) -> Result<u32> {
        let mut value = 0;
        for shift in (0..32).step_by(7) {
            let b = self.read(8)?;
            ensure!(shift < 28 || b <= 15, "varint overflow");
            value |= (b & 127) << shift;
            if b < 128 {
                return Ok(value);
            }
        }
        bail!("invalid varint")
    }
    pub fn index_delta(&mut self) -> Result<usize> {
        let width = match self.read(2)? {
            0 => 4,
            1 => 8,
            2 => 12,
            _ => 32,
        };
        Ok(self.read(width)? as usize)
    }

    pub fn string(&mut self) -> Result<String> {
        let mut bytes = Vec::new();
        loop {
            let ch = self.read(8)? as u8;
            if ch == 0 {
                break;
            }
            ensure!(bytes.len() < 65_536, "unterminated network string");
            bytes.push(ch);
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
    pub fn coord(&mut self) -> Result<f32> {
        let integer = self.flag()?;
        let fraction = self.flag()?;
        if !integer && !fraction {
            return Ok(0.);
        }
        let sign = if self.flag()? { -1. } else { 1. };
        let whole = if integer { self.read(14)? + 1 } else { 0 };
        let frac = if fraction { self.read(5)? } else { 0 };
        Ok(sign * (whole as f32 + frac as f32 / 32.))
    }

    pub fn multiplayer_coord(&mut self, integer: bool, low: bool) -> Result<f32> {
        let width = if self.flag()? { 11 } else { 14 };
        let present = self.flag()?;
        if integer && !present {
            return Ok(0.);
        }
        let sign = if self.flag()? { -1. } else { 1. };
        let mut value = if present {
            (self.read(width)? + 1) as f32
        } else {
            0.
        };
        if !integer {
            let fraction = if low { 3 } else { 5 };
            value += self.read(fraction)? as f32 / (1u32 << fraction) as f32;
        }
        Ok(sign * value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_and_unaligned() -> Result<()> {
        let mut r = Bits::new(&[0x09, 0x10, 0x20, 0x30, 0x40, 0x50]);
        let mut s = r.take(5)?;
        assert_eq!(s.read(4)?, 9);
        assert!(s.read(2).is_err());
        assert_eq!(r.read(32)?, 0x01810080);
        assert!(r.read(33).is_err());
        assert!(r.skip(usize::MAX).is_err());
        assert!(Bits::new(&[255; 8]).var().is_err());
        Ok(())
    }
}
