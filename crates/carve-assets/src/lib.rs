//! Client-only readers for installed content. Virtual paths are archive
//! lookups, never commands or untrusted filesystem paths.
mod archive;
mod bytes;
mod keyvalues;
pub use keyvalues::steam_libraries;
pub mod soundscape;
pub use archive::{AssetStats, Assets, normalize};
mod physics;
pub use physics::{ImportStats, import_props};
pub mod vmt;
pub mod vtf;

pub mod studio;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
