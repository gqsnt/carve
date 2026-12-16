//! Host-neutral world contracts. The host chooses the plugin namespace
//! and fixes the world generation before dispatching any user operation.
//! Frame tags 1–63 travel into an extension and 64–127 come back.
use super::{Caption, Message, VERSION};
use arrayvec::{ArrayString, ArrayVec};
use core::fmt;

pub const MAX_GROUP: usize = 200;
pub const COUNTDOWN: u16 = 1;
pub const GROUP: u16 = 2;
pub const STANDINGS: u16 = 4;
pub const PRESENTATION: u16 = 8;
pub const TIME: u16 = 16;
pub const STORAGE: u16 = 32;
pub const WEBHOOK: u16 = 64;
pub const OBSERVE: u16 = 128;

/// Zero denotes the whole group only for group announcements.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Hash)]
pub struct SessionId(pub u32);
impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AvatarStyle {
    #[default]
    Solid,
    /// Alpha is 0–255. Fade distance is in game units. Tint is RGB.
    Ghost {
        alpha: u8,
        fade_near: u16,
        tint: [u8; 3],
    },
    Hidden,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Stage {
    Forming,
    Countdown,
    Running,
    Intermission,
    Complete,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    Ready,
    Running,
    Finished,
    Dnf,
    Away,
    Out,
    Winner,
}
impl Status {
    pub fn racing(self) -> bool {
        matches!(self, Self::Ready | Self::Running)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Edge {
    Start,
    Split,
    Finish,
    Invalid,
}

/// Dispatch never transfers ownership of host data. Extension state is
/// scoped to this world. Only registered effects may cross the boundary.
pub trait WorldExtension: Send {
    fn capabilities(&self) -> u16;
    fn dispatch(&mut self, signal: Signal, emit: &mut dyn FnMut(Effect));
}

pub const MAX_FRAME: usize = 160;
pub type Frame = ArrayVec<u8, MAX_FRAME>;
trait Wire: Sized {
    fn put(self, out: &mut Frame) -> Option<()>;
    fn take(input: &mut &[u8]) -> Option<Self>;
}
impl<const N: usize> Wire for [u8; N] {
    fn put(self, out: &mut Frame) -> Option<()> {
        out.try_extend_from_slice(&self).ok()
    }
    fn take(input: &mut &[u8]) -> Option<Self> {
        let (head, rest) = input.split_first_chunk::<N>()?;
        *input = rest;
        Some(*head)
    }
}
macro_rules! numbers {
    ($($t:ty),+) => {$(
        impl Wire for $t {
            fn put(self,out:&mut Frame)->Option<()>{self.to_le_bytes().put(out)}
            fn take(input:&mut &[u8])->Option<Self>{Some(Self::from_le_bytes(Wire::take(input)?))}
        }
    )+}
}
numbers!(u8, u16, u32, u64, i32, i64);
impl Wire for bool {
    fn put(self, out: &mut Frame) -> Option<()> {
        (self as u8).put(out)
    }
    fn take(input: &mut &[u8]) -> Option<Self> {
        match u8::take(input)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}
impl Wire for SessionId {
    fn put(self, out: &mut Frame) -> Option<()> {
        self.0.put(out)
    }
    fn take(input: &mut &[u8]) -> Option<Self> {
        Some(Self(u32::take(input)?))
    }
}
impl<const N: usize> Wire for ArrayString<N> {
    fn put(self, out: &mut Frame) -> Option<()> {
        if self.chars().any(char::is_control) {
            return None;
        }
        u8::try_from(self.len()).ok()?.put(out)?;
        out.try_extend_from_slice(self.as_bytes()).ok()
    }
    fn take(input: &mut &[u8]) -> Option<Self> {
        let n = usize::from(u8::take(input)?);
        let (s, rest) = input.split_at_checked(n)?;
        *input = rest;
        let s = core::str::from_utf8(s).ok()?;
        if s.chars().any(char::is_control) {
            return None;
        }
        Self::from(s).ok()
    }
}
impl Wire for [Caption; 5] {
    fn put(self, out: &mut Frame) -> Option<()> {
        for c in self {
            c.put(out)?;
        }
        Some(())
    }
    fn take(input: &mut &[u8]) -> Option<Self> {
        let mut v = Self::default();
        for c in &mut v {
            *c = Caption::take(input)?;
        }
        Some(v)
    }
}
macro_rules! tags {
    ($t:ident: $($v:ident),+) => {
        impl $t {
            pub fn read(tag:u8)->Option<Self> { [$(Self::$v),+].get(tag as usize).copied() }
        }
        impl Wire for $t {
            fn put(self,out:&mut Frame)->Option<()>{(self as u8).put(out)}
            fn take(input:&mut &[u8])->Option<Self>{Self::read(u8::take(input)?)}
        }
    }
}
tags!(Stage: Forming,Countdown,Running,Intermission,Complete);
tags!(Status: Ready,Running,Finished,Dnf,Away,Out,Winner);
tags!(Edge: Start,Split,Finish,Invalid);
impl Wire for AvatarStyle {
    fn put(self, out: &mut Frame) -> Option<()> {
        match self {
            Self::Solid => 0u8.put(out),
            Self::Hidden => 1u8.put(out),
            Self::Ghost {
                alpha,
                fade_near,
                tint,
            } => {
                if !(1..=4096).contains(&fade_near) {
                    return None;
                }
                2u8.put(out)?;
                alpha.put(out)?;
                fade_near.put(out)?;
                tint.put(out)
            }
        }
    }
    fn take(input: &mut &[u8]) -> Option<Self> {
        match u8::take(input)? {
            0 => Some(Self::Solid),
            1 => Some(Self::Hidden),
            2 => {
                let alpha = u8::take(input)?;
                let fade_near = u16::take(input)?;
                (1..=4096).contains(&fade_near).then_some(())?;
                Some(Self::Ghost {
                    alpha,
                    fade_near,
                    tint: Wire::take(input)?,
                })
            }
            _ => None,
        }
    }
}
// The same field list defines the Rust value and both byte directions.
// No enum discriminant, host pointer or platform-sized integer is copied.
macro_rules! frames {
    ($kind:ident, $($tag:literal => $name:ident { $($f:ident:$t:ty),* }),+ $(,)?)=>{
        #[derive(Clone,Copy,Debug,PartialEq,Eq)]
        pub enum $kind { $( $name{$($f:$t),*} ),+ }
        impl $kind {
            pub fn encode(self)->Option<Frame> {
                let mut out=Frame::new();
                VERSION.put(&mut out)?;
                match self { $(Self::$name{$($f),*}=>{($tag as u8).put(&mut out)?; $($f.put(&mut out)?;)*}),+ }
                Some(out)
            }
            pub fn decode(mut input:&[u8])->Option<Self>{
                if input.len()>MAX_FRAME || u8::take(&mut input)?!=VERSION{return None}
                let value=match u8::take(&mut input)? {
                    $($tag=>Self::$name{$($f:<$t>::take(&mut input)?),*}),+,
                    _=>return None,
                };
                input.is_empty().then_some(value)
            }
        }
    }
}
frames!(Signal,
    1=>World{epoch:u32,tick_ns:u32},
    2=>Command{user:SessionId,args:Message,may_join:bool},
    3=>Select{user:SessionId,item:u8,may_join:bool},
    4=>Go{round:u8},
    5=>Timer{key:u8,tick:u32},
    6=>Run{user:SessionId,edge:Edge,gate:u16,ticks:u32,elapsed_ns:u64,delta_ms:i32},
    7=>Depart{user:SessionId,tick:u32},
    8=>Resume{user:SessionId},
    9=>Value{user:SessionId,key:Caption,value:i64},
    10=>WorldRecord{run:u64,elapsed_ns:u64,track:u16,stage:u16},
    11=>Cancel{},
);
frames!(Effect,
    64=>Open{owner:SessionId,capacity:u16,eligible:bool},
    65=>Join{user:SessionId},
    66=>Leave{user:SessionId},
    67=>Close{},
    68=>SyncStart{round:u8,freeze_ticks:u16},
    69=>Stage{round:u8,phase:Stage,eligible:bool},
    70=>Standing{user:SessionId,rank:u16,status:Status,gate:u16,ticks:u32},
    71=>Avatar{user:SessionId,style:AvatarStyle},
    72=>Spectate{user:SessionId,target:SessionId},
    73=>Timer{key:u8,after_ticks:u32},
    74=>Set{user:SessionId,key:Caption,value:i64},
    75=>Get{user:SessionId,key:Caption},
    76=>Menu{user:SessionId,labels:[Caption;5]},
    77=>Notice{user:SessionId,text:Message},
    78=>Webhook{run:u64},
    79=>Listen{user:SessionId,enabled:bool},
);
impl Effect {
    pub fn capability(self) -> u16 {
        match self {
            Self::Open { .. } | Self::Join { .. } | Self::Leave { .. } | Self::Close {} => GROUP,
            Self::SyncStart { .. } => COUNTDOWN,
            Self::Standing { .. } | Self::Stage { .. } => STANDINGS,
            Self::Avatar { .. }
            | Self::Spectate { .. }
            | Self::Menu { .. }
            | Self::Notice { .. } => PRESENTATION,
            Self::Timer { .. } => TIME,
            Self::Get { .. } | Self::Set { .. } => STORAGE,
            Self::Webhook { .. } => WEBHOOK,
            Self::Listen { .. } => OBSERVE,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_direction_capacity_and_utf8_are_checked() {
        let value = Signal::Command {
            user: SessionId(1),
            args: Message::from("привет").unwrap(),
            may_join: true,
        };
        let mut bytes = value.encode().unwrap();
        assert_eq!(Signal::decode(&bytes), Some(value));
        for n in 0..bytes.len() {
            assert!(Signal::decode(&bytes[..n]).is_none());
        }
        assert!(Effect::decode(&bytes).is_none());
        bytes[0] = 1;
        assert!(Signal::decode(&bytes).is_none());
        bytes[0] = VERSION;
        bytes[7] = 0xff;
        assert!(Signal::decode(&bytes).is_none());
        let max = Caption::from("12345678901234567890").unwrap();
        for v in [
            Effect::Menu {
                user: SessionId(2),
                labels: [max; 5],
            },
            Effect::Set {
                user: SessionId(2),
                key: max,
                value: i64::MIN,
            },
            Effect::Avatar {
                user: SessionId(4),
                style: AvatarStyle::Ghost {
                    alpha: 78,
                    fade_near: 130,
                    tint: [1, 2, 3],
                },
            },
        ] {
            let mut b = v.encode().unwrap();
            assert_eq!(Effect::decode(&b), Some(v));
            b.push(1);
            assert!(Effect::decode(&b).is_none());
        }
    }
}
