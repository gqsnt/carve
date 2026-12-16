//! Seek-only Source BSP reader and player collision. All numeric disk fields
//! are little-endian. No dependency on platform ABI or aligned input buffers.
mod cache;
mod directory;
mod entities;
mod records;

pub use directory::{Bsp, Header, Lump, ReadStats, lump};
pub use entities::{Entities, Entity, Output, parse_vector};
pub use glam::{Mat3, Vec3};
mod geometry;
pub use geometry::{
    Bounds, DispVertex, Displacement, Face, Geometry, Model, rotation, sin_cos_degrees,
};
pub mod collision;
mod props;
pub use props::{StaticProp, StaticProps};
pub mod surface;
mod visibility;
pub use visibility::{Leaf, Visibility};
