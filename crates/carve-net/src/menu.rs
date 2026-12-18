//! Bounded, presentation-only menus. A peer can return only the generation
//! and a key. The server owns every action and validates the current board.
use super::*;
use codec::{Buffer, Reader};
use std::sync::Arc;
pub const ROWS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Records = 0,
    Styles = 1,
    Maps = 2,
    Saves = 5,
}
impl Kind {
    pub const fn read(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Records),
            1 => Some(Self::Styles),
            2 => Some(Self::Maps),
            5 => Some(Self::Saves),
            _ => None,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub label: Name,
    pub detail: Name,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub generation: u32,
    pub kind: Kind,
    pub page: u16,
    pub pages: u16,
    pub rows: ArrayVec<Row, ROWS>,
}
impl Table {
    fn write<const N: usize>(&self, b: &mut Buffer<N>) -> Option<()> {
        b.u32(self.generation)?;
        b.u8(self.kind as u8)?;
        b.u16(self.page)?;
        b.u16(self.pages)?;
        b.u8(self.rows.len() as u8)?;
        for row in &self.rows {
            b.string(&row.label)?;
            b.string(&row.detail)?;
        }
        Some(())
    }
    fn read(r: &mut Reader<'_>) -> Option<Self> {
        let generation = r.u32()?;
        let kind = Kind::read(r.u8()?)?;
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
/// CRV19 sheet cells always carry a bounded text representation. A client
/// unfamiliar with a column's formatting hint still shows its contents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Column {
    #[default]
    Text = 0,
    Number = 1,
    Time = 2,
    Delta = 3,
    Badge = 4,
}
impl Column {
    pub fn decode(tag: u8) -> Self {
        match tag {
            1 => Self::Number,
            2 => Self::Time,
            3 => Self::Delta,
            4 => Self::Badge,
            _ => Self::Text,
        }
    }
}
pub type SheetBytes = ArrayVec<u8, { reliable::Key::Sheet.cap() }>;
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
