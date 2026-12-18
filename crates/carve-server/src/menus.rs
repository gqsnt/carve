//! Action authority for structured CRV18 sheets. Only the server keeps
//! record ids, extension handles and the authorizing attempt.
use super::*;
use carve_db::{Board, RecordId, archive::MediaId};
use carve_net::{
    Name, Text,
    menu::{Ask, Choice, Kind, Menu, ROWS, Row, Selection, Selector, Sheet, fuzzy},
};
use carve_sim::Style;
use std::fmt::Write;

pub(super) struct Open {
    sheet: Sheet,
    origin: Board,
    attempt: u64,
    extension: Option<usize>,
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
    pub fn menu(&self) -> Option<&Menu> {
        self.sheet().map(|s| &s.table)
    }
    fn table(&self, kind: Kind, page: u16, query: Text) -> Box<Open> {
        let origin = self.runner.board();
        let table = Menu {
            generation: self.menu_epoch.wrapping_add(1).max(1),
            kind,
            page,
            pages: 1,
            rows: Default::default(),
        };
        Box::new(Open {
            sheet: Sheet::new(table, selector(origin)),
            origin,
            attempt: self.runner.attempt(),
            extension: None,
            records: Default::default(),
            query,
        })
    }
    fn publish(&mut self, open: Box<Open>) {
        self.menu_epoch = open.sheet.generation;
        self.open = Some(open);
    }
    pub(super) fn extension_menu(
        &mut self,
        plugin: usize,
        labels: [carve_ext_abi::Caption; ROWS],
    ) -> Result<()> {
        let mut open = self.table(Kind::Extension, 1, Text::new());
        open.extension = Some(plugin);
        for label in labels.iter().filter(|l| !l.is_empty()) {
            open.sheet.table.rows.push(Row {
                label: Name::from(label.as_str()).ok().context("extension label")?,
                detail: Name::new(),
            });
        }
        self.publish(open);
        Ok(())
    }
    pub(super) fn dismiss(&mut self) {
        if self.open.take().is_some() {
            self.menu_epoch = self.menu_epoch.wrapping_add(1).max(1);
        }
    }
}

impl Server {
    pub(super) fn menu_command(&mut self, id: usize, cmd: &str) -> Result<bool> {
        let word = cmd.trim().trim_start_matches(['!', '/']);
        let word = word.strip_prefix("sm_").unwrap_or(word);
        let (op, query) = word.split_once(' ').unwrap_or((word, ""));
        let features = &self.host.setup().features;
        let mut op = Text::from(op).ok().context("command too long")?;
        op.make_ascii_lowercase();
        let kind = match op.as_str() {
            "style" | "styles" if query.is_empty() => Kind::Styles,
            "wr" | "top" | "maptop" if features.zones && query.is_empty() => Kind::Records,
            "maps" | "maplist" => Kind::Maps,
            "roommaps" if self.room_maps.is_some() => Kind::RoomMaps,
            "unfinished" => Kind::Unfinished,
            "mapsleft" => {
                // Preserve both the classic count and prefix command.
                let s = self
                    .slots
                    .get_mut(id)
                    .and_then(Option::as_mut)
                    .context("not connected")?;
                self.host.command(&self.arena.map, &mut s.runner, cmd)?;
                Kind::Unfinished
            }
            "ssj" if features.ssj && query.is_empty() => Kind::Ssj,
            "saves" if features.practice && query.is_empty() => Kind::Saves,
            _ => return Ok(false),
        };
        let query = Text::from(query.trim()).ok().context("search too long")?;
        self.open_sheet(id, kind, 1, None, query)?;
        Ok(true)
    }

    fn open_sheet(
        &mut self,
        id: usize,
        kind: Kind,
        page: u16,
        display: Option<Selector>,
        query: Text,
    ) -> Result<()> {
        let session = self.session(id).context("not connected")?;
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
                let db = self.host.storage();
                let total = db.rank(board, viewer)?.total;
                for record in db.top(board, offset, ROWS)? {
                    let mut detail = Name::new();
                    write!(
                        &mut detail,
                        "{}",
                        carve_plugins::Time(record.run.elapsed_ns)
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
            Kind::Maps | Kind::RoomMaps | Kind::Unfinished => {
                let names = if kind == Kind::RoomMaps {
                    self.room_maps.clone().context("no room catalog")?
                } else {
                    self.host.setup().rotation.clone()
                };
                let mut progress = std::collections::BTreeMap::new();
                self.host.storage().map_progress(
                    viewer,
                    board.style,
                    &mut |name, tier, done| {
                        progress.insert(name.to_owned(), (tier, done));
                    },
                )?;
                let mut matches = Vec::new();
                for name in names.iter().filter(|s| carve_net::valid_stem(s)) {
                    let Some(score) = fuzzy(&query, name) else {
                        continue;
                    };
                    let (tier, done) = progress.get(name).copied().unwrap_or_default();
                    if kind == Kind::Unfinished && done {
                        continue;
                    }
                    matches.push((score, name, tier, done));
                }
                if kind == Kind::Unfinished {
                    matches.sort_unstable_by_key(|(score, name, tier, _)| {
                        (tier.unwrap_or(9), *score, *name)
                    });
                } else if !query.is_empty() {
                    matches.sort_unstable_by_key(|(score, name, _, _)| (*score, *name));
                }
                for &(_, name, tier, done) in matches.iter().skip(offset).take(ROWS) {
                    let mut detail = Name::new();
                    if let Some(t) = tier {
                        write!(&mut detail, "T{t}  ")?;
                    }
                    detail.push_str(if name == &self.arena.name {
                        "Current"
                    } else if done {
                        "Complete"
                    } else if kind == Kind::RoomMaps {
                        "Certified"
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
                matches.len()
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
            Kind::Ssj => {
                for (title, hint) in [
                    ("Every jump", "All"),
                    ("First six, then every sixth", "Default"),
                    ("Hide SSJ", "Off"),
                ] {
                    rows.push(Row {
                        label: title.try_into()?,
                        detail: hint.try_into()?,
                    });
                }
                rows.len()
            }
            Kind::Styles => {
                for style in Style::ALL.into_iter().skip(offset).take(ROWS) {
                    let detail = if style == board.style { "Active" } else { "" };
                    rows.push(Row {
                        label: style.label().try_into()?,
                        detail: detail.try_into()?,
                    });
                }
                Style::ALL.len()
            }
            Kind::Extension => anyhow::bail!("extension opens its own sheet"),
        };
        let pages = u16::try_from(total.div_ceil(ROWS).max(1)).unwrap_or(u16::MAX);
        ensure!((1..=pages).contains(&page), "page unavailable");
        sheet.table.pages = pages;
        self.session_mut(id).context("not connected")?.publish(open);
        Ok(())
    }

    /// Earlier in-process extension hosts can still submit a selection.
    pub fn select(&mut self, id: usize, selection: Selection) -> Result<()> {
        self.ask(id, selection.try_into().map_err(anyhow::Error::msg)?)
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
            Choice::Pick(_) | Choice::Watch(_) | Choice::Race(_) | Choice::Alternate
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
            Choice::Watch(i) | Choice::Race(i) => {
                let record = *open.records.get(usize::from(i)).context("missing record")?;
                let race = matches!(ask.choice, Choice::Race(_));
                ensure!(
                    !race || board == selector(open.origin),
                    "select this track and style before racing"
                );
                s.dismiss();
                self.load_record(id, MediaId::Record(record), race)
            }
            Choice::Alternate => {
                s.dismiss();
                match kind {
                    Kind::Records => self.command(id, "!pr"),
                    Kind::Ssj => self.command(id, "!ssj 6"),
                    Kind::Styles => self.command(id, "!style normal"),
                    Kind::Maps | Kind::Unfinished => self.command(id, "!mapinfo"),
                    _ => Ok(()),
                }
            }
            Choice::Pick(i) => {
                let row = m.rows.get(usize::from(i)).copied().context("missing row")?;
                let number = usize::from(page - 1) * ROWS + usize::from(i);
                let extension = open.extension;
                let map = m.maps.get(usize::from(i)).copied();
                s.dismiss();
                match kind {
                    Kind::Extension => {
                        self.event_choice(id, extension.context("missing extension")?, i)
                    }
                    Kind::Ssj => self.command(
                        id,
                        match i {
                            0 => "!ssj all",
                            2 => "!ssj off",
                            _ => "!ssj 6",
                        },
                    ),
                    Kind::Styles => {
                        let style = Style::ALL.get(number).context("missing style")?;
                        self.command(id, &format!("!style {}", style.label()))
                    }
                    Kind::Saves => self.command(id, &format!("!tele {}", number + 1)),
                    Kind::Maps | Kind::Unfinished => {
                        let name = map.context("missing map")?;
                        if name.as_str() == self.arena.name {
                            self.command(id, "!mapinfo")
                        } else if self.host.setup().features.mapvote {
                            self.command(id, &format!("!nominate {name}"))
                        } else {
                            self.session_mut(id)
                                .context("not connected")?
                                .runner
                                .notice(format_args!("Map  •  {name}"));
                            Ok(())
                        }
                    }
                    Kind::RoomMaps => Ok(()),
                    Kind::Records => {
                        s.runner.notice(format_args!(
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
