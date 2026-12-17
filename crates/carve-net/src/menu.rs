//! Bounded, presentation-only menus. A peer can return only the generation
//! and a key. The server owns every action and validates the current board.
use super::*;
use codec::{Buffer, Reader};
use std::sync::Arc;
pub const ROWS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Records,
    Styles,
    Maps,
    Ssj,
    Extension,
    Saves,
    Unfinished,
    RoomMaps,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub label: Name,
    pub detail: Name,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Menu {
    pub generation: u32,
    pub kind: Kind,
    pub page: u16,
    pub pages: u16,
    pub rows: ArrayVec<Row, ROWS>,
}
impl Menu {
    pub fn allows(&self, digit: u8) -> bool {
        match digit {
            1..=5 => usize::from(digit) <= self.rows.len(),
            6 | 9 => true,
            7 => self.page > 1,
            8 => self.page < self.pages,
            _ => false,
        }
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        let mut b = Buffer::<600>::default();
        b.u32(self.generation)?;
        b.u8(self.kind as u8)?;
        b.u16(self.page)?;
        b.u16(self.pages)?;
        b.u8(self.rows.len() as u8)?;
        for row in &self.rows {
            b.string(&row.label)?;
            b.string(&row.detail)?;
        }
        Some(Arc::from(b.0.as_slice()))
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        let generation = r.u32()?;
        let kind = *[
            Kind::Records,
            Kind::Styles,
            Kind::Maps,
            Kind::Ssj,
            Kind::Extension,
            Kind::Saves,
            Kind::Unfinished,
            Kind::RoomMaps,
        ]
        .get(r.u8()? as usize)?;
        let page = r.u16()?;
        let pages = r.u16()?;
        (generation != 0 && (1..=pages).contains(&page)).then_some(())?;
        let mut rows = ArrayVec::new();
        for _ in 0..r.u8()? {
            rows.try_push(Row {
                label: r.string()?,
                detail: r.string()?,
            })
            .ok()?;
        }
        r.0.is_empty().then_some(Self {
            generation,
            kind,
            page,
            pages,
            rows,
        })
    }
}
#[derive(Debug, Clone, Copy)]
pub struct Selection {
    pub generation: u32,
    pub digit: u8,
}
impl Selection {
    /// An Ask may happen to be five bytes long, too. Only Select owns
    /// the legacy digit grammar.
    pub fn from_update(update: &reliable::Update) -> Option<Self> {
        (update.key == reliable::Key::Select).then_some(())?;
        Self::decode(update.value.as_deref()?)
    }

    pub fn encode(self) -> Arc<[u8]> {
        let mut b = [0; 5];
        b[..4].copy_from_slice(&self.generation.to_le_bytes());
        b[4] = self.digit;
        Arc::from(b)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (g, key) = bytes.split_first_chunk::<4>()?;
        let &[digit] = key else {
            return None;
        };
        (1..=9).contains(&digit).then_some(Self {
            generation: u32::from_le_bytes(*g),
            digit,
        })
    }
}

/// CRV18 sheet cells always carry a bounded text representation. A client
/// unfamiliar with a column's formatting hint still shows its contents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Column {
    #[default]
    Text,
    Number,
    Time,
    Delta,
    Badge,
}
impl Column {
    pub fn decode(tag: u8) -> Self {
        [
            Self::Text,
            Self::Number,
            Self::Time,
            Self::Delta,
            Self::Badge,
        ]
        .get(usize::from(tag))
        .copied()
        .unwrap_or_default()
    }
}

mod sheet;
pub use sheet::{Ask, Choice, Selector, Sheet};

/// Rank exact and consecutive matches ahead of ordered subsequences.
/// Search is case-insensitive on ASCII map stems and never allocates.
pub fn fuzzy(needle: &str, value: &str) -> Option<usize> {
    let mut next = 0;
    let mut score = 0;
    for c in needle.chars().filter(|c| !c.is_whitespace()) {
        let start = next;
        let offset = value
            .get(next..)?
            .find(|v: char| v.eq_ignore_ascii_case(&c))?;
        next += offset + c.len_utf8();
        score += offset * if start == 0 { 1 } else { 4 };
    }
    Some(score)
}
