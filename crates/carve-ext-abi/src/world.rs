//! Host-neutral world contracts. The host chooses the plugin namespace
//! and fixes the world generation before dispatching any user operation.
//! Frame tags 1–63 travel into an extension and 64–127 come back.
use super::{Message, VERSION};
use arrayvec::{ArrayString, ArrayVec};
use core::fmt;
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
/// Privileged world modes are opt-in. The host checks a session generation
/// before applying any requested action. There is no per-tick callback.
pub trait WorldMode: Send {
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
numbers!(u8, u16, u32);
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
    2=>Command{user:SessionId,args:Message},
    7=>Depart{user:SessionId,tick:u32},
);
frames!(Effect,
    71=>Avatar{user:SessionId,style:AvatarStyle},
    77=>Notice{user:SessionId,text:Message},
    80=>Restart{user:SessionId},
);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_direction_capacity_and_utf8_are_checked() {
        let value = Signal::Command {
            user: SessionId(1),
            args: Message::from("привет").unwrap(),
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
        let max = Message::from(core::str::from_utf8(&[b'x'; 96]).unwrap()).unwrap();
        for v in [
            Effect::Notice {
                user: SessionId(2),
                text: max,
            },
            Effect::Restart { user: SessionId(3) },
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
