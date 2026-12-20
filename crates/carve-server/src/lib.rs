//! Authoritative simulation shared by the dedicated binary and local client.
mod admin;
mod arena;
mod browse;
mod catalog;
pub mod chat;
mod config;
pub use config::{Asset, Rotation, ServerAuth, ServerConfig};
mod endpoint;
pub mod runtime;
#[cfg(feature = "test-support")]
pub mod test_support;
mod world;
pub use runtime::ServerRuntime;
pub use world::{DEFAULT_CAPACITY, Server, Session, TickStats, World, WorldPolicy};
use world::{TravelTarget, Upcall};
#[cfg(feature = "experimental-extensions")]
mod extensions;
pub mod interest;
mod local;
mod menus;
mod view;
mod watch;
pub use arena::{Arena, MapRules, Rules, map_name};
pub use carve_db::{LocalMap, local_library};
pub use catalog::{Catalog, MapFile, catalog};
pub use endpoint::{Buffers, Traffic};
pub use local::{Local, LocalFrame};
pub use watch::{SpectateTarget, watch_sample};

use anyhow::{Context, Result, ensure};
use carve_db::{Sqlite, Store};
use carve_net::{Avatar, Line, Peers, SessionId, Text, TickInput, VISIBLE_PEERS, View};
use carve_plugins::{Host, Runner, Setup};
use carve_sim::{Physics, game::Step};
use std::{path::Path, sync::Arc};

#[cfg(test)]
extern crate self as carve_server;
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;
