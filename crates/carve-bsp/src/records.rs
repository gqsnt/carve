use anyhow::{Result, ensure};
use glam::Vec3;

/// Fixed record boundaries are checked once. Field offsets below are constants
/// from the corresponding disk layout, never offsets supplied by the file.
pub(crate) struct Rows {
    bytes: Vec<u8>,
    stride: usize,
}

impl Rows {
    pub fn new(bytes: Vec<u8>, stride: usize) -> Result<Self> {
        ensure!(
            bytes.len().is_multiple_of(stride),
            "{} bytes for {stride}-byte records",
            bytes.len()
        );
        Ok(Self { bytes, stride })
    }

    pub fn len(&self) -> usize {
        self.bytes.len() / self.stride
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = Row<'_>> {
        self.bytes.chunks_exact(self.stride).map(Row)
    }

    #[inline]
    pub fn get(&self, index: usize) -> Result<Row<'_>> {
        ensure!(index < self.len(), "record {index} out of {}", self.len());
        let start = index * self.stride;
        Ok(Row(&self.bytes[start..start + self.stride]))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Row<'a>(pub &'a [u8]);

impl Row<'_> {
    pub fn u16(self, i: usize) -> u16 {
        u16::from_le_bytes([self.0[i], self.0[i + 1]])
    }
    pub fn i16(self, i: usize) -> i16 {
        self.u16(i) as i16
    }
    pub fn u32(self, i: usize) -> u32 {
        u32::from_le_bytes([self.0[i], self.0[i + 1], self.0[i + 2], self.0[i + 3]])
    }
    pub fn i32(self, i: usize) -> i32 {
        self.u32(i) as i32
    }
    pub fn float(self, i: usize) -> f32 {
        f32::from_bits(self.u32(i))
    }
    pub fn vec3(self, i: usize) -> Vec3 {
        Vec3::new(self.float(i), self.float(i + 4), self.float(i + 8))
    }
}

pub(crate) fn range(start: usize, count: usize, len: usize) -> Result<std::ops::Range<usize>> {
    ensure!(
        start <= len && count <= len - start,
        "range {start}+{count} out of {len}"
    );
    Ok(start..start + count)
}
