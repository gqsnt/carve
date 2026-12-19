use crate::{
    Bsp, Vec3,
    directory::{decompress, lump::GAME},
    records::{Row, range},
};
use anyhow::{Context, Result, bail, ensure};
use std::io::{Read, Seek};

#[derive(Debug, Clone, Copy)]
pub struct StaticProp {
    pub model: u16,
    pub position: Vec3,
    pub angles: Vec3,
    pub solid: u8,
    pub flags: u8,
    pub fade_min_dist: f32,
    pub fade_max_dist: f32,
    pub forced_fade_scale: f32,
    pub first_leaf: u16,
    pub leaf_count: u16,
    pub skin: i32,
}

impl StaticProp {
    /// `STATIC_PROP_SCREEN_SPACE_FADE` from Source `bspflags.h`: fade distances
    /// are projected screen sizes rather than Hammer world units.
    pub const SCREEN_SPACE_FADE: u8 = 0x20;
}

#[derive(Default, Debug)]
pub struct StaticProps {
    pub names: Vec<Box<str>>,
    pub leaves: Vec<u16>,
    pub props: Vec<StaticProp>,
}

impl<R: Read + Seek> Bsp<R> {
    /// Client import stage. A game lump's embedded directory has absolute
    /// offsets even when the static-prop records are compressed separately.
    pub fn static_props(&mut self) -> Result<StaticProps> {
        let start = self.header().checked(GAME)?.offset;
        let bytes = self.read_lump(GAME)?;
        if bytes.is_empty() {
            return Ok(StaticProps::default());
        }
        let header = Row(bytes.get(..4).context("game lump count")?);
        let count = header.u32(0) as usize;
        ensure!(count <= 256, "excessive game lump count");
        let records = &bytes[range(4, count * 16, bytes.len())?];
        for record in records.as_chunks::<16>().0.iter().map(|b| Row(b)) {
            if &record.0[..4] != b"prps" {
                continue;
            }
            let offset = record
                .u32(8)
                .checked_sub(start)
                .context("invalid static prop offset")? as usize;
            ensure!(offset >= 4 + records.len(), "static prop header alias");
            let raw = bytes
                .get(offset..)
                .context("static prop offset outside lump")?;
            let length = record.u32(12);
            ensure!(length <= 32 * 1024 * 1024, "oversized static props");
            let decoded;
            let data = if record.u16(4) & 1 != 0 {
                decoded = decompress(raw, length)?;
                &decoded
            } else {
                raw.get(..length as usize)
                    .context("static props outside lump")?
            };
            return StaticProps::parse(data, record.u16(6));
        }
        Ok(StaticProps::default())
    }
}

fn section<'a>(data: &mut &'a [u8], stride: usize, limit: usize) -> Result<&'a [u8]> {
    let count = Row(data.get(..4).context("static prop count")?).u32(0) as usize;
    ensure!(count <= limit, "excessive static prop count");
    let (a, b) = data[4..]
        .split_at_checked(count * stride)
        .context("truncated static prop records")?;
    *data = b;
    Ok(a)
}

impl StaticProps {
    fn parse(mut data: &[u8], version: u16) -> Result<Self> {
        let stride = match version {
            4 => 56,
            5 => 60,
            6 => 64,
            10 => 72,
            _ => bail!("static prop version {version}"),
        };
        let dict = section(&mut data, 128, 65536)?;
        let leaves = section(&mut data, 2, 4_194_304)?;
        let records = section(&mut data, stride, 262144)?;
        let names = dict
            .as_chunks::<128>()
            .0
            .iter()
            .map(|name| {
                let end = name.iter().position(|&x| x == 0).unwrap_or(128);
                String::from_utf8_lossy(&name[..end])
                    .replace('\\', "/")
                    .to_ascii_lowercase()
                    .into_boxed_str()
            })
            .collect::<Vec<_>>();
        let mut props = Vec::with_capacity(records.len() / stride);
        for r in records.chunks_exact(stride).map(Row) {
            // Optional visual fields cannot poison collision import. The
            // v4 record ends after its lighting origin, with no fade scale.
            let distance = |at| {
                let v = r.float(at);
                if v.is_finite() && v > 0. { v } else { 0. }
            };
            let prop = StaticProp {
                position: r.vec3(0),
                angles: r.vec3(12),
                model: r.u16(24),
                solid: r.0[30],
                flags: r.0[31],
                fade_min_dist: distance(36),
                fade_max_dist: distance(40),
                forced_fade_scale: if version >= 5 { distance(56) } else { 1. },
                first_leaf: r.u16(26),
                leaf_count: r.u16(28),
                skin: r.i32(32),
            };
            let last = usize::from(r.u16(26)) + usize::from(r.u16(28));
            ensure!(
                usize::from(prop.model) < names.len()
                    && last <= leaves.len() / 2
                    && prop.position.abs().max_element() <= 1e7
                    && prop.position.is_finite()
                    && prop.angles.is_finite()
                    && prop.angles.abs().max_element() <= 1e7,
                "invalid static prop"
            );
            props.push(prop);
        }
        let leaves = leaves
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        Ok(Self {
            names,
            props,
            leaves,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn static_prop_fade_fields_match_each_record_stride() -> Result<()> {
        for (version, stride) in [(4, 56), (5, 60), (6, 64), (10, 72)] {
            let mut data = vec![0; 140 + 2 * stride];
            data[0] = 1;
            data[136] = 2;
            let (first, second) = data[140..].split_at_mut(stride);
            first[30] = 6;
            first[31] = 0x85;
            first[32] = 9;
            first[36..40].copy_from_slice(&12.5f32.to_le_bytes());
            first[40..44].copy_from_slice(&768f32.to_le_bytes());
            second[36..40].copy_from_slice(&f32::NAN.to_le_bytes());
            second[40..44].copy_from_slice(&(-1f32).to_le_bytes());
            if version > 4 {
                first[56..60].copy_from_slice(&1.5f32.to_le_bytes());
                second[56..60].copy_from_slice(&f32::INFINITY.to_le_bytes());
            }
            let result = StaticProps::parse(&data, version)?;
            let prop = result.props[0];
            assert_eq!((prop.solid, prop.flags, prop.skin), (6, 0x85, 9));
            assert_eq!((prop.fade_min_dist, prop.fade_max_dist), (12.5, 768.));
            assert_eq!(prop.forced_fade_scale, if version == 4 { 1. } else { 1.5 });
            let other = result.props[1];
            assert_eq!((other.fade_min_dist, other.fade_max_dist), (0., 0.));
            assert_eq!(other.forced_fade_scale, if version == 4 { 1. } else { 0. });
            assert!(StaticProps::parse(&data[..data.len() - 1], version).is_err());
        }
        Ok(())
    }

    #[test]
    fn short_records_and_unknown_versions_fail() {
        for n in 0..12 {
            assert!(StaticProps::parse(&[0; 12][..n], 10).is_err());
        }
        assert!(StaticProps::parse(&[0; 12], 10).is_ok());
        assert!(StaticProps::parse(&[0; 12], 1024).is_err());
        assert!(StaticProps::parse(&[255; 12], 6).is_err());
    }
}
