//! Optional, read-only view of the current course. Acknowledging a page
//! never acknowledges movement. A track change starts a fresh assembly.
use super::*;
use carve_sim::{
    Bounds,
    game::{MAX_ZONES, Zone, ZoneKind},
};

const PER_PAGE: usize = 32;
const BURST: usize = 4;
const _: () = assert!(
    13 + PER_PAGE * (1 + 2 + 2 + 24 + 4 + 2) <= codec::PAYLOAD && MAX_ZONES <= PER_PAGE * 16
);

fn pages(total: usize) -> usize {
    total.div_ceil(PER_PAGE).max(1)
}

#[derive(Default, Debug, Clone, Copy)]
pub struct ZoneRequest {
    pub track: u16,
    fingerprint: u64,
    received: u16,
}

impl ZoneRequest {
    fn packet(self, token: u64) -> Option<Packet> {
        codec::packet(PacketKind::ZoneRequest, token, |b| {
            b.u16(self.track)?;
            b.u64(self.fingerprint)?;
            b.u16(self.received)
        })
    }

    pub fn parse(p: &PacketRef<'_>) -> Option<Self> {
        p.parse(PacketKind::ZoneRequest, |r| {
            Some(Self {
                track: r.u16()?,
                fingerprint: r.u64()?,
                received: r.u16()?,
            })
        })
    }

    pub fn send(
        self,
        token: u64,
        fingerprint: u64,
        zones: &[Zone],
        mut send: impl FnMut(&Packet),
    ) -> Option<usize> {
        if zones.len() > MAX_ZONES {
            return None;
        }
        let mut sent = 0;
        for page in 0..pages(zones.len()) {
            if self.fingerprint == fingerprint && self.received & (1 << page) != 0 {
                continue;
            }
            let end = (page * PER_PAGE + PER_PAGE).min(zones.len());
            let packet = codec::packet(PacketKind::Zones, token, |b| {
                b.u16(self.track)?;
                b.u64(fingerprint)?;
                b.u16(zones.len() as u16)?;
                b.u8(page as u8)?;
                for z in &zones[page * PER_PAGE..end] {
                    if z.track != self.track {
                        return None;
                    }
                    b.u8(z.kind as u8)?;
                    b.u16(z.number)?;
                    b.u16(z.branch)?;
                    for v in [z.bounds.min, z.bounds.max] {
                        for value in v.to_array() {
                            b.u32(value.to_bits())?;
                        }
                    }
                    b.u32(z.speed_limit.to_bits())?;
                    b.u16(z.brush)?;
                }
                Some(())
            })?;
            send(&packet);
            sent += 1;
            if sent == BURST {
                break;
            }
        }
        Some(sent)
    }
}

#[derive(Default)]
pub(super) struct Zones {
    request: Option<ZoneRequest>,
    total: Option<usize>,
    rows: Vec<Zone>,
}

impl Zones {
    pub fn current(&self, track: u16) -> Option<&[Zone]> {
        let r = self.request?;
        let mask = ((1u32 << pages(self.total?)) - 1) as u16;
        (r.track == track && r.received == mask).then_some(&self.rows)
    }

    pub fn request(&mut self, token: u64, track: u16) -> Option<Packet> {
        if self.request.is_none_or(|r| r.track != track) {
            self.request = Some(ZoneRequest {
                track,
                ..Default::default()
            });
            self.total = None;
            self.rows.clear();
        }
        self.request?.packet(token)
    }

    pub fn receive(&mut self, p: &PacketRef<'_>) -> Option<()> {
        // Parse and validate the whole page before touching cached data.
        let (track, fingerprint, total, page, rows) = p.parse(PacketKind::Zones, |r| {
            let track = r.u16()?;
            let fingerprint = r.u64()?;
            let total = usize::from(r.u16()?);
            let page = usize::from(r.u8()?);
            if total > MAX_ZONES || page >= pages(total) {
                return None;
            }
            let mut rows = ArrayVec::<Zone, PER_PAGE>::new();
            for _ in 0..(total - page * PER_PAGE).min(PER_PAGE) {
                let kind = match r.u8()? {
                    0 => ZoneKind::Start,
                    1 => ZoneKind::Finish,
                    2 => ZoneKind::Stage,
                    3 => ZoneKind::Checkpoint,
                    _ => return None,
                };
                let number = r.u16()?;
                let branch = r.u16()?;
                let mut v = || -> Option<Vec3> {
                    Some(Vec3::new(
                        f32::from_bits(r.u32()?),
                        f32::from_bits(r.u32()?),
                        f32::from_bits(r.u32()?),
                    ))
                };
                let z = Zone {
                    track,
                    kind,
                    number,
                    branch,
                    bounds: Bounds::new(v()?, v()?),
                    spawn: None,
                    speed_limit: f32::from_bits(r.u32()?),
                    brush: r.u16()?,
                };
                z.validate().ok()?;
                rows.push(z);
            }
            Some((track, fingerprint, total, page, rows))
        })?;
        let Some(request) = &mut self.request else {
            return Some(());
        };
        if request.track != track {
            return Some(());
        }
        if self.total.is_none() || request.fingerprint != fingerprint {
            request.fingerprint = fingerprint;
            request.received = 0;
            self.total = Some(total);
            self.rows.clear();
            if let Some(first) = rows.first() {
                self.rows.resize(total, *first);
            }
        }
        if self.total != Some(total) {
            return None;
        }
        let start = page * PER_PAGE;
        let dst = self.rows.get_mut(start..start + rows.len())?;
        if request.received & (1 << page) != 0 {
            return (dst == rows.as_slice()).then_some(());
        }
        dst.copy_from_slice(&rows);
        request.received |= 1 << page;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TOKEN: u64 = 342;

    fn course(n: usize, track: u16) -> Vec<Zone> {
        (0..n)
            .map(|i| {
                let p = Vec3::new(i as f32 * -41.0, 12.0, 9.25);
                Zone {
                    kind: ZoneKind::Stage,
                    brush: (i as u16).wrapping_mul(711),
                    track,
                    number: 1 + (i / 2) as u16,
                    branch: (i % 2) as u16,
                    bounds: Bounds::new(p, p + Vec3::new(32., 64., 96.)),
                    spawn: None,
                    speed_limit: 350.,
                }
            })
            .collect()
    }
    fn reply(z: &mut Zones, track: u16, revision: u64, rows: &[Zone]) -> Vec<Packet> {
        let p = z.request(TOKEN, track).unwrap();
        let r = ZoneRequest::parse(&decode(&p).unwrap()).unwrap();
        let mut packets = vec![];
        let n = r
            .send(TOKEN, revision, rows, |p| packets.push(p.clone()))
            .unwrap();
        assert_eq!(n, packets.len());
        assert!(n <= BURST);
        packets
    }
    fn ingest(z: &mut Zones, p: &Packet) {
        z.receive(&decode(p).unwrap()).unwrap();
    }

    #[test]
    fn bounded_bursts_recover_only_missing_pages() {
        for n in [0, 1, 31, 32, 33, 127, 128, 129, MAX_ZONES] {
            let course = course(n, 2);
            let mut z = Zones::default();
            let packets = reply(&mut z, 2, 56, &course);
            assert_eq!(packets.len(), pages(n).min(BURST));
            for p in packets.iter().skip(1).rev() {
                ingest(&mut z, p);
                ingest(&mut z, p);
            }
            assert!(z.current(2).is_none());
            let mut count = packets.len() - 1;
            for _ in 0..16 {
                let resent = reply(&mut z, 2, 56, &course);
                if resent.is_empty() {
                    break;
                }
                count += resent.len();
                for p in resent.iter().rev() {
                    ingest(&mut z, p);
                }
            }
            assert_eq!(count, pages(n));
            assert_eq!(z.current(2), Some(course.as_slice()));
            assert!(z.current(0).is_none());
        }
    }

    #[test]
    fn unrelated_packets_never_complete_a_different_course() {
        let mut z = Zones::default();
        let a = course(35, 0);
        let b = course(41, 1);
        let mut alternate = b.clone();
        alternate[0].number = 42;
        let old = reply(&mut z, 0, 1, &a);
        ingest(&mut z, &old[1]);
        let before = reply(&mut z, 1, 2, &b);
        ingest(&mut z, &before[0]);
        ingest(&mut z, &old[1]);
        assert!(z.current(1).is_none());
        let after = reply(&mut z, 1, 3, &alternate);
        assert_eq!(after.len(), 2);
        ingest(&mut z, &after[1]);
        assert!(z.current(1).is_none());
        ingest(&mut z, &after[0]);
        assert_eq!(z.current(1), Some(alternate.as_slice()));
        let mut initial = Zones::default();
        let conflicting = reply(&mut initial, 1, 3, &b);
        assert!(z.receive(&decode(&conflicting[0]).unwrap()).is_none());
        assert_eq!(z.current(1), Some(alternate.as_slice()));
        assert!(z.current(0).is_none());
    }

    #[test]
    fn invalid_fields_leave_complete_data_intact() {
        let mut z = Zones::default();
        let a = course(1, 2);
        let packet = reply(&mut z, 2, 13, &a).remove(0);
        let p = decode(&packet).unwrap();
        ingest(&mut z, &packet);
        let reject = |z: &mut Zones, payload: &[u8]| {
            assert!(
                z.receive(&PacketRef {
                    kind: PacketKind::Zones,
                    token: TOKEN,
                    payload
                })
                .is_none()
            );
            assert_eq!(z.current(2), Some(a.as_slice()));
        };
        for end in 0..p.payload.len() {
            reject(&mut z, &p.payload[..end]);
        }
        let mut trailing = p.payload.to_vec();
        trailing.push(0);
        reject(&mut z, &trailing);
        for (start, bytes) in [
            (10, vec![1, 2]), // 513 rows
            (12, vec![16]),
            (13, vec![4]),
            (16, u16::MAX.to_le_bytes().to_vec()),
            (18, f32::NAN.to_le_bytes().to_vec()),
            (30, (-1f32).to_le_bytes().to_vec()),
            (42, f32::INFINITY.to_le_bytes().to_vec()),
        ] {
            let mut damaged = p.payload.to_vec();
            damaged[2] += 1; // new revision, even if the old page was already acknowledged
            damaged[start..start + bytes.len()].copy_from_slice(&bytes);
            reject(&mut z, &damaged);
        }
    }
}
