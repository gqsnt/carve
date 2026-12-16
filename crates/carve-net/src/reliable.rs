//! A single bidirectional, latest-generation state channel. A key has
//! exactly one current value or tombstone and one bounded assembly. Acks
//! are cumulative selective fragment masks. There is no unbounded log.
use super::*;
use anyhow::{Context, Result, ensure};
use std::sync::Arc;

const PART: usize = 1024;
const BURST: usize = 6;
const KEYS: usize = 13;
const _: () = assert!(KEYS <= u32::BITS as usize);
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Manifest,
    Course,
    Widgets,
    Menu,
    Select,
    Transition,
    Prepared,
    Navigate,
    Session,
    Hub,
    ChatMap,
    Subscribe,
    Group,
}
impl Key {
    const ALL: [Self; KEYS] = [
        Self::Manifest,
        Self::Course,
        Self::Widgets,
        Self::Menu,
        Self::Select,
        Self::Transition,
        Self::Prepared,
        Self::Navigate,
        Self::Session,
        Self::Hub,
        Self::ChatMap,
        Self::Subscribe,
        Self::Group,
    ];
    fn read(b: u8) -> Option<Self> {
        Self::ALL.get(b as usize).copied()
    }
    fn cap(self) -> usize {
        match self {
            Self::Manifest => 4096,
            Self::Course => 72 * 1024,
            Self::Widgets | Self::Menu => 4096,
            Self::Select | Self::Prepared => 16,
            Self::Navigate => 82,
            Self::Transition | Self::Session => 512,
            Self::Hub | Self::ChatMap => 4096,
            Self::Subscribe => 8,
            Self::Group => group::MAX_BYTES,
        }
    }
}
#[derive(Default)]
struct Out {
    generation: u32,
    data: Option<Arc<[u8]>>,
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
#[derive(Default)]
pub struct Channel {
    out: [Out; KEYS],
    incoming: [In; KEYS],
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
}
impl Channel {
    pub fn publish(&mut self, key: Key, value: Option<Arc<[u8]>>) -> Result<u32> {
        ensure!(
            value
                .as_ref()
                .is_none_or(|v| (1..=key.cap()).contains(&v.len())),
            "reliable state size"
        );
        let s = &mut self.out[key as usize];
        s.data = value;
        s.reset();
        self.pending |= 1 << (key as u8);
        Ok(s.generation)
    }
    pub fn generation(&self, key: Key) -> u32 {
        self.out[key as usize].generation
    }
    pub fn settled(&self) -> bool {
        self.pending == 0
    }
    pub fn recover(token: u64) -> Option<Packet> {
        codec::packet(PacketKind::Recover, token, |_| Some(()))
    }
    /// At most one burst per call. Selective resends wait several ticks.
    pub fn emit(
        &mut self,
        token: u64,
        tick: u32,
        force: bool,
        mut send: impl FnMut(&Packet),
    ) -> Option<()> {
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
        while remaining > 0 && idle < KEYS {
            let i = self.cursor;
            self.cursor = (i + 1) % KEYS;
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
                b.u8(i as u8)?;
                b.u32(s.generation)?;
                b.u32(data.len() as u32)?;
                b.u8(part as u8)?;
                b.bytes(&data[start..end])
            })?;
            send(&p);
            s.sent |= 1 << part;
            s.retry = tick.wrapping_add(5);
            remaining -= 1;
            idle = 0;
        }
        Some(())
    }
    pub fn receive(&mut self, p: &PacketRef<'_>, server: bool) -> Result<Response> {
        let mut response = Response::default();
        match p.kind {
            PacketKind::Recover => {
                ensure!(p.payload.is_empty(), "recovery size");
                for (i, s) in self.out.iter_mut().enumerate() {
                    if s.generation != 0 {
                        s.reset();
                        self.pending |= 1 << i;
                    }
                }
            }
            PacketKind::Ack => {
                let (key, generation, got) = p
                    .parse(p.kind, |r| {
                        Some((
                            Key::read(r.u8()?)?,
                            r.u32()?,
                            u128::from_le_bytes(r.take(16)?.try_into().ok()?),
                        ))
                    })
                    .context("invalid ack")?;
                let s = &mut self.out[key as usize];
                if s.generation == generation {
                    s.missing &= !got;
                    if s.missing == 0 {
                        self.pending &= !(1 << key as u8);
                    }
                }
            }
            PacketKind::Reliable => {
                let mut r = codec::Reader(p.payload);
                let key = r.u8().and_then(Key::read).context("invalid key")?;
                ensure!(
                    server
                        == matches!(
                            key,
                            Key::Select | Key::Prepared | Key::Navigate | Key::Subscribe
                        ),
                    "wrong channel direction"
                );
                let generation = r.u32().context("missing generation")?;
                let len = r.u32().context("missing size")? as usize;
                let start = usize::from(r.u8().context("missing fragment")?) * PART;
                ensure!(
                    generation != 0
                        && len <= key.cap()
                        && start < len.max(1)
                        && r.0.len() == PART.min(len - start),
                    "fragment bounds"
                );
                let s = &mut self.incoming[key as usize];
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
                let bit = 1u128 << (start / PART);
                if s.got & bit == 0 {
                    s.data[start..start + r.0.len()].copy_from_slice(r.0);
                    s.got |= bit;
                    if s.got == mask(len) {
                        response.update = Some(Update {
                            key,
                            generation,
                            value: (len > 0).then(|| std::mem::take(&mut s.data)),
                        });
                    }
                }
                response.ack = codec::packet(PacketKind::Ack, p.token, |b| {
                    b.u8(key as u8)?;
                    b.u32(generation)?;
                    b.bytes(&s.got.to_le_bytes())
                });
            }
            _ => anyhow::bail!("unexpected packet"),
        }
        Ok(response)
    }
}
