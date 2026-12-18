//! Read-only identity of a historical EVD1 clip.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub content: ContentIdentity,
    pub rules: Hash,
    pub version: SimVersion,
}
