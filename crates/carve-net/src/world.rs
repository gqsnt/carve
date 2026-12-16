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
}
impl Navigate {
    pub fn encode(self) -> Arc<[u8]> {
        let (op, id) = match self {
            Self::Join(s) => (0, s.0),
            Self::Watch(s) => (1, s.0),
            Self::World(w) => (2, w),
        };
        let mut b = [op; 5];
        b[1..].copy_from_slice(&id.to_le_bytes());
        b.into()
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (&op, raw) = bytes.split_first()?;
        let id = u32::from_le_bytes(raw.try_into().ok()?);
        if id == 0 {
            return None;
        }
        match op {
            0 => Some(Self::Join(SessionId(id))),
            1 => Some(Self::Watch(SessionId(id))),
            2 => Some(Self::World(id)),
            _ => None,
        }
    }
}
