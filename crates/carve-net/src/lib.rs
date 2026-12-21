//! Native fixed-step time trial protocol. Only Carve peers use this format.
//! No representation depends on endianness, padding or the Rust ABI.
pub mod auth;
pub use auth::HubTrust;
mod browser;
pub mod chat;
mod context;
pub use context::CourseContext;
pub mod ballot;
pub use ballot::{Ballot, MapVote, VoteOption};
pub mod ordered;
pub use ordered::NoticeTone;
pub mod reliable;
pub mod results;
pub use browser::{Browser, Reply, query, query_while};
pub mod hud;
pub use hud::{
    Definitions, MapTimer, MapTimerKind, Readout, ReplayTimeline, Rewind, SlotId, TimerTone,
    Values, Watching,
};
pub mod browse;
mod codec;
pub mod latency;
pub mod menu;
mod physics;
mod prediction;
mod remote;
pub mod tools;
pub mod watch;
pub use remote::{NetworkStats, Remote};
mod scores;
pub mod world;
pub use world::WorldTransition;
mod zones;
pub use zones::{ActiveCourse, Download, Format, Manifest};
mod snapshot;
pub use scores::{SCORE_PAGE, SCORE_PAGES, Scoreboard, Standing};

use arrayvec::{ArrayString, ArrayVec};
use carve_sim::{Mode, Physics, Player, UserCmd, Vec3};
pub use codec::{
    CAPS, CRS2, CRV17, CRV18, CRV19, CRV20, MAX_PACKET, MIN_SUPPORTED, Packet, PacketKind,
    PacketRef, VERSION, decode, encode, upgrade_reply, upgrade_reply_for,
};
pub use prediction::{Adjust, Client, Inbox, PeerView, Position, TickInput};
pub use snapshot::{Authoritative, Receiver, Sender, Transmission, View};

/// Wire interest window, independent of world population.
pub const VISIBLE_PEERS: usize = 32;
pub const MAX_RUNNERS: usize = 512;
mod presentation;
pub use presentation::{AvatarStyle, SessionId};
mod error;
pub use error::{NetError, RejectReason, Rejection};
pub use snapshot::LiveFeed;
pub const REDUNDANCY: usize = 4;
pub const TEXT: usize = 192;
pub type Text = ArrayString<TEXT>;
pub type Name = ArrayString<48>;

/// Sequences are comparable within a half-window. At 128 Hz this is
/// more than 190 days. All live history spans at most a few seconds.
pub fn after(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    /// Package and cache hints. These do not identify gameplay.
    pub directory: u32,
    pub gameplay: u32,
    pub supplement: u32,
    pub gameplay_sha256: carve_sim::Hash,
    pub supplement_sha256: carve_sim::Hash,
}
impl Identity {
    pub fn content(self) -> carve_sim::ContentIdentity {
        carve_sim::ContentIdentity {
            map_sha256: self.gameplay_sha256,
            supplement_sha256: self.supplement_sha256,
        }
    }
    pub fn same_gameplay(self, other: Self) -> bool {
        self.content() == other.content()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hello {
    pub min_version: u8,
    pub max_version: u8,
    pub capabilities: u32,
    pub key: carve_sim::Hash,
    pub nonce: u64,
    pub identity: Identity,
    pub name: Name,
}
impl Hello {
    /// Initiator fills the ephemeral key before sending this request.
    pub fn new(nonce: u64, identity: Identity, name: Name) -> Self {
        Self {
            min_version: MIN_SUPPORTED,
            max_version: VERSION,
            capabilities: CAPS,
            key: [0; 32],
            nonce,
            identity,
            name,
        }
    }
    pub fn negotiated(&self) -> Option<u8> {
        (self.capabilities & CAPS == CAPS).then_some(())?;
        codec::negotiate(self.min_version, self.max_version, MIN_SUPPORTED, VERSION)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Offer {
    pub version: u8,
    pub signature: Option<([u8; 32], [u8; 64])>,
    pub key: [u8; 32],
    pub challenge: [u8; 32],
    pub nonce: u64,
    pub info: ServerInfo,
}

pub type ServerName = ArrayString<80>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ServerInfo {
    pub name: ServerName,
    pub map: Text,
    pub identity: Identity,
    pub physics: Physics,
    pub mode: Mode,
    pub players: u16,
    pub capacity: u16,
    /// Future bits 9..15 survive decode and re-encoding.
    pub features: u16,
}

/// Only a stem may cross the wire. Resolve it by matching a local catalog
/// entry before opening a file. Remote peers cannot specify filesystem paths.
pub fn valid_stem(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= TEXT
        && s.trim() == s
        && !s.starts_with('.')
        && !s.ends_with('.')
        && !s.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !s.chars().any(char::is_control)
}
impl ServerInfo {
    pub const PRACTICE: u16 = 1 << 0;
    pub const ZONES: u16 = 1 << 1;
    pub const REPLAYS: u16 = 1 << 2;
    pub const MAPVOTE: u16 = 1 << 3;
    pub const FASTDL: u16 = 1 << 4;
    // Bits 5 and 6 are permanently reserved.
    pub const RANKED: u16 = 1 << 7;
    pub const WIDGETS: u16 = 1 << 8;
    pub const fn has(&self, feature: u16) -> bool {
        self.features & feature == feature
    }

    pub fn valid(&self) -> bool {
        self.features & 0x60 == 0
            && !self.name.is_empty()
            && self.name.trim() == self.name.as_str()
            && !self.name.chars().any(char::is_control)
            && valid_stem(&self.map)
            && (1..=MAX_RUNNERS as u16).contains(&self.capacity)
            && self.players <= self.capacity
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub id: u32,
    pub text: Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Input {
    pub view_epoch: u32,
    pub cmd: UserCmd,
}

impl Input {
    /// Discard look commands sampled before an authoritative view reset.
    pub fn applied(self, epoch: u32, p: &Player) -> UserCmd {
        if self.view_epoch == epoch {
            self.cmd
        } else {
            UserCmd {
                pitch: p.pitch,
                yaw: p.yaw,
                ..self.cmd
            }
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Inputs {
    pub acknowledged: Option<u32>,
    pub first: u32,
    pub commands: ArrayVec<Input, REDUNDANCY>,
    /// Reliable ordered console or chat message. Resend until the next
    /// authoritative state acknowledges this ID.
    pub line: Option<Line>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Avatar {
    pub position: Vec3,
    pub pitch: f32,
    pub yaw: f32,
    pub ducked: bool,
    /// Footsteps require support. A horizontal slide alone is insufficient.
    pub grounded: bool,
    /// Incremented on discontinuities, including slot reuse.
    pub cut: u8,
}

impl Avatar {
    pub fn player(p: &Player, cut: u8) -> Self {
        Self {
            position: p.position,
            pitch: p.pitch,
            yaw: p.yaw,
            ducked: p.ducked,
            grounded: p.grounded(),
            cut,
        }
    }
    pub fn between(self, to: Self, fraction: f32) -> Self {
        self.between_samples(to, fraction, 0., 0.)
    }
    fn between_samples(self, to: Self, fraction: f32, seconds: f32, limit: f32) -> Self {
        // Velocity limits apply to components. A 10 Hz distant feed can
        // legitimately cover more than 512 units, especially after loss.
        let reach = (seconds * limit * 3f32.sqrt() + 1.).max(512.);
        if self.cut != to.cut || self.position.distance_squared(to.position) > reach * reach {
            return to;
        }
        let f = fraction.clamp(0., 1.);
        Self {
            position: self.position.lerp(to.position, f),
            pitch: self.pitch + (to.pitch - self.pitch) * f,
            yaw: self.yaw + ((to.yaw - self.yaw + 180.).rem_euclid(360.) - 180.) * f,
            ..to
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Peers {
    pub held: u32,
    pub tick: u32,
    pub world_epoch: u32,
    /// The logical occupant is also the generation tag. A wire index
    /// alone is never a suitable target for a camera or party.
    pub occupants: [SessionId; VISIBLE_PEERS],
    pub poses: [Option<Avatar>; VISIBLE_PEERS],
}
