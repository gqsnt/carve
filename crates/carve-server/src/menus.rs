//! Action authority for structured CRV19 sheets. Only the server keeps
//! record ids and the authorizing attempt.
use super::*;
use carve_db::{Board, MapRow, RecordId, archive::MediaId};
use carve_net::{
    Name, Text,
    menu::{Ask, Choice, Kind, ROWS, Row, Selector, Sheet, Table, fuzzy},
};
use carve_plugins::{Command, command::Action};
use carve_sim::Style;
const STYLES: [Style; 2] = [Style::Normal, Style::Scroll];
use std::fmt::Write;

/// The immutable channel pool may be narrower than the database catalog.
/// Build it and reserve fuzzy-search scratch on the loader, once per world.
/// Page turns only touch the five visible rows unless a search is active.
pub(super) struct MapIndex {
    pool: Arc<[MapRow]>,
    matches: Vec<(usize, usize)>,
}
impl MapIndex {
    pub(super) fn new(host: &Host) -> Result<Self> {
        let catalog = host.boards().catalog_index()?;
        let pool = &host.setup().rotation;
        ensure!(pool.len() <= 65_536, "excessive channel pool");
        let mut names: Vec<_> = pool.iter().filter(|n| carve_net::valid_stem(n)).collect();
        names.sort_by_cached_key(|n| n.to_ascii_lowercase());
        let pool = if catalog.len() == names.len()
            && catalog.iter().zip(&names).all(|(r, n)| &r.name == *n)
        {
            catalog
        } else {
            names
                .into_iter()
                .map(|name| MapRow::new(name.clone(), None, None))
                .collect::<Result<Vec<_>>>()?
                .into()
        };
        Ok(Self {
            matches: Vec::with_capacity(pool.len()),
            pool,
        })
    }
    fn search(&mut self, query: &str) -> usize {
        if query.is_empty() {
            return self.pool.len();
        }
        self.matches.clear();
        for (i, row) in self.pool.iter().enumerate() {
            if let Some(score) = fuzzy(query, &row.folded) {
                self.matches.push((score, i));
            }
        }
        self.matches.sort_unstable();
        self.matches.len()
    }
    fn row<'a>(&'a self, at: usize, filtered: bool, catalog: &'a Arc<[MapRow]>) -> &'a MapRow {
        let i = if filtered { self.matches[at].1 } else { at };
        let row = &self.pool[i];
        if Arc::ptr_eq(&self.pool, catalog) {
            return row;
        }
        // Follow current tier and map ID after a catalog replacement.
        catalog
            .binary_search_by(|m| {
                m.folded
                    .cmp(&row.folded)
                    .then_with(|| m.name.cmp(&row.name))
            })
            .map_or(row, |j| &catalog[j])
    }
}

pub(super) struct Open {
    sheet: Sheet,
    origin: Board,
    attempt: u64,
    records: arrayvec::ArrayVec<RecordId, ROWS>,
    query: Text,
}
fn selector(board: Board) -> Selector {
    Selector {
        track: board.track,
        stage: board.stage,
        style: board.style,
    }
}
impl Session {
    pub fn sheet(&self) -> Option<&Sheet> {
        self.open.as_ref().map(|m| &m.sheet)
    }
    fn table(&self, kind: Kind, page: u16, query: Text) -> Open {
        let origin = self.runner.board();
        let table = Table {
            generation: self.menu_epoch.wrapping_add(1).max(1),
            kind,
            page,
            pages: 1,
            rows: Default::default(),
        };
        Open {
            sheet: Sheet::new(table, selector(origin)),
            origin,
            attempt: self.runner.attempt(),
            records: Default::default(),
            query,
        }
    }
    fn publish(&mut self, open: Open) {
        self.menu_epoch = open.sheet.generation;
        self.open = Some(open);
    }
    pub(super) fn dismiss(&mut self) {
        if self.open.take().is_some() {
            self.menu_epoch = self.menu_epoch.wrapping_add(1).max(1);
        }
    }
}

impl Server {
    pub(super) fn open_sheet(
        &mut self,
        id: usize,
        kind: Kind,
        page: u16,
        display: Option<Selector>,
        query: Text,
    ) -> Result<()> {
        let session = self
            .slots
            .get(id)
            .and_then(Option::as_deref)
            .context("not connected")?;
        let mut open = session.table(kind, page, query);
        let board = open.origin;
        let viewer = session.runner.id;
        let offset = usize::from(page.saturating_sub(1)) * ROWS;
        let sheet = &mut open.sheet;
        let rows = &mut sheet.table.rows;
        let total = match kind {
            Kind::Records => {
                let selected = display.unwrap_or(sheet.board);
                let courses = self.host.courses();
                let course = courses.track(selected.track).context("unknown track")?;
                course.stage_spawn(selected.stage, 0)?;
                // The selector walks Main, its stages, then each bonus. A
                // bonus can have a different stage count from the main route.
                let stages = courses.track(0).map_or(0, |main| main.stages);
                sheet.stages = if stages == 0 {
                    0
                } else {
                    stages.saturating_add(1)
                };
                for t in courses
                    .tracks
                    .iter()
                    .filter(|t| t.track != 0)
                    .take(sheet.bonuses.capacity())
                {
                    sheet.bonuses.push(t.track);
                }
                sheet.board = selected;
                let Selector {
                    track,
                    stage,
                    style,
                } = selected;
                let board = Board {
                    track,
                    stage,
                    style,
                    rules: course.board_rules(self.host.setup().mode, stage, style),
                    ..board
                };
                let db = self.host.boards();
                let total = db.rank(board, viewer)?.total;
                for record in db.top(board, offset, ROWS)? {
                    let mut detail = Name::new();
                    write!(
                        &mut detail,
                        "{}{}",
                        carve_plugins::Time(record.run.elapsed_ns),
                        record.provenance.badge()
                    )?;
                    rows.push(Row {
                        label: Name::from(&record.name)
                            .ok()
                            .context("invalid record label")?,
                        detail,
                    });
                    open.records.push(record.id);
                }
                total
            }
            Kind::Maps => {
                let db = self.host.boards();
                let catalog = db.catalog_index()?;
                let count = self.map_index.search(&query);
                for at in offset..count.min(offset + ROWS) {
                    let row = self.map_index.row(at, !query.is_empty(), &catalog);
                    let name = &row.name;
                    let done = row
                        .id
                        .map(|id| db.completed(id, viewer, board.style))
                        .transpose()?
                        .unwrap_or(false);
                    let mut detail = Name::new();
                    if let Some(t) = row.tier {
                        write!(&mut detail, "T{t}  ")?;
                    }
                    detail.push_str(if name == &self.arena.name {
                        "Current"
                    } else if done {
                        "Complete"
                    } else {
                        "Unfinished"
                    });
                    let mut label = Name::new();
                    for c in name.chars() {
                        if label.try_push(c).is_err() {
                            break;
                        }
                    }
                    rows.push(Row { label, detail });
                    sheet
                        .maps
                        .push(Text::from(name).ok().context("invalid map")?);
                }
                count
            }
            Kind::Saves => {
                let saves = session.runner.saves();
                let total = saves.len();
                for (i, save) in saves.enumerate().skip(offset).take(ROWS) {
                    let mut label = Name::new();
                    let mut detail = Name::new();
                    write!(&mut label, "{:02}     Stage {}", i + 1, save.stage)?;
                    write!(
                        &mut detail,
                        "{} u/s     {}",
                        save.speed,
                        carve_plugins::Time(save.elapsed_ns)
                    )?;
                    rows.push(Row { label, detail });
                }
                total
            }
            Kind::Styles => {
                for style in STYLES.into_iter().skip(offset).take(ROWS) {
                    let detail = if style == board.style { "Active" } else { "" };
                    rows.push(Row {
                        label: style.label().try_into()?,
                        detail: detail.try_into()?,
                    });
                }
                STYLES.len()
            }
        };
        let pages = u16::try_from(total.div_ceil(ROWS).max(1)).unwrap_or(u16::MAX);
        ensure!((1..=pages).contains(&page), "page unavailable");
        sheet.table.pages = pages;
        self.session_mut(id).context("not connected")?.publish(open);
        Ok(())
    }

    pub fn ask(&mut self, id: usize, ask: Ask) -> Result<()> {
        let s = self.session_mut(id).context("not connected")?;
        let open = s.open.as_ref().context("sheet closed")?;
        let m = &open.sheet;
        ensure!(
            m.accepts(ask) && open.origin == s.runner.board(),
            "stale or invalid sheet action"
        );
        if matches!(
            ask.choice,
            Choice::Pick(_) | Choice::Watch(_) | Choice::Alternate
        ) {
            ensure!(open.attempt == s.runner.attempt(), "attempt changed");
        }
        let (page, kind, board, query) = (m.page, m.kind, m.board, open.query);
        match ask.choice {
            Choice::Close => {
                s.dismiss();
                Ok(())
            }
            Choice::Previous | Choice::Next => {
                let next = if ask.choice == Choice::Next {
                    page + 1
                } else {
                    page - 1
                };
                self.open_sheet(id, kind, next, Some(board), query)
            }
            Choice::Board(next) => self.open_sheet(id, kind, 1, Some(next), query),
            Choice::Watch(i) => {
                let record = *open.records.get(usize::from(i)).context("missing record")?;
                s.dismiss();
                self.archive(id, MediaId::Record(record))
            }
            Choice::Alternate => {
                s.dismiss();
                match kind {
                    Kind::Records => self.execute(id, Command::new(Action::PersonalBest, "")),
                    Kind::Styles => {
                        self.execute(id, Command::new(Action::SetStyle(Style::Normal), ""))
                    }
                    Kind::Maps => self.execute(id, Command::new(Action::MapInfo, "")),
                    _ => Ok(()),
                }
            }
            Choice::Pick(i) => {
                let row = m.rows.get(usize::from(i)).copied().context("missing row")?;
                let number = usize::from(page - 1) * ROWS + usize::from(i);
                let map = m.maps.get(usize::from(i)).copied();
                s.dismiss();
                match kind {
                    Kind::Styles => {
                        let style = STYLES.get(number).context("missing style")?;
                        self.execute(id, Command::new(Action::SetStyle(*style), ""))
                    }
                    Kind::Saves => {
                        self.execute(id, Command::new(Action::TeleportTo(number + 1), ""))
                    }
                    Kind::Maps => {
                        let name = map.context("missing map")?;
                        if name.as_str() == self.arena.name {
                            self.execute(id, Command::new(Action::MapInfo, ""))
                        } else if self.host.setup().features.mapvote {
                            self.execute(id, Command::new(Action::Nominate, &name))
                        } else {
                            self.session_mut(id)
                                .context("not connected")?
                                .notice(format_args!("Map  •  {name}"));
                            Ok(())
                        }
                    }
                    Kind::Records => {
                        s.notice(format_args!(
                            "#{}  •  {}  •  {}",
                            number + 1,
                            row.label,
                            row.detail
                        ));
                        Ok(())
                    }
                }
            }
        }
    }
}
