use super::*;
use carve_sim::buttons;

pub const MAX_PACKET: usize = 1200;
// Version 0 identifies the permanent discovery / negotiation envelope.
// It is parsed before any version-specific game messages.
const CONTROL: [u8; 4] = *b"CRV\0";
pub(super) const MAGIC: [u8; 4] = [b'C', b'R', b'V', VERSION];
// A response to an unconnected endpoint never exceeds the request.
const REQUEST: usize = 448 - 17;
const LEGACY_REQUEST: usize = 352 - 17;
const HELLO: usize = 608;
pub const MIN_SUPPORTED: u8 = 20;
pub const VERSION: u8 = 20;

/// Choose the greatest common version, including during a rolling upgrade.
pub(crate) fn negotiate(low: u8, high: u8, min: u8, max: u8) -> Option<u8> {
    let v = high.min(max);
    (v >= low.max(min)).then_some(v)
}

pub const CRV17: u32 = 1 << 9;
pub const CRV18: u32 = 1 << 10;
/// CRS2 course programs and the checkpoint landing-lock bit must be
/// understood before prediction can safely consume a Bhop baseline.
pub const CRS2: u32 = 1 << 11;
pub const CRV19: u32 = 1 << 12;
pub const CRV20: u32 = 1 << 13;
pub const CAPS: u32 = 0x1ff | CRV17 | CRV18 | CRS2 | CRV19 | CRV20;
const CRV20_MIN: u8 = 20;
const UPGRADE: &str = RejectReason::UpgradeRequired.message();

pub type Packet = ArrayVec<u8, MAX_PACKET>;
pub(super) const PAYLOAD: usize = MAX_PACKET - 13 - auth::OVERHEAD;

/// The token is only a routing hint. A session must verify the direction,
/// sequence number and AEAD tag before allowing any mutation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PacketKind {
    Hello = 1,
    Offer = 2,
    Join = 3,
    Reject = 4,
    Input = 5,
    State = 6,
    Fragment = 7,
    Peers = 8,
    Bye = 9,
    Query = 10,
    Info = 11,
    Scores = 13,
    ScoreRequest = 14,
    Cookie = 15,
    Prove = 16,
    Reliable = 17,
    Ack = 18,
    Recover = 19,
    Catalog = 20,
    Events = 21,
    EventsAck = 22,
    Enter = 23,
    Stay = 24,
}
impl PacketKind {
    fn clear(self) -> bool {
        matches!(
            self,
            Self::Hello
                | Self::Query
                | Self::Info
                | Self::Reject
                | Self::Cookie
                | Self::Prove
                | Self::Offer
        )
    }
    pub const ALL: [Self; 23] = [
        Self::Hello,
        Self::Offer,
        Self::Join,
        Self::Reject,
        Self::Input,
        Self::State,
        Self::Fragment,
        Self::Peers,
        Self::Bye,
        Self::Query,
        Self::Info,
        Self::Scores,
        Self::ScoreRequest,
        Self::Cookie,
        Self::Prove,
        Self::Reliable,
        Self::Ack,
        Self::Recover,
        Self::Catalog,
        Self::Events,
        Self::EventsAck,
        Self::Enter,
        Self::Stay,
    ];
    pub const fn parse(n: u8) -> Option<Self> {
        // 12 is retired. Never decode by position in ALL.
        match n {
            1 => Some(Self::Hello),
            2 => Some(Self::Offer),
            3 => Some(Self::Join),
            4 => Some(Self::Reject),
            5 => Some(Self::Input),
            6 => Some(Self::State),
            7 => Some(Self::Fragment),
            8 => Some(Self::Peers),
            9 => Some(Self::Bye),
            10 => Some(Self::Query),
            11 => Some(Self::Info),
            13 => Some(Self::Scores),
            14 => Some(Self::ScoreRequest),
            15 => Some(Self::Cookie),
            16 => Some(Self::Prove),
            17 => Some(Self::Reliable),
            18 => Some(Self::Ack),
            19 => Some(Self::Recover),
            20 => Some(Self::Catalog),
            21 => Some(Self::Events),
            22 => Some(Self::EventsAck),
            23 => Some(Self::Enter),
            24 => Some(Self::Stay),
            _ => None,
        }
    }
}

pub struct PacketRef<'a> {
    pub kind: PacketKind,
    pub token: u64,
    pub payload: &'a [u8],
}

#[derive(Default)]
pub(super) struct Buffer<const N: usize>(pub ArrayVec<u8, N>);

impl<const N: usize> Buffer<N> {
    pub fn bytes(&mut self, data: &[u8]) -> Option<()> {
        self.0.try_extend_from_slice(data).ok()
    }
    pub fn u8(&mut self, v: u8) -> Option<()> {
        self.0.try_push(v).ok()
    }
    pub fn u16(&mut self, v: u16) -> Option<()> {
        self.bytes(&v.to_le_bytes())
    }
    pub fn u32(&mut self, v: u32) -> Option<()> {
        self.bytes(&v.to_le_bytes())
    }
    pub fn u64(&mut self, v: u64) -> Option<()> {
        self.bytes(&v.to_le_bytes())
    }
    pub fn string(&mut self, s: &str) -> Option<()> {
        self.u8(s.len().try_into().ok()?)?;
        self.bytes(s.as_bytes())
    }
    pub fn identity(&mut self, id: Identity) -> Option<()> {
        self.u32(id.directory)?;
        self.u32(id.gameplay)?;
        self.u32(id.supplement)?;
        self.bytes(&id.gameplay_sha256)?;
        self.bytes(&id.supplement_sha256)
    }
    pub fn info(&mut self, info: ServerInfo) -> Option<()> {
        info.valid().then_some(())?;
        self.string(&info.name)?;
        self.string(&info.map)?;
        self.identity(info.identity)?;
        self.u8(info.mode.wire_id())?;
        self.u16(info.players)?;
        self.u16(info.capacity)?;
        self.u16(info.features)?;
        physics::write(self, info.physics)
    }
    pub fn line(&mut self, v: Line) -> Option<()> {
        self.u32(v.id)?;
        self.string(&v.text)
    }
    pub fn avatar(&mut self, p: Avatar) -> Option<()> {
        for n in p.position.to_array() {
            self.u32(n.to_bits())?;
        }
        self.u16((p.pitch.clamp(-90., 90.) * 256.).round() as i16 as u16)?;
        self.u16((p.yaw.rem_euclid(360.) * (65536. / 360.)).round() as u32 as u16)?;
        self.u8(u8::from(p.ducked) | (u8::from(p.grounded) << 1))?;
        self.u8(p.cut)
    }
    pub fn lanes<const K: usize>(&mut self, values: [u32; K], base: [u32; K]) -> Option<()> {
        if K > 32 {
            return None;
        }
        let mut mask = 0;
        for i in 0..K {
            mask |= u32::from(values[i] != base[i]) << i;
        }
        self.bytes(&mask.to_le_bytes()[..K.div_ceil(8)])?;
        // Visit just the changed fields, in their original wire order.
        while mask != 0 {
            self.u32(values[mask.trailing_zeros() as usize])?;
            mask &= mask - 1;
        }
        Some(())
    }
}

pub(super) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (v, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(v)
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }
    pub fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    pub fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    pub fn flag(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    pub fn string<const N: usize>(&mut self) -> Option<ArrayString<N>> {
        let n = self.u8()? as usize;
        let s = std::str::from_utf8(self.take(n)?).ok()?;
        if s.chars().any(char::is_control) {
            return None;
        }
        ArrayString::from(s).ok()
    }
    pub fn identity(&mut self) -> Option<Identity> {
        Some(Identity {
            directory: self.u32()?,
            gameplay: self.u32()?,
            supplement: self.u32()?,
            gameplay_sha256: self.take(32)?.try_into().ok()?,
            supplement_sha256: self.take(32)?.try_into().ok()?,
        })
    }
    pub fn info(&mut self) -> Option<ServerInfo> {
        let name = self.string()?;
        let map = self.string()?;
        let identity = self.identity()?;
        let mode = Mode::from_wire_id(self.u8()?)?;
        let players = self.u16()?;
        let capacity = self.u16()?;
        let features = self.u16()?;
        let v = ServerInfo {
            name,
            map,
            identity,
            mode,
            players,
            capacity,
            features,
            physics: physics::read(self)?,
        };
        v.valid().then_some(v)
    }
    pub fn line(&mut self) -> Option<Line> {
        Some(Line {
            id: self.u32()?,
            text: self.string()?,
        })
    }
    pub fn avatar(&mut self) -> Option<Avatar> {
        let position = Vec3::new(
            f32::from_bits(self.u32()?),
            f32::from_bits(self.u32()?),
            f32::from_bits(self.u32()?),
        );
        let pitch = self.u16()? as i16 as f32 / 256.;
        let yaw = self.u16()? as f32 * (360. / 65536.);
        if !position.is_finite() || position.abs().max_element() > 1e8 || pitch.abs() > 90. {
            return None;
        }
        let flags = self.u8()?;
        if flags > 3 {
            return None;
        }
        Some(Avatar {
            position,
            pitch,
            yaw,
            ducked: flags & 1 != 0,
            grounded: flags & 2 != 0,
            cut: self.u8()?,
        })
    }
    pub fn lanes<const K: usize>(&mut self, mut values: [u32; K]) -> Option<[u32; K]> {
        if K > 32 {
            return None;
        }
        let mut bytes = [0u8; 4];
        bytes[..K.div_ceil(8)].copy_from_slice(self.take(K.div_ceil(8))?);
        let mut mask = u32::from_le_bytes(bytes);
        if mask.checked_shr(K as u32).unwrap_or(0) != 0 {
            return None;
        }
        while mask != 0 {
            *values.get_mut(mask.trailing_zeros() as usize)? = self.u32()?;
            mask &= mask - 1;
        }
        Some(values)
    }
}

pub(super) fn packet(
    kind: PacketKind,
    token: u64,
    f: impl FnOnce(&mut Buffer<MAX_PACKET>) -> Option<()>,
) -> Option<Packet> {
    let mut b = Buffer::default();
    b.bytes(if kind.clear() { &CONTROL } else { &MAGIC })?;
    b.u8(kind as u8)?;
    b.u64(token)?;
    f(&mut b)?;
    if kind.clear() {
        b.u32(crc32fast::hash(&b.0))?;
    }
    Some(b.0)
}

/// Decode discovery packets or *local* messages passed by codecs.
/// A sealed datagram has its high bit set and can only be opened by Session.
pub fn decode(bytes: &[u8]) -> Option<PacketRef<'_>> {
    if !(13..=MAX_PACKET).contains(&bytes.len()) {
        return None;
    }
    let kind = PacketKind::parse(bytes[4])?;
    let data = if kind.clear() {
        let (prefix, crc) = bytes.split_last_chunk::<4>()?;
        (prefix.starts_with(&CONTROL) && u32::from_le_bytes(*crc) == crc32fast::hash(prefix))
            .then_some(prefix)?
    } else {
        bytes.starts_with(&MAGIC).then_some(bytes)?
    };
    Some(PacketRef {
        kind,
        token: u64::from_le_bytes(data.get(5..13)?.try_into().ok()?),
        payload: &data[13..],
    })
}

fn command(input: Input) -> [u32; 7] {
    let c = input.cmd;
    [
        input.view_epoch,
        c.pitch.to_bits(),
        c.yaw.to_bits(),
        c.forward.to_bits(),
        c.side.to_bits(),
        c.up.to_bits(),
        c.buttons,
    ]
}

impl PacketRef<'_> {
    pub(super) fn parse<T>(
        &self,
        kind: PacketKind,
        f: impl FnOnce(&mut Reader<'_>) -> Option<T>,
    ) -> Option<T> {
        if self.kind != kind {
            return None;
        }
        let mut r = Reader(self.payload);
        let v = f(&mut r)?;
        r.0.is_empty().then_some(v)
    }
    pub fn upgrade_nonce(&self, min_version: u8) -> Option<u64> {
        if self.kind == PacketKind::Query
            && self.token != 0
            && matches!(self.payload.len(), REQUEST | LEGACY_REQUEST)
        {
            let (&low, tail) = self.payload.split_first()?;
            let (&high, _) = tail.split_first()?;
            return negotiate(low, high, min_version.max(MIN_SUPPORTED), VERSION)
                .is_none()
                .then_some(self.token);
        }
        // The first fourteen payload bytes of Hello are frozen even
        // when a future client pads the body or changes its layout.
        if self.kind != PacketKind::Hello || self.token != 0 || self.payload.len() < 64 {
            return None;
        }
        let mut r = Reader(self.payload);
        let low = r.u8()?;
        let high = r.u8()?;
        let caps = r.u32()?;
        let nonce = r.u64()?;
        (nonce != 0
            && (negotiate(low, high, min_version.max(MIN_SUPPORTED), VERSION).is_none()
                || caps & CAPS != CAPS))
            .then_some(nonce)
    }
    pub fn hello(&self) -> Option<Hello> {
        if !matches!(self.kind, PacketKind::Hello | PacketKind::Join) {
            return None;
        }
        self.parse(self.kind, |r| {
            let min_version = r.u8()?;
            let max_version = r.u8()?;
            let capabilities = r.u32()?;
            let nonce = r.u64()?;
            let key = r.take(32)?.try_into().ok()?;
            let identity = r.identity()?;
            let name: Name = r.string()?;
            if name.trim() != name.as_str() || name.is_empty() {
                return None;
            }
            if self.kind == PacketKind::Hello {
                (self.payload.len() == HELLO && r.0.iter().all(|&b| b == 0)).then_some(())?;
                r.0 = &[];
            }
            let hello = Hello {
                min_version,
                max_version,
                capabilities,
                key,
                nonce,
                identity,
                name,
            };
            hello.negotiated()?;
            (nonce != 0).then_some(hello)
        })
    }
    pub fn offer(&self) -> Option<Offer> {
        self.parse(PacketKind::Offer, |r| {
            let version = r.u8()?;
            ((MIN_SUPPORTED..=VERSION).contains(&version) && r.u32()? == CAPS).then_some(())?;
            Some(Offer {
                version,
                nonce: r.u64()?,
                info: r.info()?,
                key: r.take(32)?.try_into().ok()?,
                challenge: r.take(32)?.try_into().ok()?,
                signature: if r.0.is_empty() {
                    None
                } else {
                    Some((r.take(32)?.try_into().ok()?, r.take(64)?.try_into().ok()?))
                },
            })
        })
    }
    pub fn query_version(&self) -> Option<u8> {
        (self.kind == PacketKind::Query
            && self.token != 0
            && self.payload.len() == REQUEST
            && self.payload[2..].iter().all(|&b| b == 0))
        .then_some(())?;
        negotiate(self.payload[0], self.payload[1], MIN_SUPPORTED, VERSION)
    }
    pub fn is_query(&self) -> bool {
        self.query_version().is_some()
    }
    pub fn info(&self) -> Option<ServerInfo> {
        (self.token != 0).then_some(())?;
        self.parse(PacketKind::Info, |r| {
            (MIN_SUPPORTED..=VERSION).contains(&r.u8()?).then_some(())?;
            r.info()
        })
    }
    pub fn rejection(&self) -> Option<Rejection> {
        self.parse(PacketKind::Reject, |r| {
            let code = r.u8()?;
            // Only the exact frozen legacy upgrade frame uses the CRV19
            // length-first grammar. All CRV20 rejects are code-first.
            if usize::from(code) == UPGRADE.len() && r.0 == UPGRADE.as_bytes() {
                r.0 = &[];
                return Some(Rejection {
                    reason: RejectReason::UpgradeRequired,
                    text: Text::from(UPGRADE).ok()?,
                });
            }
            Some(Rejection {
                reason: RejectReason::from_wire_id(code),
                text: if r.0.is_empty() {
                    Text::new()
                } else {
                    r.string()?
                },
            })
        })
    }
    pub fn inputs(&self) -> Option<Inputs> {
        self.parse(PacketKind::Input, |r| {
            let flags = r.u8()?;
            if flags >= 32 {
                return None;
            }
            let n = flags & 7;
            if !(1..=REDUNDANCY as u8).contains(&n) {
                return None;
            }
            let first = r.u32()?;
            let acknowledged = if flags & 8 != 0 { Some(r.u32()?) } else { None };
            let mut commands = ArrayVec::new();
            let mut last = [0; 7];
            for _ in 0..n {
                last = r.lanes(last)?;
                let [view_epoch, p, y, f, s, u, buttons] = last;
                let cmd = UserCmd {
                    pitch: f32::from_bits(p),
                    yaw: f32::from_bits(y),
                    forward: f32::from_bits(f),
                    side: f32::from_bits(s),
                    up: f32::from_bits(u),
                    buttons,
                };
                if !cmd.valid() || buttons & !buttons::ALL != 0 {
                    return None;
                }
                commands.try_push(Input { view_epoch, cmd }).ok()?;
            }
            let line = if flags & 16 != 0 {
                Some(r.line()?)
            } else {
                None
            };
            Some(Inputs {
                acknowledged,
                first,
                commands,
                line,
            })
        })
    }
    pub fn peers(&self) -> Option<Peers> {
        self.parse(PacketKind::Peers, |r| {
            let mut out = Peers {
                tick: r.u32()?,
                world_epoch: r.u32()?,
                ..Peers::default()
            };
            let mask = r.u32()?;
            out.held = r.u32()?;
            if mask & out.held != 0 {
                return None;
            }
            for (i, slot) in out.poses.iter_mut().enumerate() {
                if mask & (1 << i) != 0 {
                    out.occupants[i] = SessionId(r.u32()?);
                    *slot = Some(r.avatar()?);
                } else if out.held & (1 << i) != 0 {
                    out.occupants[i] = SessionId(r.u32()?);
                    if out.occupants[i].0 == 0 {
                        return None;
                    }
                }
            }
            Some(out)
        })
    }
}

pub mod encode {
    use super::*;
    pub fn hello(token: u64, h: Hello) -> Option<Packet> {
        packet(
            if token == 0 {
                PacketKind::Hello
            } else {
                PacketKind::Join
            },
            token,
            |b| {
                let start = b.0.len();
                b.u8(h.min_version)?;
                b.u8(h.max_version)?;
                b.u32(h.capabilities)?;
                b.u64(h.nonce)?;
                b.bytes(&h.key)?;
                b.identity(h.identity)?;
                b.string(&h.name)?;
                if token == 0 {
                    b.bytes([0; HELLO].get(b.0.len() - start..)?)?;
                }
                Some(())
            },
        )
    }
    pub fn offer(token: u64, o: Offer) -> Option<Packet> {
        packet(PacketKind::Offer, token, |b| {
            (MIN_SUPPORTED..=VERSION)
                .contains(&o.version)
                .then_some(())?;
            b.u8(o.version)?;
            b.u32(CAPS)?;
            b.u64(o.nonce)?;
            b.info(o.info)?;
            b.bytes(&o.key)?;
            b.bytes(&o.challenge)?;
            if let Some((key, sig)) = o.signature {
                b.bytes(&key)?;
                b.bytes(&sig)?;
            }
            Some(())
        })
    }
    pub fn query(nonce: u64) -> Option<Packet> {
        (nonce != 0).then_some(())?;
        packet(PacketKind::Query, nonce, |b| {
            b.u8(MIN_SUPPORTED)?;
            b.u8(VERSION)?;
            b.bytes(&[0; REQUEST - 2])
        })
    }
    pub fn info(nonce: u64, info: ServerInfo) -> Option<Packet> {
        info_at(nonce, info, VERSION)
    }
    pub fn info_at(nonce: u64, info: ServerInfo, version: u8) -> Option<Packet> {
        (MIN_SUPPORTED..=VERSION).contains(&version).then_some(())?;
        packet(PacketKind::Info, nonce, |b| {
            b.u8(version)?;
            b.info(info)
        })
    }
    pub fn reject(nonce: u64, reason: RejectReason, text: &str) -> Option<Packet> {
        if text.len() > TEXT || text.chars().any(char::is_control) {
            return None;
        }
        packet(PacketKind::Reject, nonce, |b| {
            b.u8(reason.wire_id())?;
            if !text.is_empty() {
                b.string(text)?;
            }
            Some(())
        })
    }
    /// Reuse the admission proof for catalog-only requests without joining.
    pub fn catalog(join: &PacketRef<'_>) -> Option<Packet> {
        (join.kind == PacketKind::Join && join.token != 0).then_some(())?;
        packet(PacketKind::Catalog, join.token, |b| b.bytes(join.payload))
    }
    pub fn score_request(token: u64, page: u8) -> Option<Packet> {
        (page < SCORE_PAGES).then_some(())?;
        packet(PacketKind::ScoreRequest, token, |b| b.u8(page))
    }

    pub fn bye(token: u64) -> Option<Packet> {
        packet(PacketKind::Bye, token, |_| Some(()))
    }
    pub fn inputs(token: u64, v: &Inputs) -> Option<Packet> {
        if v.commands.is_empty() {
            return None;
        }
        packet(PacketKind::Input, token, |b| {
            b.u8(v.commands.len() as u8
                | u8::from(v.acknowledged.is_some()) << 3
                | u8::from(v.line.is_some()) << 4)?;
            b.u32(v.first)?;
            if let Some(seq) = v.acknowledged {
                b.u32(seq)?;
            }
            let mut last = [0; 7];
            for &input in &v.commands {
                let next = command(input);
                b.lanes(next, last)?;
                last = next;
            }
            if let Some(line) = v.line {
                b.line(line)?;
            }
            Some(())
        })
    }
    /// Quantize each avatar once per broadcast. A receiver gets the two
    /// spans on either side of their own slot, including any empty slots.
    pub struct Roster {
        world_epoch: u32,
        tick: u32,
        mask: u32,
        held: u32,
        offsets: [u16; VISIBLE_PEERS + 1],
        data: Packet,
    }

    impl Roster {
        pub fn new(v: &Peers) -> Option<Self> {
            let mut data = Buffer::default();
            let mut offsets = [0; VISIBLE_PEERS + 1];
            let mut mask = 0;
            for (i, &pose) in v.poses.iter().enumerate() {
                if let Some(p) = pose {
                    mask |= 1 << i;
                    data.u32(v.occupants[i].0)?;
                    data.avatar(p)?;
                } else if v.held & (1 << i) != 0 {
                    data.u32(v.occupants[i].0)?;
                }
                offsets[i + 1] = data.0.len() as u16;
            }
            Some(Self {
                tick: v.tick,
                world_epoch: v.world_epoch,
                mask,
                held: v.held,
                offsets,
                data: data.0,
            })
        }

        pub fn packet(&self, token: u64, omit: Option<usize>) -> Option<Packet> {
            packet(PacketKind::Peers, token, |b| {
                b.u32(self.tick)?;
                b.u32(self.world_epoch)?;
                if let Some(i) = omit {
                    if i >= VISIBLE_PEERS {
                        return None;
                    }
                    b.u32(self.mask & !(1 << i))?;
                    b.u32(self.held & !(1 << i))?;
                    b.bytes(&self.data[..self.offsets[i] as usize])?;
                    b.bytes(&self.data[self.offsets[i + 1] as usize..])
                } else {
                    b.u32(self.mask)?;
                    b.u32(self.held)?;
                    b.bytes(&self.data)
                }
            })
        }
    }

    pub fn peers(token: u64, v: &Peers) -> Option<Packet> {
        Roster::new(v)?.packet(token, None)
    }
}

/// Only the permanent negotiation header accepts other protocol versions.
pub fn upgrade_reply(bytes: &[u8]) -> Option<Packet> {
    upgrade_reply_for(bytes, MIN_SUPPORTED)
}
pub fn upgrade_reply_for(bytes: &[u8], minimum: u8) -> Option<Packet> {
    bytes.starts_with(&CONTROL).then_some(())?;
    let p = decode(bytes)?;
    let nonce = p.upgrade_nonce(minimum)?;
    let reply = if *p.payload.get(1)? < CRV20_MIN {
        // Old discovery parsers know only a length-prefixed display string.
        packet(PacketKind::Reject, nonce, |b| b.string(UPGRADE))?
    } else {
        encode::reject(nonce, RejectReason::UpgradeRequired, UPGRADE)?
    };
    (reply.len() <= bytes.len()).then_some(reply)
}

#[test]
fn version_windows_choose_the_highest_common_protocol() {
    for (client, server, expected) in [
        ((20, 20), (20, 21), Some(20)),
        ((20, 21), (20, 20), Some(20)),
        ((20, 21), (20, 21), Some(21)),
        ((21, 22), (20, 21), Some(21)),
        ((21, 22), (20, 20), None),
        ((19, 19), (20, 21), None),
        ((21, 20), (20, 21), None),
        ((20, 21), (21, 20), None),
    ] {
        assert_eq!(negotiate(client.0, client.1, server.0, server.1), expected);
    }
}
