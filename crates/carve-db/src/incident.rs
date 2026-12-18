//! Read-only identity of a historical EVD1 clip.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub content: ContentIdentity,
    pub rules: Hash,
    pub version: SimVersion,
}

/// Metadata for a trusted historical EVD1 import. The live reporter records
/// an audit note and does not synthesize a clip.
pub enum Event<'a> {
    Report {
        reporter: AccountId,
        target: AccountId,
        reason: &'a str,
        chat: &'a str,
    },
    Flag {
        target: AccountId,
        kind: &'a str,
        tick: u32,
    },
}
