//! Typed transition protocol. The endpoint stays fixed across a move.
//! A unique serial distinguishes separate attempts into the same epoch.
use super::{
    codec::{Buffer, Reader},
    *,
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Destination {
    pub serial: u32,
    pub world_epoch: u32,
}
impl Destination {
    fn packet(self, token: u64, kind: PacketKind) -> Option<Packet> {
        codec::packet(kind, token, |b| {
            b.u32(self.serial)?;
            b.u32(self.world_epoch)
        })
    }
    pub fn enter(self, token: u64) -> Option<Packet> {
        self.packet(token, PacketKind::Enter)
    }
    pub fn stay(self, token: u64) -> Option<Packet> {
        self.packet(token, PacketKind::Stay)
    }
    pub fn read_packet(p: &PacketRef<'_>) -> Option<Self> {
        if !matches!(p.kind, PacketKind::Enter | PacketKind::Stay) {
            return None;
        }
        let mut r = Reader(p.payload);
        let dest = Self::read(&mut r)?;
        r.0.is_empty().then_some(dest)
    }
    fn read(r: &mut Reader<'_>) -> Option<Self> {
        let serial = r.u32()?;
        let world_epoch = r.u32()?;
        (serial != 0 && world_epoch != 0).then_some(Self {
            serial,
            world_epoch,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Prepare,
    Commit,
    Abort,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldTransition {
    pub destination: Destination,
    pub phase: Phase,
    pub info: ServerInfo,
}
impl WorldTransition {
    pub fn encode(self) -> Option<Arc<[u8]>> {
        let mut b = Buffer::<512>::default();
        b.u32(self.destination.serial)?;
        b.u32(self.destination.world_epoch)?;
        b.u8(self.phase as u8)?;
        b.info(self.info, true)?;
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let destination = Destination::read(&mut r)?;
        let phase = *[Phase::Prepare, Phase::Commit, Phase::Abort].get(usize::from(r.u8()?))?;
        let info = r.info(true)?;
        r.0.is_empty().then_some(Self {
            destination,
            phase,
            info,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prepared {
    pub destination: Destination,
    pub ready: bool,
}
impl Prepared {
    pub fn encode(self) -> Arc<[u8]> {
        let mut b = [0; 9];
        b[..4].copy_from_slice(&self.destination.serial.to_le_bytes());
        b[4..8].copy_from_slice(&self.destination.world_epoch.to_le_bytes());
        b[8] = u8::from(self.ready);
        b.into()
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let destination = Destination::read(&mut r)?;
        let ready = r.flag()?;
        r.0.is_empty().then_some(Self { destination, ready })
    }
}

/// A deep link cannot carry arbitrary server commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Navigate {
    Join(SessionId),
    Watch(SessionId),
    World(u32),
    Record(i64),
    Report(i64),
    Invite(auth::Invite),
    Channel(u16),
}
impl Navigate {
    pub fn encode(self) -> Arc<[u8]> {
        let mut b = Vec::with_capacity(82);
        let (op, id) = match self {
            Self::Join(s) => (0, s.0),
            Self::Watch(s) => (1, s.0),
            Self::World(w) => (2, w),
            Self::Record(n) | Self::Report(n) => {
                b.push(if matches!(self, Self::Record(_)) {
                    3
                } else {
                    4
                });
                b.extend_from_slice(&n.to_le_bytes());
                return b.into();
            }
            Self::Channel(channel) => {
                b.push(6);
                b.extend_from_slice(&channel.to_le_bytes());
                return b.into();
            }
            Self::Invite(i) => {
                b.push(5);
                b.extend_from_slice(i.bytes());
                return b.into();
            }
        };
        b.push(op);
        b.extend_from_slice(&id.to_le_bytes());
        b.into()
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (&op, raw) = bytes.split_first()?;
        match op {
            0..=2 => {
                let id = u32::from_le_bytes(raw.try_into().ok()?);
                (id != 0).then_some(match op {
                    0 => Self::Join(SessionId(id)),
                    1 => Self::Watch(SessionId(id)),
                    _ => Self::World(id),
                })
            }
            3 | 4 => {
                let id = i64::from_le_bytes(raw.try_into().ok()?);
                (id > 0).then_some(if op == 3 {
                    Self::Record(id)
                } else {
                    Self::Report(id)
                })
            }
            5 => Some(Self::Invite(auth::Invite::decode(raw)?)),
            6 => {
                let id = u16::from_le_bytes(raw.try_into().ok()?);
                (id != 0).then_some(Self::Channel(id))
            }
            _ => None,
        }
    }
}

mod directory;
pub use directory::*;
