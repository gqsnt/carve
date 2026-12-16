//! Built-in group plugins are clients of the same serialized interface as
//! external extensions. Allocation occurs only when registering a plugin.
extern crate alloc;
use alloc::boxed::Box;
use carve_ext_abi::{Caption, Message, world::*};
use core::fmt::{Arguments, Write};
mod grid;
mod pace;

pub struct Descriptor {
    pub name: &'static str,
    pub title: &'static str,
    pub build: fn() -> Box<dyn WorldExtension>,
}
pub const PLUGINS: [Descriptor; 3] = [
    Descriptor {
        name: "race",
        title: "Race",
        build: || Box::new(grid::Grid::<false>::default()),
    },
    Descriptor {
        name: "knockout",
        title: "Knockout",
        build: || Box::new(grid::Grid::<true>::default()),
    },
    Descriptor {
        name: "wrpace",
        title: "WR pace",
        build: || Box::new(pace::WrPaceAlert),
    },
];
type Emit<'a> = &'a mut dyn FnMut(Effect);
fn note(out: Emit<'_>, user: SessionId, words: Arguments<'_>) {
    let mut text = Message::new();
    if text.write_fmt(words).is_ok() {
        out(Effect::Notice { user, text })
    }
}
fn caption(s: &str) -> Caption {
    Caption::from(s).unwrap_or_default()
}
