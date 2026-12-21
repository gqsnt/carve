//! One board resolver for in-process, active Hub and inactive map reads.
//! A displayed rank is never an action argument. Only the serving session
//! retains the records that correspond to a particular page generation.
use super::*;
use arrayvec::ArrayVec;
use carve_db::{
    AccountId, Board, MapId, Provenance, RecordId,
    archive::MediaId,
    browse::{Entry, Reader, Summary},
};
use carve_net::{
    Name,
    browse::{self as wire, Ask, Jump, Page, ROWS, Records, Request, Response, Row},
    menu::Selector,
};
use carve_plugins::courses::Courses;
use carve_sim::{ContentIdentity, Mode};
use std::sync::atomic::{AtomicU32, Ordering};

pub(crate) fn generation() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        if n != 0 {
            return n;
        }
    }
}

/// Player-facing validation failures leave the read connection healthy.
/// All other errors stay private to the server.
#[derive(Debug)]
pub(crate) struct Miss(pub &'static str);
impl std::fmt::Display for Miss {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(self.0)
    }
}
impl std::error::Error for Miss {}

#[derive(Default)]
pub(crate) struct Authority {
    pub generation: u32,
    pub waiting: bool,
    pins: Option<Box<Pins>>,
    pending: Option<Box<Pins>>,
}

struct Pins {
    generation: u32,
    origin: Board,
    ids: ArrayVec<RecordId, ROWS>,
}

impl Authority {
    pub fn renew(&mut self) -> u32 {
        self.generation = generation();
        self.generation
    }
    /// Failed searches keep the current page on screen. Only a successful
    /// replacement may revoke its pins, including an inactive map or catalog.
    pub fn published(&mut self, page: &Page) {
        if !matches!(page, Page::Notice(_)) {
            self.pins = self
                .pending
                .take()
                .filter(|p| matches!(page, Page::Records(r) if p.generation == r.generation));
        }
    }
    fn resolve(&self, generation: u32, index: u8, origin: Board) -> Result<RecordId> {
        self.pins
            .as_ref()
            .filter(|p| p.generation == generation && p.origin == origin)
            .and_then(|p| p.ids.get(usize::from(index)))
            .copied()
            .context("Records changed. Refresh this page")
    }
}

fn position(jump: Jump, s: Summary) -> (u32, Option<u32>) {
    let pages = s.total.div_ceil(ROWS as u32).max(1);
    let highlight = match jump {
        Jump::Wr => Some(1),
        Jump::Pr => s.pr_rank,
        Jump::Next => s.pr_rank.map(|n| n.saturating_sub(1)),
        Jump::Group(g) => wire::cutoffs(s.total)
            .get(usize::from(g.wrapping_sub(1)))
            .copied(),
        Jump::Rank(n) => Some(n),
        Jump::Search(_) => s.found,
        Jump::Page(n) => return (n.clamp(1, pages), None),
    }
    .filter(|n| (1..=s.total).contains(n));
    (highlight.unwrap_or(1).div_ceil(ROWS as u32), highlight)
}
fn query(jump: &Jump) -> Option<&str> {
    if let Jump::Search(name) = jump {
        Some(name.trim())
    } else {
        None
    }
}

pub(crate) struct Course<'a> {
    pub name: &'a str,
    pub courses: &'a Courses,
    pub map: MapId,
    pub tier: Option<u8>,
    pub content: ContentIdentity,
    pub physics: Physics,
    pub mode: Mode,
}

pub(crate) struct Selection {
    pub viewer: AccountId,
    pub generation: u32,
    pub selector: Selector,
    pub jump: Jump,
    pub styles: u8,
}

pub(crate) struct Window {
    pub records: Box<Records>,
    ids: ArrayVec<RecordId, ROWS>,
}

impl Course<'_> {
    pub(crate) fn board(&self, s: Selector) -> Result<Board> {
        let Selector {
            track,
            stage,
            style,
        } = s;
        ensure!(track == 0 || stage == 0, Miss("Invalid course selector"));
        let course = self.courses.track(track).context(Miss("Unknown track"))?;
        if stage != 0 {
            ensure!(
                course.stages > 0 && stage <= course.stages.saturating_add(1),
                Miss("Unknown stage")
            );
            course.stage_spawn(stage, 0)?;
        }
        Ok(Board {
            map: self.map,
            content: self.content,
            sim_version: self.physics.sim_version(),
            track,
            stage,
            style,
            rules: course.board_rules(self.mode, stage, style),
        })
    }

    pub(crate) fn header(&self) -> Result<wire::Map> {
        let stages = self.courses.track(0).context("Missing main course")?.stages;
        Ok(wire::Map {
            map: Text::from(self.name).ok().context("Invalid map name")?,
            tier: self.tier,
            stages: if stages == 0 {
                0
            } else {
                stages.saturating_add(1)
            },
            bonuses: u16::try_from(self.courses.tracks.len().saturating_sub(1))?,
            ..Default::default()
        })
    }

    fn window(&self, pick: Selection, info: Summary, rows: Vec<Entry>) -> Result<Window> {
        let Selection {
            selector,
            jump,
            styles,
            generation,
            ..
        } = pick;
        ensure!(
            styles & (1 << selector.style.wire_id()) != 0,
            Miss("Style unavailable on this Hub")
        );
        let (page, highlight_rank) = position(jump, info);
        if matches!(jump, Jump::Search(_)) && info.found.is_none() {
            anyhow::bail!(Miss("No matching player"))
        }
        if matches!(jump, Jump::Rank(_)) && highlight_rank.is_none() {
            anyhow::bail!(Miss("Rank outside this board"))
        }
        let mut records = Box::new(Records {
            generation,
            board: selector,
            map: wire::Map {
                wr_ns: info.wr_ns,
                pr_ns: info.pr_ns,
                ..self.header()?
            },
            available_styles: styles,
            total: info.total,
            pr_rank: info.pr_rank,
            group_cutoffs: wire::cutoffs(info.total),
            pages: info.total.div_ceil(ROWS as u32).max(1),
            page,
            highlight_rank,
            ..Default::default()
        });
        for track in self
            .courses
            .tracks
            .iter()
            .map(|t| t.track)
            .filter(|&t| t > 0)
        {
            records
                .bonus_tracks
                .try_push(track)
                .ok()
                .context("Too many bonus tracks")?;
        }
        let mut ids = ArrayVec::new();
        for entry in rows {
            let rank = (page - 1) * ROWS as u32 + ids.len() as u32 + 1;
            let provenance = match entry.provenance {
                Provenance::VerifiedCarve => wire::Provenance::Verified,
                Provenance::LegacyImported => wire::Provenance::Imported,
                Provenance::UnknownLegacy => wire::Provenance::Unknown,
            };
            let row = Row {
                rank,
                group: wire::group(records.group_cutoffs, rank),
                player: Name::from(&entry.player)
                    .ok()
                    .context("Invalid runner name")?,
                elapsed_ns: entry.elapsed_ns,
                diff_ns: entry
                    .elapsed_ns
                    .checked_sub(info.wr_ns.context("Missing WR")?)
                    .context("Invalid time")?,
                is_pr: info.pr_rank == Some(rank),
                provenance,
                record_token: token(entry.id),
            };
            records
                .rows
                .try_push(row)
                .ok()
                .context("Too many records")?;
            ids.push(entry.id);
        }
        Ok(Window { records, ids })
    }

    pub fn inactive(&self, reader: &mut Reader, pick: Selection) -> Result<Box<Records>> {
        let b = self.board(pick.selector)?;
        let (info, rows) =
            reader.records(b, pick.viewer, query(&pick.jump), ROWS as u8, |info| {
                (position(pick.jump, info).0 - 1) * ROWS as u32
            })?;
        Ok(self.window(pick, info, rows)?.records)
    }
}

/// Display correlation only. No request accepts this token.
pub(crate) fn token(id: RecordId) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    id.hash(&mut hash);
    hash.finish().max(1)
}

impl World {
    fn course(&self) -> Course<'_> {
        Course {
            name: &self.arena.name,
            courses: self.host.courses(),
            map: self.host.map_id(),
            content: self.arena.map.collision.content,
            tier: self.host.map_tier(),
            physics: self.host.physics(),
            mode: self.host.setup().mode,
        }
    }

    pub(crate) fn overview(&self, viewer: AccountId) -> Result<wire::Map> {
        let course = self.course();
        let board = course.board(Selector::default())?;
        let (wr_ns, pr_ns) = self.host.boards().stage_times(board, viewer)?;
        Ok(wire::Map {
            wr_ns,
            pr_ns,
            ..course.header()?
        })
    }

    pub(crate) fn active_records(&self, pick: Selection) -> Result<Window> {
        let course = self.course();
        let b = course.board(pick.selector)?;
        let db = self.host.boards();
        let rank = db.rank(b, pick.viewer)?;
        let found = query(&pick.jump)
            .map(|name| db.player_rank(b, name))
            .transpose()?
            .flatten();
        let info = Summary {
            total: rank.total.try_into()?,
            wr_ns: db.best(b, None)?.map(|r| r.run.elapsed_ns),
            pr_ns: rank.personal.as_ref().map(|(_, r)| r.run.elapsed_ns),
            pr_rank: rank.personal.map(|(i, _)| u32::try_from(i)).transpose()?,
            found: found.map(u32::try_from).transpose()?,
        };
        let start = (position(pick.jump, info).0 - 1) as usize * ROWS;
        course.window(
            pick,
            info,
            db.top(b, start, ROWS)?
                .into_iter()
                .map(Entry::from)
                .collect(),
        )
    }

    /// Resolve only a pinned row, the owner's published finish or the
    /// current replay. Never turn display tokens or reports into links.
    pub(super) fn share_record(&mut self, id: usize, args: &str) -> Result<()> {
        let s = self.session_mut(id).context("Disconnected")?;
        let (source, key) = args.split_once(' ').context("Missing replay reference")?;
        let record = match source {
            "finish" => s.runner.completion_record(key.parse()?),
            "watch" => {
                let epoch: u32 = key.parse()?;
                s.runner
                    .watched_replay()
                    .filter(|_| !s.reviewing && s.runner.view_epoch == epoch)
                    .map(|b| b.record.id)
            }
            _ => Some(
                s.browse
                    .resolve(source.parse()?, key.parse()?, s.runner.board())?,
            ),
        }
        .filter(|id| id.0 > 0)
        .context("Replay unavailable for sharing")?;
        s.notice(format_args!("Record link {args} #{}", record.0));
        Ok(())
    }

    pub(crate) fn record_action(&mut self, id: usize, ask: Ask) -> Result<()> {
        use watch::Playback;
        let (generation, index, mode) = match ask {
            Ask::SpecRecord {
                generation,
                row_index,
                paused: true,
            } => (generation, row_index, Playback::Paused),
            Ask::ToggleGhostRecord {
                generation,
                row_index,
            } => (generation, row_index, Playback::Race),
            _ => anyhow::bail!("Invalid record action"),
        };
        let s = self.session_mut(id).context("Disconnected")?;
        let record = s.browse.resolve(generation, index, s.runner.board())?;
        if matches!(mode, Playback::Race) && s.runner.remove_comparison(record) {
            return Ok(());
        }
        self.prepare_playback(id, MediaId::Record(record), mode)
    }

    /// The local UI uses exactly the network selectors and pinned actions.
    pub fn browse(&mut self, id: usize, request: Request) -> Result<Option<Response>> {
        let Ask::Records { map, board, jump } = request.ask else {
            self.record_action(id, request.ask)?;
            return Ok(None);
        };
        ensure!(
            map.as_str() == self.arena.name,
            "Select this map locally first"
        );
        let s = self.session_mut(id).context("Disconnected")?;
        let pick = Selection {
            viewer: s.runner.id,
            generation: s.browse.renew(),
            selector: board,
            jump,
            styles: wire::ALL_STYLES,
        };
        let window = self.active_records(pick)?;
        let session = self.session_mut(id).context("Disconnected")?;
        let page = Page::Records(session.pin(window));
        session.browse.published(&page);
        Ok(Some(Response {
            serial: request.serial,
            page,
        }))
    }
}
impl Session {
    pub(crate) fn pin(&mut self, window: Window) -> Box<Records> {
        self.browse.pending = Some(Box::new(Pins {
            generation: window.records.generation,
            origin: self.runner.board(),
            ids: window.ids,
        }));
        window.records
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jumps_cover_full_last_partial_and_empty_pages() {
        let s = Summary {
            total: 5001,
            pr_rank: Some(4021),
            found: Some(5001),
            ..Default::default()
        };
        for (jump, rank) in [
            (Jump::Wr, 1u32),
            (Jump::Pr, 4021),
            (Jump::Next, 4020),
            (Jump::Rank(301), 301),
            (Jump::Search(Name::new()), 5001),
        ] {
            assert_eq!(position(jump, s), (rank.div_ceil(10), Some(rank)));
        }
        for (i, n) in [51u32, 251, 751, 1501, 2501, 5001].into_iter().enumerate() {
            assert_eq!(
                position(Jump::Group(i as u8 + 1), s),
                (n.div_ceil(10), Some(n))
            );
        }
        assert_eq!(position(Jump::Page(u32::MAX), s), (501, None));
        for j in [
            Jump::Wr,
            Jump::Pr,
            Jump::Next,
            Jump::Rank(1),
            Jump::Group(1),
        ] {
            assert_eq!(position(j, Summary::default()), (1, None));
        }
    }
}
