//! Incident evidence is a bounded window, never a proof of a ranked run.
//! The durable EVD1 header includes every movement program that applied
//! inside the window, including track changes, keyed by command offset.
use super::*;
use anyhow::Context;
use carve_sim::{Physics, game::CourseRules};
use std::{collections::VecDeque, sync::Arc};

#[derive(Default, Clone)]
pub struct History(Arc<VecDeque<(u64, Arc<CourseRules>)>>);
impl History {
    /// Called only on a reset. Repeated restarts with unchanged movement
    /// rules do not copy any course data.
    pub fn select(&mut self, next: u64, rules: &Arc<CourseRules>) {
        if self
            .0
            .back()
            .is_some_and(|(_, r)| r.digest() == rules.digest())
        {
            return;
        }
        let history = Arc::make_mut(&mut self.0);
        if history.back().is_some_and(|&(t, _)| t == next) {
            history.pop_back();
        }
        while history
            .get(1)
            .is_some_and(|&(t, _)| t.saturating_add(3840 + 256) < next)
        {
            history.pop_front();
        }
        history.push_back((next, rules.clone()));
    }
    pub fn clip<'a>(
        &self,
        data: admin::EvidenceSlice<'a>,
        start: u64,
        content: ContentIdentity,
        physics: Physics,
    ) -> Clip<'a> {
        Clip {
            data,
            context: ContextData {
                history: self.clone(),
                start,
                content,
                physics,
            },
        }
    }
}
#[derive(Clone)]
pub(crate) struct ContextData {
    history: History,
    start: u64,
    content: ContentIdentity,
    physics: Physics,
}

pub struct Clip<'a> {
    pub(crate) data: admin::EvidenceSlice<'a>,
    pub(crate) context: ContextData,
}
impl Clip<'_> {
    pub fn capture(self) -> admin::Evidence {
        admin::Evidence {
            bytes: self.data.to_vec(),
            context: self.context,
            recycle: None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub content: ContentIdentity,
    pub rules: Hash,
    pub version: SimVersion,
}
pub(crate) struct Prepared {
    pub pin: Pin,
    pub cin: Hash,
    pub revision: Hash,
}
/// One lazy scratch space per storage worker. Churning connections produce
/// many slightly different clip sizes. Reuse the same pages and codec rather
/// than growing the allocator's resident set with each size class.
#[derive(Default)]
pub(super) struct Scratch {
    plain: Vec<u8>,
    packed: Vec<u8>,
    codec: Option<zstd::bulk::Compressor<'static>>,
}
impl Scratch {
    pub(super) fn prepare(
        &mut self,
        evidence: &admin::Evidence,
        store: &FileBlobStore,
    ) -> Result<Prepared> {
        let result = evidence.context.prepare(&evidence.bytes, store, self);
        // Long, rare windows must not permanently pin their largest buffers.
        if self.plain.capacity().max(self.packed.capacity()) > 1 << 20 {
            *self = Self::default();
        }
        result
    }
}
impl ContextData {
    fn prepare(
        &self,
        raw: &[u8],
        store: &FileBlobStore,
        scratch: &mut Scratch,
    ) -> Result<Prepared> {
        let head = raw.get(..12).context("missing evidence header")?;
        let prefix = u32::from_le_bytes(head[4..8].try_into()?);
        let visible = u32::from_le_bytes(head[8..].try_into()?);
        let hz = (30_000_000_000 / self.physics.rate.interval().as_nanos()) as u32;
        ensure!(
            prefix < 256 && (1..=hz).contains(&visible),
            "invalid incident range"
        );
        let end = self
            .start
            .checked_add(u64::from(prefix + visible))
            .context("incident range")?;
        let bytes = &mut scratch.plain;
        bytes.clear();
        bytes.reserve(raw.len() + 256);
        bytes.extend_from_slice(head);
        bytes.extend_from_slice(b"PIN1");
        bytes.extend_from_slice(&self.content.map_sha256);
        bytes.extend_from_slice(&self.content.supplement_sha256);
        let start = bytes.len();
        let version = self.physics.sim_version();
        let profile = version.name().as_bytes();
        bytes.push(profile.len().try_into()?);
        bytes.extend_from_slice(profile);
        bytes.extend_from_slice(&self.physics.bytes());
        // Multiple restarts on the same pair of courses share the encoded
        // layouts. A reference can only point backward into this clip.
        let history = &self.history.0;
        let first = history
            .partition_point(|(at, _)| *at <= self.start)
            .checked_sub(1)
            .context("missing initial course")?;
        let last = history.partition_point(|(at, _)| *at < end);
        bytes.extend_from_slice(&u16::try_from(last - first)?.to_le_bytes());
        let mut known = std::collections::BTreeMap::new();
        for (tick, rules) in history.range(first..last) {
            let at = u32::try_from(tick.saturating_sub(self.start))?;
            bytes.extend_from_slice(&at.to_le_bytes());
            let next = u16::try_from(known.len())?;
            let index = *known.entry(rules.digest()).or_insert(next);
            bytes.extend_from_slice(&index.to_le_bytes());
            if index == next {
                let b = rules.encode();
                ensure!(
                    b.len() + bytes.len() + raw.len() + 4 <= MAX_REPLAY,
                    "incident course history too large"
                );
                bytes.extend_from_slice(&u32::try_from(b.len())?.to_le_bytes());
                bytes.extend_from_slice(&b);
            }
        }
        let pin = Pin {
            content: self.content,
            version,
            rules: Sha256::digest(&bytes[start..]).into(),
        };
        bytes.extend_from_slice(&pin.rules);
        bytes.extend_from_slice(&raw[12..]);
        let revision = store
            .pin(self.content)?
            .context("missing incident simulation")?;
        let codec = match &mut scratch.codec {
            Some(codec) => codec,
            None => scratch.codec.insert(zstd::bulk::Compressor::new(3)?),
        };
        blob::encode_inputs(bytes, codec, &mut scratch.packed)?;
        let cin = store.put(Kind::Inputs, &scratch.packed)?.sha256;
        Ok(Prepared { pin, cin, revision })
    }
}
