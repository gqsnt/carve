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
    // The serial is opaque to CRV20. Partition it so a client can tell
    // automatic offers from explicit ones even if the directory is stale.
    // Always use the entire serial for equality and transport handoff.
    const AUTOMATIC: u32 = 1 << 31;

    pub fn allocate(counter: &mut u32, world_epoch: u32, automatic: bool) -> Self {
        *counter = (counter.wrapping_add(1) & !Self::AUTOMATIC).max(1);
        Self {
            serial: *counter | if automatic { Self::AUTOMATIC } else { 0 },
            world_epoch,
        }
    }

    pub fn automatic(self) -> bool {
        self.serial & Self::AUTOMATIC != 0
    }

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
#[repr(u8)]
pub enum Phase {
    Prepare = 0,
    Commit = 1,
    Abort = 2,
}

impl Phase {
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    pub const fn from_wire_id(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Prepare),
            1 => Some(Self::Commit),
            2 => Some(Self::Abort),
            _ => None,
        }
    }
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
        b.u8(self.phase.wire_id())?;
        b.info(self.info)?;
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let destination = Destination::read(&mut r)?;
        let phase = Phase::from_wire_id(r.u8()?)?;
        let info = r.info()?;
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
#[repr(u8)]
pub enum Navigate {
    Watch(SessionId) = 1,
    World(u32) = 2,
    Channel(u16) = 6,
}
impl Navigate {
    pub fn encode(self) -> Arc<[u8]> {
        let mut b = [0; 5];
        let (tag, id) = match self {
            Self::Watch(s) => (1, s.0),
            Self::World(epoch) => (2, epoch),
            Self::Channel(channel) => {
                let [lo, hi] = channel.to_le_bytes();
                return Arc::from([6, lo, hi]);
            }
        };
        b[0] = tag;
        b[1..].copy_from_slice(&id.to_le_bytes());
        b.into()
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (&op, raw) = bytes.split_first()?;
        match op {
            1 => {
                let id = u32::from_le_bytes(raw.try_into().ok()?);
                (id != 0).then_some(Self::Watch(SessionId(id)))
            }
            2 => {
                let id = u32::from_le_bytes(raw.try_into().ok()?);
                (id != 0).then_some(Self::World(id))
            }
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
