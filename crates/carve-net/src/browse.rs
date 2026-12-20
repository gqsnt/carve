//! Versioned, bounded reads. Requests are replaceable, while actions
//! reference only the last snapshot retained by the authority.
use crate::{
    Name, Text,
    codec::{Buffer, Reader},
    menu::Selector,
    valid_stem,
};
use arrayvec::ArrayVec;
use std::sync::Arc;
pub const MAPS: usize = 24;
pub const ROWS: usize = 10;
pub const ALL_TIERS: u16 = 0x1ff;
const VERSION: u8 = 1;
pub const RANKED: u8 = 3;
pub const ALL_STYLES: u8 = 0x3f;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Jump {
    Page(u32),
    Wr,
    Pr,
    Next,
    Group(u8),
    Rank(u32),
    Search(Name),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Catalog {
        channel: Option<u16>,
        tiers: u16,
        query: Name,
        page: u32,
    },
    Records {
        map: Text,
        board: Selector,
        jump: Jump,
    },
    SpecRecord {
        generation: u32,
        row_index: u8,
        paused: bool,
    },
    ToggleGhostRecord {
        generation: u32,
        row_index: u8,
    },
    Leave,
    Solo(Text),
    Status,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub serial: u32,
    pub ask: Ask,
}

/// One outstanding reliable value is enough for a search box, but replacing
/// a click with another click would lose a toggle. Keep at most eight
/// requests (a camera, six comparisons and the next page) on either end.
#[derive(Default)]
pub struct Queue(std::collections::VecDeque<Request>);

impl Queue {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn leaving(&self) -> bool {
        self.0.front().is_some_and(|r| r.ask == Ask::Leave)
    }

    pub fn push(&mut self, r: Request) -> anyhow::Result<()> {
        use Ask::*;
        anyhow::ensure!(r.valid(), "Invalid browse request");
        // Leaving retires the page and its queued record actions on both
        // ends. It must still be possible when all eight slots are full.
        if r.ask == Leave {
            self.0.clear();
        }
        if let Some(last) = self.0.back_mut() {
            if r.ask == Status {
                return Ok(());
            }
            if last.ask == Status
                || (matches!(last.ask, Catalog { .. } | Records { .. })
                    && matches!(r.ask, Catalog { .. } | Records { .. }))
            {
                *last = r;
                return Ok(());
            }
        }
        anyhow::ensure!(self.0.len() < 8, "Waiting for earlier selections");
        self.0.push_back(r);
        Ok(())
    }

    pub fn take(&mut self, loading_replay: bool) -> Option<Request> {
        if loading_replay
            && matches!(
                self.0.front()?.ask,
                Ask::SpecRecord { .. } | Ask::ToggleGhostRecord { .. }
            )
        {
            return None;
        }
        self.0.pop_front()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Map {
    pub map: Text,
    pub tier: Option<u8>,
    /// An unreadable course must not masquerade as a linear map.
    pub unavailable: bool,
    pub stages: u16,
    pub bonuses: u16,
    pub pr_ns: Option<u64>,
    pub wr_ns: Option<u64>,
    pub running_channel: Option<u16>,
    pub eligible_in_current_channel: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    pub total: u32,
    pub page: u32,
    pub board_label: Name,
    pub rows: ArrayVec<Map, MAPS>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Provenance {
    #[default]
    Verified,
    Imported,
    Unknown,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub rank: u32,
    pub group: u8,
    pub player: Name,
    pub elapsed_ns: u64,
    pub diff_ns: u64,
    pub is_pr: bool,
    pub provenance: Provenance,
    pub record_token: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Records {
    pub generation: u32,
    pub map: Map,
    pub board: Selector,
    pub bonus_tracks: ArrayVec<u16, 64>,
    pub available_styles: u8,
    pub total: u32,
    pub pr_rank: Option<u32>,
    pub group_cutoffs: [u32; 6],
    pub page: u32,
    pub pages: u32,
    pub highlight_rank: Option<u32>,
    pub can_nominate: bool,
    pub rows: ArrayVec<Row, ROWS>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    Catalog(Box<Catalog>),
    Records(Box<Records>),
    Notice(Text),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub serial: u32,
    pub page: Page,
}

fn clean(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(char::is_control)
}
fn nonzero<T: Default + PartialEq>(v: T) -> Option<T> {
    (v != T::default()).then_some(v)
}
fn valid_selector(s: Selector) -> bool {
    s.stage == 0 || s.track == 0
}
impl Request {
    fn valid(&self) -> bool {
        use Ask::*;
        self.serial != 0
            && match self.ask {
                Catalog {
                    channel,
                    tiers,
                    query,
                    page,
                } => {
                    channel != Some(0)
                        && tiers & !ALL_TIERS == 0
                        && query.is_ascii()
                        && !query.chars().any(char::is_control)
                        && (1..=65536).contains(&page)
                }
                Records { map, board, jump } => {
                    valid_stem(&map)
                        && valid_selector(board)
                        && match jump {
                            Jump::Page(n) | Jump::Rank(n) => n > 0,
                            Jump::Search(s) => clean(s.trim()),
                            Jump::Group(g) => (1..=6).contains(&g),
                            _ => true,
                        }
                }
                SpecRecord { paused: false, .. } => false,
                SpecRecord {
                    generation,
                    row_index,
                    ..
                }
                | ToggleGhostRecord {
                    generation,
                    row_index,
                } => generation > 0 && usize::from(row_index) < ROWS,
                Leave | Status => true,
                Solo(map) => valid_stem(&map),
            }
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        use Ask::*;
        self.valid().then_some(())?;
        let mut b = Buffer::<512>::default();
        b.u8(VERSION)?;
        b.u32(self.serial)?;
        match self.ask {
            Catalog {
                channel,
                tiers,
                query,
                page,
            } => {
                b.u8(1)?;
                b.u16(channel.unwrap_or(0))?;
                b.u16(tiers)?;
                b.string(&query)?;
                b.u32(page)?;
            }
            Records { map, board, jump } => {
                b.u8(2)?;
                b.string(&map)?;
                board.write(&mut b)?;
                match jump {
                    Jump::Page(n) => {
                        b.u8(0)?;
                        b.u32(n)?;
                    }
                    Jump::Wr => b.u8(1)?,
                    Jump::Pr => b.u8(2)?,
                    Jump::Next => b.u8(3)?,
                    Jump::Group(g) => {
                        b.u8(4)?;
                        b.u8(g)?;
                    }
                    Jump::Rank(n) => {
                        b.u8(5)?;
                        b.u32(n)?;
                    }
                    Jump::Search(q) => {
                        b.u8(6)?;
                        b.string(&q)?;
                    }
                }
            }
            SpecRecord {
                generation,
                row_index,
                paused,
            } => {
                b.u8(3)?;
                b.u32(generation)?;
                b.u8(row_index)?;
                b.u8(paused as u8)?;
            }
            ToggleGhostRecord {
                generation,
                row_index,
            } => {
                b.u8(4)?;
                b.u32(generation)?;
                b.u8(row_index)?;
            }
            Leave => b.u8(5)?,
            Status => b.u8(7)?,
            Solo(map) => {
                b.u8(6)?;
                b.string(&map)?;
            }
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        use Ask::*;
        let mut r = Reader(bytes);
        if bytes.len() > 512 || r.u8()? != VERSION {
            return None;
        }
        let serial = r.u32()?;
        let ask = match r.u8()? {
            1 => Catalog {
                channel: nonzero(r.u16()?),
                tiers: r.u16()?,
                query: r.string()?,
                page: r.u32()?,
            },
            2 => Records {
                map: r.string()?,
                board: Selector::read(&mut r)?,
                jump: match r.u8()? {
                    0 => Jump::Page(r.u32()?),
                    1 => Jump::Wr,
                    2 => Jump::Pr,
                    3 => Jump::Next,
                    4 => Jump::Group(r.u8()?),
                    5 => Jump::Rank(r.u32()?),
                    6 => Jump::Search(r.string()?),
                    _ => return None,
                },
            },
            3 => SpecRecord {
                generation: r.u32()?,
                row_index: r.u8()?,
                paused: r.flag()?,
            },
            4 => ToggleGhostRecord {
                generation: r.u32()?,
                row_index: r.u8()?,
            },
            5 => Leave,
            6 => Solo(r.string()?),
            7 => Status,
            _ => return None,
        };
        let request = Self { serial, ask };
        (r.0.is_empty() && request.valid()).then_some(request)
    }
}
pub fn cutoffs(total: u32) -> [u32; 6] {
    [1, 5, 15, 30, 50, 100].map(|p| (u64::from(total) * p).div_ceil(100) as u32)
}
pub fn group(cutoffs: [u32; 6], rank: u32) -> u8 {
    1 + cutoffs.partition_point(|&c| c < rank) as u8
}
impl Map {
    fn valid(&self) -> bool {
        valid_stem(&self.map)
            && self.tier.is_none_or(|t| (1..=8).contains(&t))
            && self.running_channel != Some(0)
            && (!self.unavailable
                || (self.stages == 0 && self.bonuses == 0 && self.wr_ns.is_none()))
            && self.pr_ns != Some(0)
            && self.wr_ns != Some(0)
            && self
                .pr_ns
                .is_none_or(|p| self.wr_ns.is_some_and(|w| w <= p))
    }
    fn put(&self, b: &mut Buffer<8192>) -> Option<()> {
        b.string(&self.map)?;
        b.u8(self.tier.unwrap_or_default())?;
        b.u16(self.stages)?;
        b.u16(self.bonuses)?;
        b.u64(self.pr_ns.unwrap_or_default())?;
        b.u64(self.wr_ns.unwrap_or_default())?;
        b.u16(self.running_channel.unwrap_or_default())?;
        b.u8(self.eligible_in_current_channel as u8)?;
        b.u8(self.unavailable as u8)
    }
    fn get(r: &mut Reader<'_>) -> Option<Self> {
        Some(Self {
            map: r.string()?,
            tier: nonzero(r.u8()?),
            stages: r.u16()?,
            bonuses: r.u16()?,
            pr_ns: nonzero(r.u64()?),
            wr_ns: nonzero(r.u64()?),
            running_channel: nonzero(r.u16()?),
            eligible_in_current_channel: r.flag()?,
            unavailable: r.flag()?,
        })
    }
}
fn valid_page<const N: usize>(total: u32, page: u32, n: usize) -> bool {
    (1..=total.div_ceil(N as u32).max(1)).contains(&page)
        && n as u32 == (total - (page - 1) * N as u32).min(N as u32)
}
impl Records {
    fn valid(&self) -> bool {
        if self.generation == 0
            || !self.map.valid()
            || self.map.unavailable
            || !valid_selector(self.board)
            || self.board.stage > self.map.stages
            || self.board.track != 0 && !self.bonus_tracks.contains(&self.board.track)
            || usize::from(self.map.bonuses) != self.bonus_tracks.len()
            || self.bonus_tracks.contains(&0)
            || self.bonus_tracks.windows(2).any(|p| p[0] >= p[1])
            || self.available_styles & !ALL_STYLES != 0
            || self.available_styles & (1 << self.board.style.wire_id()) == 0
            || self.pages != self.total.div_ceil(ROWS as u32).max(1)
            || !valid_page::<ROWS>(self.total, self.page, self.rows.len())
            || self.group_cutoffs != cutoffs(self.total)
            || self.map.wr_ns.is_some() != (self.total != 0)
            || self.map.pr_ns.is_some() != self.pr_rank.is_some()
            || self.pr_rank.is_some_and(|n| !(1..=self.total).contains(&n))
            || self
                .highlight_rank
                .is_some_and(|n| !self.rows.iter().any(|r| r.rank == n))
            || self.can_nominate
                && (!self.map.eligible_in_current_channel || self.map.running_channel.is_some())
        {
            return false;
        }
        let mut last = 0;
        for (i, row) in self.rows.iter().enumerate() {
            if row.rank != (self.page - 1) * ROWS as u32 + i as u32 + 1
                || row.group != group(self.group_cutoffs, row.rank)
                || !clean(row.player.trim())
                || row.record_token == 0
                || row.elapsed_ns < last
                || self.rows[..i]
                    .iter()
                    .any(|r| r.record_token == row.record_token)
                || row.is_pr != (self.pr_rank == Some(row.rank))
                || row.is_pr && self.map.pr_ns != Some(row.elapsed_ns)
                || row.elapsed_ns.checked_sub(row.diff_ns) != self.map.wr_ns
                || row.rank == 1 && row.diff_ns != 0
            {
                return false;
            }
            last = row.elapsed_ns;
        }
        true
    }
}
impl Response {
    fn valid(&self) -> bool {
        self.serial > 0
            && match &self.page {
                Page::Catalog(p) => {
                    p.total <= 65536
                        && clean(&p.board_label)
                        && valid_page::<MAPS>(p.total, p.page, p.rows.len())
                        && p.rows.iter().all(Map::valid)
                }
                Page::Records(p) => p.valid(),
                Page::Notice(text) => clean(text),
            }
    }
    pub fn encode(&self) -> Option<Arc<[u8]>> {
        self.valid().then_some(())?;
        let mut b = Buffer::<8192>::default();
        b.u8(VERSION)?;
        b.u32(self.serial)?;
        match &self.page {
            Page::Notice(text) => {
                b.u8(0)?;
                b.string(text)?;
            }
            Page::Catalog(p) => {
                b.u8(1)?;
                b.u32(p.total)?;
                b.u32(p.page)?;
                b.string(&p.board_label)?;
                b.u8(p.rows.len() as u8)?;
                for row in &p.rows {
                    row.put(&mut b)?;
                }
            }
            Page::Records(p) => {
                b.u8(2)?;
                b.u32(p.generation)?;
                p.map.put(&mut b)?;
                p.board.write(&mut b)?;
                b.u8(p.bonus_tracks.len() as u8)?;
                for &t in &p.bonus_tracks {
                    b.u16(t)?;
                }
                b.u8(p.available_styles)?;
                b.u32(p.total)?;
                b.u32(p.pr_rank.unwrap_or(0))?;
                b.u32(p.page)?;
                b.u32(p.highlight_rank.unwrap_or(0))?;
                b.u8(p.can_nominate as u8)?;
                b.u8(p.rows.len() as u8)?;
                for row in &p.rows {
                    b.u32(row.rank)?;
                    b.string(&row.player)?;
                    b.u64(row.elapsed_ns)?;
                    b.u8(row.is_pr as u8)?;
                    b.u8(match row.provenance {
                        Provenance::Verified => 1,
                        Provenance::Imported => 2,
                        Provenance::Unknown => 3,
                    })?;
                    b.u64(row.record_token)?;
                }
            }
        }
        Some(b.0.as_slice().into())
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = Reader(bytes);
        if bytes.len() > 8192 || r.u8()? != VERSION {
            return None;
        }
        let serial = r.u32()?;
        let page = match r.u8()? {
            0 => Page::Notice(r.string()?),
            1 => {
                let mut p = Box::new(Catalog {
                    total: r.u32()?,
                    page: r.u32()?,
                    board_label: r.string()?,
                    ..Default::default()
                });
                for _ in 0..r.u8()? {
                    p.rows.try_push(Map::get(&mut r)?).ok()?;
                }
                Page::Catalog(p)
            }
            2 => {
                let generation = r.u32()?;
                let map = Map::get(&mut r)?;
                let board = Selector::read(&mut r)?;
                let mut bonus_tracks = ArrayVec::new();
                for _ in 0..r.u8()? {
                    bonus_tracks.try_push(r.u16()?).ok()?;
                }
                let available_styles = r.u8()?;
                let total = r.u32()?;
                let mut p = Box::new(Records {
                    generation,
                    map,
                    board,
                    bonus_tracks,
                    available_styles,
                    total,
                    pr_rank: nonzero(r.u32()?),
                    group_cutoffs: cutoffs(total),
                    page: r.u32()?,
                    pages: total.div_ceil(ROWS as u32).max(1),
                    highlight_rank: nonzero(r.u32()?),
                    can_nominate: r.flag()?,
                    rows: ArrayVec::new(),
                });
                for _ in 0..r.u8()? {
                    let rank = r.u32()?;
                    let player = r.string()?;
                    let elapsed_ns = r.u64()?;
                    p.rows
                        .try_push(Row {
                            rank,
                            group: group(p.group_cutoffs, rank),
                            player,
                            elapsed_ns,
                            diff_ns: elapsed_ns.checked_sub(map.wr_ns?)?,
                            is_pr: r.flag()?,
                            provenance: match r.u8()? {
                                1 => Provenance::Verified,
                                2 => Provenance::Imported,
                                3 => Provenance::Unknown,
                                _ => return None,
                            },
                            record_token: r.u64()?,
                        })
                        .ok()?;
                }
                Page::Records(p)
            }
            _ => return None,
        };
        let response = Self { serial, page };
        (r.0.is_empty() && response.valid()).then_some(response)
    }
}

pub(crate) const LOBBY_JOIN: &[u8] = b"LBY\x01";

/// Optional AEAD-protected presentation suffix on Key::Session. This never
/// becomes part of a resume ticket and confers no authority on re-entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Lobby,
    Channel(u16),
    Solo,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub is_vip: bool,
    pub place: Place,
}
impl Status {
    pub fn append(self, lease: &[u8]) -> Option<Arc<[u8]>> {
        let mut buf = Buffer::<512>::default();
        buf.bytes(lease)?;
        buf.bytes(b"HS")?;
        buf.u8(VERSION)?;
        buf.u8(4)?;
        buf.u8(self.is_vip as u8)?;
        let (kind, id) = match self.place {
            Place::Lobby => (0, 0),
            Place::Channel(id) if id != 0 => (1, id),
            Place::Solo if self.is_vip => (2, 0),
            _ => return None,
        };
        buf.u8(kind)?;
        buf.u16(id)?;
        Some(buf.0.as_slice().into())
    }
    pub(crate) fn split(bytes: &[u8]) -> Option<(&[u8], Option<Self>)> {
        // Fixed CRR2 prefix, optional claim, then the unmodified signature.
        let mut r = Reader(bytes);
        r.take(56)?;
        if r.flag()? {
            r.take(16)?;
            r.string::<64>()?;
            r.string::<32>()?;
        }
        r.take(64)?;
        let base = bytes.get(..bytes.len() - r.0.len())?;
        if r.0.is_empty() {
            return Some((base, None));
        }
        if r.take(2)? != b"HS" {
            return None;
        }
        let version = r.u8()?;
        let n = usize::from(r.u8()?);
        if r.0.len() != n {
            return None;
        }
        if version != VERSION {
            return Some((base, None));
        }
        if n != 4 {
            return None;
        }
        let is_vip = r.flag()?;
        let place = match (r.u8()?, r.u16()?) {
            (0, 0) => Place::Lobby,
            (1, id) if id > 0 => Place::Channel(id),
            (2, 0) if is_vip => Place::Solo,
            _ => return None,
        };
        Some((base, Some(Self { is_vip, place })))
    }
}
