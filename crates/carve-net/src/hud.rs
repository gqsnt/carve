//! CRV17 presentation slots. The two built-in displays are adapters. A
//! third extension needs a definition and three values, not a wire change.
use super::{ArrayString, ArrayVec, codec};
use std::sync::Arc;
pub const SLOTS: usize = 8;
const PRIMARY: usize = SLOTS * 3;
pub(super) const WORDS: usize = PRIMARY + 3;
const _: () = assert!(carve_ext_abi::MAX_WIDGETS <= SLOTS && WORDS <= 32);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HudSlot(u8);
impl HudSlot {
    pub const SSJ: Self = Self(0);
    pub const TRAINER: Self = Self(1);
    pub fn new(id: u8) -> Option<Self> {
        (usize::from(id) < SLOTS).then_some(Self(id))
    }
    pub fn index(self) -> usize {
        self.0.into()
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Values(pub [[i32; 3]; SLOTS], pub carve_ext_abi::JumpStats);
impl Values {
    pub fn set(&mut self, slot: HudSlot, values: [i32; 3]) {
        self.0[slot.index()] = values
    }
    pub fn get(&self, slot: HudSlot) -> [i32; 3] {
        self.0[slot.index()]
    }
    pub(super) fn lanes(&self) -> [u32; WORDS] {
        let quality = self.1.words();
        std::array::from_fn(|i| {
            if i < PRIMARY {
                self.0[i / 3][i % 3] as u32
            } else {
                quality[i - PRIMARY]
            }
        })
    }
    pub(super) fn from_lanes(fields: [u32; WORDS]) -> Option<Self> {
        let stats = carve_ext_abi::JumpStats::from_words([
            fields[PRIMARY],
            fields[PRIMARY + 1],
            fields[PRIMARY + 2],
        ])?;
        Some(Self(
            std::array::from_fn(|i| std::array::from_fn(|j| fields[i * 3 + j] as i32)),
            stats,
        ))
    }
}
impl From<carve_ext_abi::Values> for Values {
    fn from(v: carve_ext_abi::Values) -> Self {
        let mut out = Self::default();
        out.0[..v.0.len()].copy_from_slice(&v.0);
        out.1 = v.1;
        out
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Definition {
    pub hints: carve_ext_abi::Hints,
    pub slot: HudSlot,
    pub order: u8,
    pub accent: u8,
    pub caption: ArrayString<20>,
}
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Definitions(pub ArrayVec<Option<Definition>, SLOTS>);
impl From<&carve_ext_abi::Definitions> for Definitions {
    fn from(d: &carve_ext_abi::Definitions) -> Self {
        Self(
            d.0.iter()
                .map(|def| {
                    def.map(|v| Definition {
                        hints: v.hints,
                        slot: HudSlot(v.kind as u8),
                        order: v.order,
                        accent: v.accent,
                        caption: v.caption,
                    })
                })
                .collect(),
        )
    }
}
impl Definitions {
    pub fn set(&mut self, v: Definition) {
        while self.0.len() <= v.slot.index() {
            self.0.push(None)
        }
        self.0[v.slot.index()] = Some(v)
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        let mut b = codec::Buffer::<{ 1 + SLOTS * (24 + carve_ext_abi::Hints::WIDTH) }>::default();
        b.u8(self.0.len() as u8)?;
        for (i, d) in self.0.iter().enumerate() {
            if let Some(v) = d {
                if v.slot.index() != i {
                    return None;
                }
                b.u8(i as u8)?;
                b.u8(v.order)?;
                b.u8(v.accent)?;
                b.string(&v.caption)?;
                b.bytes(&v.hints.encode())?;
            } else {
                b.u8(255)?;
            }
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = codec::Reader(bytes);
        let mut out = Self::default();
        let n = usize::from(r.u8()?);
        if n > SLOTS {
            return None;
        }
        for i in 0..n {
            let tag = r.u8()?;
            if tag == 255 {
                out.0.push(None);
                continue;
            }
            let slot = HudSlot::new(tag)?;
            if slot.index() != i {
                return None;
            }
            let v = Definition {
                slot,
                order: r.u8()?,
                accent: r.u8()?,
                caption: r.string()?,
                hints: carve_ext_abi::Hints::decode(r.take(carve_ext_abi::Hints::WIDTH)?)?,
            };
            if v.caption.trim().is_empty() {
                return None;
            }
            out.0.push(Some(v));
        }
        r.0.is_empty().then_some(out)
    }
}
