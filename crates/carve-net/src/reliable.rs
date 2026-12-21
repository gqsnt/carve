//! A single bidirectional, latest-generation state channel. A key has
//! exactly one current value or tombstone and one bounded assembly. Acks
//! are cumulative selective fragment masks. There is no unbounded log.
use super::*;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const PART: usize = 1024;
const BURST: usize = 6;
pub const KEYS: usize = 13;
// Key is the closed CRV20 base enum. Its exhaustive downstream matches
// and even the unassigned tags through 20 are compatibility witnesses.
// Extensions share the same bounded reassembly and retry machinery.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Extension {
    BrowseAsk = 21,
    Browse = 22,
    Tools = 23,
    WatchAsk = 24,
    WatchMeta = 25,
    WatchSamples = 26,
    RunStatus = 27,
    Ballot = 28,
}
impl Extension {
    const ALL: [Self; 8] = [
        Self::BrowseAsk,
        Self::Browse,
        Self::Tools,
        Self::WatchAsk,
        Self::WatchMeta,
        Self::WatchSamples,
        Self::RunStatus,
        Self::Ballot,
    ];
    pub const fn from_client(self) -> bool {
        matches!(self, Self::BrowseAsk | Self::WatchAsk)
    }
    const fn index(self) -> usize {
        KEYS + (self as usize - 21)
    }
    pub const fn cap(self) -> usize {
        match self {
            Self::BrowseAsk => 512,
            Self::Browse => 8192,
            Self::Tools => PART,
            Self::WatchAsk => 64,
            Self::WatchMeta => 4096,
            Self::WatchSamples => 2048,
            Self::RunStatus => 128,
            Self::Ballot => 512,
        }
    }
}
const LANES: usize = KEYS + Extension::ALL.len();
const _: () = {
    assert!(KEYS == 13 && LANES == 21 && LANES <= u32::BITS as usize);
    let mut i = 0;
    while i < Extension::ALL.len() {
        assert!(Extension::ALL[i].index() == KEYS + i);
        i += 1;
    }
};
fn index(tag: u8) -> Option<usize> {
    Key::read(tag).map(Key::index).or_else(|| {
        Extension::ALL
            .get(usize::from(tag.checked_sub(21)?))
            .map(|k| k.index())
    })
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Manifest = 0,
    Course = 1,
    Widgets = 2,
    Transition = 5,
    Prepared = 6,
    Navigate = 7,
    Session = 8,
    Hub = 9,
    ChatMap = 10,
    Subscribe = 11,
    Sheet = 13,
    Ask = 14,
    Context = 15,
}
impl Key {
    pub const ALL: [Self; KEYS] = [
        Self::Manifest,
        Self::Course,
        Self::Widgets,
        Self::Transition,
        Self::Prepared,
        Self::Navigate,
        Self::Session,
        Self::Hub,
        Self::ChatMap,
        Self::Subscribe,
        Self::Sheet,
        Self::Ask,
        Self::Context,
    ];
    pub const fn tag(self) -> u8 {
        self as u8
    }
    /// Dense internal indices never go on the wire.
    pub const fn index(self) -> usize {
        match self {
            Self::Manifest => 0,
            Self::Course => 1,
            Self::Widgets => 2,
            Self::Transition => 3,
            Self::Prepared => 4,
            Self::Navigate => 5,
            Self::Session => 6,
            Self::Hub => 7,
            Self::ChatMap => 8,
            Self::Subscribe => 9,
            Self::Sheet => 10,
            Self::Ask => 11,
            Self::Context => 12,
        }
    }
    pub const fn read(b: u8) -> Option<Self> {
        match b {
            0 => Some(Self::Manifest),
            1 => Some(Self::Course),
            2 => Some(Self::Widgets),
            5 => Some(Self::Transition),
            6 => Some(Self::Prepared),
            7 => Some(Self::Navigate),
            8 => Some(Self::Session),
            9 => Some(Self::Hub),
            10 => Some(Self::ChatMap),
            11 => Some(Self::Subscribe),
            13 => Some(Self::Sheet),
            14 => Some(Self::Ask),
            15 => Some(Self::Context),
            _ => None,
        }
    }
    pub const fn from_client(self) -> bool {
        matches!(
            self,
            Self::Prepared | Self::Navigate | Self::Subscribe | Self::Ask
        )
    }
    pub const fn cap(self) -> usize {
        match self {
            Self::Manifest => 4096,
            Self::Course => 72 * 1024,
            Self::Widgets => 4096,
            Self::Prepared => 16,
            Self::Navigate => 8,
            Self::Transition | Self::Session => 512,
            Self::Hub | Self::ChatMap => 4096,
            Self::Subscribe => 8,
            Self::Sheet => 4096,
            Self::Ask => 128,
            Self::Context => 1024,
        }
    }
}
enum Payload {
    Shared(Arc<[u8]>),
    Sheet(Box<crate::menu::SheetBytes>),
}
impl std::ops::Deref for Payload {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Shared(b) => b,
            Self::Sheet(b) => b,
        }
    }
}
#[derive(Default)]
struct Out {
    generation: u32,
    data: Option<Payload>,
    missing: u128,
    sent: u128,
    retry: u32,
}
fn mask(len: usize) -> u128 {
    (1u128 << len.div_ceil(PART).max(1)) - 1
}
impl Out {
    fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.missing = mask(self.data.as_deref().map_or(0, <[u8]>::len));
        self.sent = 0;
    }
}
#[derive(Default)]
struct In {
    generation: u32,
    data: Vec<u8>,
    len: usize,
    got: u128,
}
/// RTT and deviation in 1/256 ticks. The echo in each selective
/// acknowledgement identifies the transmission, even after a retry.
#[derive(Default, Debug, Clone, Copy)]
pub struct Rto {
    mean: u32,
    dev: u32,
}
impl Rto {
    pub fn sample(&mut self, elapsed: u32) {
        if elapsed > 256 {
            return;
        }
        let x = elapsed.max(1) * 256;
        if self.mean == 0 {
            self.mean = x;
            self.dev = x / 2;
        } else {
            self.dev = (3 * self.dev + self.mean.abs_diff(x) + 2) / 4;
            self.mean = (7 * self.mean + x + 4) / 8;
        }
    }
    pub fn ticks(self) -> u32 {
        if self.mean == 0 {
            8
        } else {
            (self.mean + (4 * self.dev).max(256))
                .div_ceil(256)
                .clamp(2, 128)
        }
    }
}

#[derive(Default)]
pub struct Channel {
    rto: Rto,
    clock: u32,
    out: [Out; LANES],
    incoming: [In; LANES],
    cursor: usize,
    pending: u32,
}
#[derive(Debug)]
pub struct Update {
    pub key: Key,
    pub generation: u32,
    pub value: Option<Vec<u8>>,
}
#[derive(Default)]
pub struct Response {
    pub ack: Option<Packet>,
    pub update: Option<Update>,
    pub extension: Option<(Extension, Vec<u8>)>,
}
impl Channel {
    /// Reserve one reusable sheet buffer at admission. All retransmissions
    /// and recoveries read the same immutable bytes until the next generation.
    pub fn server() -> Self {
        let mut ch = Self::default();
        ch.out[Key::Sheet.index()].data = Some(Payload::Sheet(Box::default()));
        ch
    }

    pub fn publish_sheet(&mut self, sheet: Option<&crate::menu::Sheet>) -> Result<u32> {
        let i = Key::Sheet.index();
        let s = &mut self.out[i];
        let Some(Payload::Sheet(buffer)) = &mut s.data else {
            anyhow::bail!("missing server sheet buffer")
        };
        if let Some(sheet) = sheet {
            **buffer = sheet.bytes().context("invalid sheet")?;
        } else {
            buffer.clear();
        }
        s.reset();
        self.pending |= 1 << i;
        Ok(s.generation)
    }

    /// Publishing an unchanged shared value must not rewind its fragments
    /// or discard outstanding selective acknowledgements.
    pub fn share(&mut self, key: Key, value: &Arc<[u8]>) -> Result<u32> {
        let s = &self.out[key.index()];
        if matches!(s.data.as_ref(),Some(Payload::Shared(old)) if Arc::ptr_eq(old,value)) {
            return Ok(s.generation);
        }
        self.publish(key, Some(value.clone()))
    }
    pub fn publish(&mut self, key: Key, value: Option<Arc<[u8]>>) -> Result<u32> {
        self.publish_lane(key.index(), key.cap(), value)
    }
    pub fn publish_extension(&mut self, extension: Extension, value: Arc<[u8]>) -> Result<u32> {
        self.publish_lane(extension.index(), extension.cap(), Some(value))
    }
    fn publish_lane(&mut self, index: usize, cap: usize, value: Option<Arc<[u8]>>) -> Result<u32> {
        ensure!(
            value.as_ref().is_none_or(|v| (1..=cap).contains(&v.len())),
            "reliable state size"
        );
        let s = &mut self.out[index];
        s.data = value.map(Payload::Shared);
        s.reset();
        self.pending |= 1 << index;
        Ok(s.generation)
    }
    pub fn generation(&self, key: Key) -> u32 {
        self.out[key.index()].generation
    }
    /// Whether this key's current generation still has unacknowledged fragments.
    pub fn awaiting_ack(&self, key: Key) -> bool {
        self.pending & (1 << key.index()) != 0
    }
    /// End an optional stream. Retain the generation so delayed packets and
    /// ACKs cannot alias its successor, even following a Recover request.
    pub fn retire_extension(&mut self, extension: Extension) {
        let i = extension.index();
        self.out[i].data = None;
        self.out[i].missing = 0;
        self.pending &= !(1 << i);
    }
    pub fn sending(&self, extension: Extension) -> bool {
        self.pending & (1 << extension.index()) != 0
    }
    pub fn settled(&self) -> bool {
        self.pending == 0
    }
    pub fn recover(token: u64) -> Option<Packet> {
        codec::packet(PacketKind::Recover, token, |_| Some(()))
    }
    /// Move an existing authenticated link onto a different tick clock.
    /// Keep selective ACKs and inbound generations, including the Leave
    /// already delivered by the old world. Only retry deadlines are local.
    pub fn rebase(&mut self, tick: u32) {
        self.clock = tick;
        for lane in &mut self.out {
            if lane.missing != 0 {
                lane.sent = 0;
                lane.retry = tick;
            }
        }
    }

    pub fn rto(&self) -> u32 {
        self.rto.ticks()
    }
    pub fn observe_rtt(&mut self, ticks: u32) {
        self.rto.sample(ticks)
    }
    /// At most one burst per call. Selective resends wait for the measured RTT and jitter.
    pub fn emit(
        &mut self,
        token: u64,
        tick: u32,
        force: bool,
        mut send: impl FnMut(&Packet),
    ) -> Option<()> {
        self.clock = tick;
        if self.settled() {
            return Some(());
        }
        if force {
            for s in &mut self.out {
                if s.sent & s.missing == s.missing {
                    s.sent = 0;
                }
            }
        }
        let mut idle = 0;
        let mut remaining = BURST;
        while remaining > 0 && idle < LANES {
            let i = self.cursor;
            self.cursor = (i + 1) % LANES;
            idle += 1;
            let s = &mut self.out[i];
            if s.missing == 0 {
                continue;
            }
            if s.missing & !s.sent == 0 {
                if after(s.retry, tick) {
                    continue;
                }
                s.sent = 0;
            }
            let part = (s.missing & !s.sent).trailing_zeros() as usize;
            let data = s.data.as_deref().unwrap_or_default();
            let start = part * PART;
            let end = data.len().min(start + PART);
            let p = codec::packet(PacketKind::Reliable, token, |b| {
                b.u8(if i < KEYS {
                    Key::ALL[i].tag()
                } else {
                    Extension::ALL[i - KEYS] as u8
                })?;
                b.u32(s.generation)?;
                b.u32(data.len() as u32)?;
                b.u8(part as u8)?;
                b.u32(tick)?;
                b.bytes(&data[start..end])
            })?;
            send(&p);
            s.sent |= 1 << part;
            s.retry = tick.wrapping_add(self.rto.ticks());
            remaining -= 1;
            idle = 0;
        }
        Some(())
    }
    pub fn receive(&mut self, p: &PacketRef<'_>, server: bool) -> Result<Response> {
        self.receive_at(p, server, self.clock)
    }
    pub fn receive_at(&mut self, p: &PacketRef<'_>, server: bool, tick: u32) -> Result<Response> {
        let mut response = Response::default();
        match p.kind {
            PacketKind::Recover => {
                ensure!(p.payload.is_empty(), "recovery size");
                for (i, s) in self.out.iter_mut().enumerate() {
                    if s.generation != 0 && (i < KEYS || s.data.is_some()) {
                        s.reset();
                        self.pending |= 1 << i;
                    }
                }
            }
            PacketKind::Ack => {
                let (key, generation, got, sent) = p
                    .parse(p.kind, |r| {
                        Some((
                            r.u8()?,
                            r.u32()?,
                            u128::from_le_bytes(r.take(16)?.try_into().ok()?),
                            r.u32()?,
                        ))
                    })
                    .context("invalid ack")?;
                let Some(index) = index(key) else {
                    return Ok(response);
                };
                let s = &mut self.out[index];
                if s.generation == generation && s.missing & got != 0 {
                    self.rto.sample(tick.wrapping_sub(sent));
                    s.missing &= !got;
                    if s.missing == 0 {
                        self.pending &= !(1 << index);
                    }
                }
            }
            PacketKind::Reliable => {
                let mut r = codec::Reader(p.payload);
                let tag = r.u8().context("missing key")?;
                let lane = index(tag);
                let key = Key::read(tag);
                let extension = lane
                    .and_then(|i| i.checked_sub(KEYS))
                    .map(|i| Extension::ALL[i]);
                let generation = r.u32().context("missing generation")?;
                let len = r.u32().context("missing size")? as usize;
                let start = usize::from(r.u8().context("missing fragment")?) * PART;
                let sent = r.u32().context("missing sent clock")?;
                ensure!(
                    generation != 0
                        && len
                            <= key
                                .map(Key::cap)
                                .or_else(|| extension.map(Extension::cap))
                                .unwrap_or(128 * PART)
                        && start < len.max(1)
                        && r.0.len() == PART.min(len - start),
                    "fragment bounds"
                );
                let ack = |got: u128| {
                    codec::packet(PacketKind::Ack, p.token, |b| {
                        b.u8(tag)?;
                        b.u32(generation)?;
                        b.bytes(&got.to_le_bytes())?;
                        b.u32(sent)
                    })
                };
                let bit = 1u128 << (start / PART);
                let Some(i) = lane else {
                    // Unknown lanes require neither assembly nor retained state.
                    // Selectively ACK only the fragment actually received.
                    response.ack = ack(bit);
                    return Ok(response);
                };
                ensure!(
                    server
                        == key.map_or(
                            extension.is_some_and(Extension::from_client),
                            Key::from_client
                        ),
                    "wrong channel direction"
                );
                ensure!(extension.is_none() || len > 0, "empty extension");
                let s = &mut self.incoming[i];
                if generation != s.generation {
                    if s.generation != 0 && !after(generation, s.generation) {
                        return Ok(response);
                    }
                    s.data.resize(len, 0);
                    s.got = 0;
                    s.generation = generation;
                    s.len = len;
                }
                ensure!(s.len == len, "generation resized");
                if s.got & bit == 0 {
                    s.data[start..start + r.0.len()].copy_from_slice(r.0);
                    s.got |= bit;
                    if s.got == mask(len)
                        && let Some(ext) = extension
                    {
                        response.extension = Some((ext, std::mem::take(&mut s.data)));
                    } else if s.got == mask(len)
                        && let Some(key) = key
                    {
                        response.update = Some(Update {
                            key,
                            generation,
                            value: (len > 0).then(|| std::mem::take(&mut s.data)),
                        });
                    }
                }
                response.ack = ack(s.got);
            }
            _ => anyhow::bail!("unexpected packet"),
        }
        Ok(response)
    }
}
