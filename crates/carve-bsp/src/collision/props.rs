//! Optional collision-only supplement built by a client with access to
//! installed model data. The server never opens the archive or models.
use super::Plane;
use crate::{Bounds, Header, Vec3, records::Row};
use anyhow::{Context, Result, ensure};
use crc32fast::Hasher;
use std::io::{Read, Write};

#[derive(Clone, Debug)]
pub struct Hull {
    pub bounds: Bounds,
    pub planes: Vec<Plane>,
}

const MAX_BYTES: u64 = 40 * 1024 * 1024;
const MAX_HULLS: usize = 131072;

impl Header {
    /// Stable map directory identity. Detects stale local imports across
    /// revisions and repacks. The CRC is not an authenticity guarantee.
    pub fn directory_id(&self) -> u32 {
        let mut h = Hasher::new();
        h.update(&self.file_len.to_le_bytes());
        h.update(&self.version.to_le_bytes());
        h.update(&self.revision.to_le_bytes());
        for l in self.lumps {
            for v in [l.offset, l.size, l.version, l.uncompressed_size] {
                h.update(&v.to_le_bytes());
            }
        }
        h.finalize()
    }
}

fn valid(h: &Hull) -> bool {
    h.bounds.valid()
        && h.bounds.min.abs().max(h.bounds.max.abs()).max_element() < 1e7
        && (4..=4096).contains(&h.planes.len())
        && h.planes
            .iter()
            .all(|p| p.distance.abs() < 1e8 && (0.99..=1.01).contains(&p.normal.length_squared()))
}

pub fn write_hulls(header: &Header, hulls: &[Hull], mut out: impl Write) -> Result<()> {
    ensure!(hulls.len() <= MAX_HULLS, "too many convex hulls");
    let mut bytes = Vec::new();
    bytes.extend(b"CVP1");
    bytes.extend(header.directory_id().to_le_bytes());
    bytes.extend((hulls.len() as u32).to_le_bytes());
    fn point(buf: &mut Vec<u8>, p: Vec3) {
        for v in p.to_array() {
            buf.extend(v.to_le_bytes());
        }
    }
    for h in hulls {
        ensure!(valid(h), "invalid prop hull");
        point(&mut bytes, h.bounds.min);
        point(&mut bytes, h.bounds.max);
        bytes.extend((h.planes.len() as u32).to_le_bytes());
        for plane in &h.planes {
            point(&mut bytes, plane.normal);
            bytes.extend(plane.distance.to_le_bytes());
        }
        ensure!(
            bytes.len() + 4 <= MAX_BYTES as usize,
            "oversized prop hulls"
        );
    }
    out.write_all(&bytes)?;
    out.write_all(&crc32fast::hash(&bytes).to_le_bytes())?;
    Ok(())
}

pub fn read_hulls(header: &Header, input: impl Read) -> Result<Vec<Hull>> {
    let mut data = Vec::new();
    input.take(MAX_BYTES + 1).read_to_end(&mut data)?;
    ensure!(
        (16..=MAX_BYTES as usize).contains(&data.len()),
        "invalid prop file size"
    );
    let (payload, checksum) = data.split_at(data.len() - 4);
    let r = Row(payload);
    ensure!(
        &payload[..4] == b"CVP1"
            && r.u32(4) == header.directory_id()
            && crc32fast::hash(payload) == Row(checksum).u32(0),
        "stale or corrupt prop data"
    );
    let n = r.u32(8) as usize;
    ensure!(n <= MAX_HULLS, "excessive prop hulls");
    let mut bytes = &payload[12..];
    let mut hulls = Vec::with_capacity(n);
    for _ in 0..n {
        let r = Row(bytes.get(..28).context("prop header")?);
        let bounds = Bounds::new(r.vec3(0), r.vec3(12));
        let count = r.u32(24) as usize;
        ensure!((4..=4096).contains(&count), "invalid plane count");
        let (planes, next) = bytes[28..]
            .split_at_checked(count * 16)
            .context("truncated prop")?;
        let planes = planes
            .as_chunks::<16>()
            .0
            .iter()
            .map(|b| Row(b))
            .map(|p| Plane {
                normal: p.vec3(0),
                distance: p.float(12),
            })
            .collect();
        let hull = Hull { bounds, planes };
        ensure!(valid(&hull), "invalid prop hull");
        hulls.push(hull);
        bytes = next;
    }
    ensure!(bytes.is_empty(), "prop trailing bytes");
    Ok(hulls)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Lump;

    #[test]
    fn supplement_round_trip_revision_and_corruption() -> Result<()> {
        let mut header = Header {
            version: 20,
            revision: 42,
            file_len: 1111,
            lumps: [Lump::default(); 64],
        };
        let hull = Hull {
            bounds: Bounds::new(-Vec3::ONE, Vec3::ONE),
            planes: [Vec3::X, Vec3::Y, Vec3::Z, -Vec3::X, -Vec3::Y, -Vec3::Z]
                .map(|normal| Plane {
                    normal,
                    distance: 1.,
                })
                .to_vec(),
        };
        let mut buf = vec![];
        write_hulls(&header, std::slice::from_ref(&hull), &mut buf)?;
        let decoded = read_hulls(&header, &buf[..])?;
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].planes[3].normal, -Vec3::X);
        assert_eq!(decoded[0].bounds.max, Vec3::ONE);
        for n in 0..buf.len() {
            assert!(read_hulls(&header, &buf[..n]).is_err());
        }
        header.revision += 1;
        assert!(read_hulls(&header, &buf[..]).is_err());
        header.revision -= 1;
        buf[40] ^= 1;
        assert!(read_hulls(&header, &buf[..]).is_err());
        // Valid checksum over invalid data must still fail.
        let end = buf.len() - 4;
        buf[40..44].copy_from_slice(&f32::NAN.to_le_bytes());
        let crc = crc32fast::hash(&buf[..end]);
        buf[end..].copy_from_slice(&crc.to_le_bytes());
        assert!(read_hulls(&header, &buf[..]).is_err());
        Ok(())
    }
}
