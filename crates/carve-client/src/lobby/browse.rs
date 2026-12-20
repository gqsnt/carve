//! Navigation and selection belong to the client. The authority supplies
//! the board, ranks, pages and immutable record handles.
use super::*;
use carve_net::{
    Name,
    browse::{Ask, Catalog, Jump, Page as Reply, Records, Request},
    menu::Selector,
    world::flags,
};
use carve_sim::Style;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowseAction {
    Channel(Option<u16>),
    Next(bool),
    Map(usize),
    Result(usize),
    Back,
    Jump(Jump),
    Find,
    Course {
        track: u16,
        stage: u16,
    },
    Style(Style),
    Cycle {
        style: bool,
        forward: bool,
    },
    Record {
        generation: u32,
        index: u8,
        spec: bool,
    },
    Nominate,
    Room,
    Leave,
}

#[derive(Default)]
pub struct Browse {
    pub catalog: Option<Box<Catalog>>,
    pub records: Option<Box<Records>>,
    pub matches: Option<Box<Catalog>>,
    pub channel: Option<u16>,
    pub tiers: u16,
    pub target: Option<Text>,
    pub jump: Text,
    pub direct: bool,
    watch: Option<(u32, Instant)>,
    pub pending: bool,
    pub saved_query: Text,
    next_serial: u32,
    read_serial: Option<u32>,
    // Bounded by the number of queued actions. A notice for a failed
    // click is independent of the selected page and later clicks.
    actions: arrayvec::ArrayVec<(u32, bool), 8>,
    queued: Option<Ask>,
    search: Option<Name>,
    sent: Option<Instant>,
}

impl Browse {
    /// Leave changes the seat, but keeps the reliable channel alive.
    pub fn leave(&mut self) {
        *self = Self {
            next_serial: self.next_serial,
            ..Self::default()
        };
    }

    pub fn request(&mut self, ask: Ask) -> Request {
        // Zero is invalid. The maximum is reserved for unsolicited notices.
        self.next_serial = if self.next_serial >= u32::MAX - 1 {
            1
        } else {
            self.next_serial + 1
        };
        let serial = self.next_serial;
        if matches!(ask, Ask::Catalog { .. } | Ask::Records { .. }) {
            self.read_serial = Some(serial);
            self.sent = Some(Instant::now());
        } else {
            if self.actions.is_full() {
                self.actions.remove(0);
            }
            self.actions
                .push((serial, matches!(ask, Ask::SpecRecord { .. })));
        }
        Request { serial, ask }
    }

    /// Denials remove their own action, independently of page replies.
    pub fn awaiting_action(&self, serial: u32) -> bool {
        self.actions.iter().any(|&(n, _)| n == serial)
    }

    fn retire_read(&mut self) {
        self.read_serial = None;
        self.sent = None;
        self.pending = false;
    }

    fn send(&mut self, ask: Ask) {
        self.queued = Some(ask);
        self.pending = true;
    }
    fn wr(&mut self, map: Text, board: Selector, jump: Jump) {
        self.target = Some(map);
        self.send(Ask::Records { map, board, jump });
    }
    pub fn page(&self, records: bool) -> (u32, u32) {
        if records {
            self.records.as_ref().map(|r| (r.page, r.pages))
        } else {
            self.catalog.as_ref().map(|c| {
                (
                    c.page,
                    c.total.div_ceil(carve_net::browse::MAPS as u32).max(1),
                )
            })
        }
        .unwrap_or((1, 1))
    }

    pub(super) fn find_maps(&mut self, text: &str) {
        let Some(query) = map_query(text).filter(|q| !q.is_empty()) else {
            self.close_palette();
            return;
        };
        if self.search == Some(query) {
            return;
        }
        self.matches = None;
        self.search = Some(query);
        self.send(Ask::Catalog {
            channel: None,
            tiers: 0,
            query,
            page: 1,
        });
    }
    pub(super) fn close_palette(&mut self) {
        // The palette and the filtered Maps page share a reliable lane. A
        // reply in flight for a dismissed palette is never a page refresh.
        if self.search.take().is_some() && self.pending {
            self.queued = None;
            self.retire_read();
        }
        self.matches = None;
    }
}

fn map_query(s: &str) -> Option<Name> {
    if !s.is_ascii() {
        return None;
    }
    Name::from(s.trim()).ok()
}
impl Overlay {
    pub fn current_channel(&self) -> Option<u16> {
        self.worlds
            .iter()
            .find(|d| d.current && d.row.flags & flags::CHANNEL != 0)
            .map(|d| d.row.channel_id)
    }
}

impl Lobby {
    pub(super) fn catalog(&mut self, page: u32) {
        let Some(query) = map_query(&self.live.query) else {
            self.browse.catalog = None;
            self.error("Use up to 48 ASCII characters for a map search");
            return;
        };
        let b = &mut self.browse;
        b.saved_query = self.live.query;
        b.send(Ask::Catalog {
            channel: b.channel,
            tiers: b.tiers,
            query,
            page,
        });
    }

    pub(super) fn shortcut(&mut self, cmd: Text) {
        let page = self.page;
        let b = &mut self.browse;
        b.channel = self.live.current_channel();
        b.tiers = 0;
        b.catalog = None;
        b.saved_query.clear();
        b.direct = page == Page::Ranks;
        b.jump.clear();
        b.records = None;
        b.target = self.live.map;
        if page == Page::HubMaps {
            self.live.query = carve_plugins::command::CommandTable::player(&cmd)
                .ok()
                .and_then(|c| Text::from(c.args).ok())
                .unwrap_or_default();
        }
    }

    fn open_records(&mut self, map: Text) {
        self.browse.records = None;
        self.browse.direct = false;
        self.browse.jump.clear();
        self.browse.target = Some(map);
        self.visit(Page::Ranks);
        self.live.request = None;
        self.browse.wr(map, Selector::default(), Jump::Wr);
    }

    pub fn resume(&mut self, ui: &mut crate::interface::Interface, game: &mut crate::game::Game) {
        ui.open(game, crate::interface::ClientModal::Play);
        if let Some((epoch, since)) = self.browse.watch.take()
            && epoch == game.view.view_epoch
            && since.elapsed() < Duration::from_secs(8)
        {
            ui.wait_for_camera(game, since, true, None);
            game.controls.route(crate::input::InputOwner::Watch);
        }
    }

    pub fn watch_pending(&self) -> bool {
        self.browse.watch.is_some()
    }
    pub fn watch_requested(&mut self, epoch: u32) {
        self.browse.watch = Some((epoch, Instant::now()));
        if self.page == Page::Ranks {
            self.browse.direct = true;
        }
        self.message("Loading replay…");
    }

    pub(super) fn sync_browse(&mut self, g: &mut crate::game::Game) {
        if let Some((epoch, since)) = self.browse.watch {
            if g.view.view_epoch != epoch {
                self.browse.watch = None;
                if g.view.playback.is_some_and(|p| p.quarters == 0) {
                    self.message("Replay paused  ·  Esc to view  ·  Space to play");
                } else {
                    self.note = None;
                }
            } else if since.elapsed() >= Duration::from_secs(8) {
                self.browse.watch = None;
                self.error("Replay still unavailable. Check chat for details.");
            }
        }
        self.exchange(|request| {
            if let Some(request) = request {
                g.browse(request)?;
            }
            Ok(g.take_browse())
        });
    }

    pub fn sync_visitor(&mut self, remote: &mut carve_net::Remote) {
        self.live.name = Text::from(&remote.info.name).unwrap_or_default();
        self.live.online = remote.hub().map_or(0, |h| h.total);
        self.live.map = None;
        self.live.network = true;
        self.live.bhop = remote.info.mode == Mode::Bhop;
        self.live.status = remote.status();
        self.live.directory(0, remote.hub());
        self.exchange(|request| {
            if let Some(request) = request {
                remote.browse(request)?;
            }
            Ok(remote.take_browse())
        });
    }

    fn exchange(
        &mut self,
        exchange: impl FnOnce(Option<Request>) -> Result<Option<carve_net::browse::Response>>,
    ) {
        if self.live.sheet.is_none() && self.live.request.is_some() && self.palette.is_none() {
            match self.page {
                Page::Ranks => {
                    self.live.request = None;
                    if let Some(map) = self.browse.target.or(self.live.map) {
                        let board = self
                            .browse
                            .records
                            .as_ref()
                            .filter(|r| r.map.map == map)
                            .map_or(
                                Selector {
                                    style: self.live.style,
                                    ..Default::default()
                                },
                                |r| r.board,
                            );
                        let jump = self
                            .browse
                            .records
                            .as_ref()
                            .filter(|r| r.map.map == map)
                            .map_or(Jump::Wr, |r| Jump::Page(r.page));
                        self.browse.wr(map, board, jump);
                    }
                }
                Page::HubMaps => {
                    self.live.request = None;
                    if !self.live.current_hub {
                        self.search = self.live.query;
                        self.open(Page::Maps);
                    } else {
                        self.catalog(1);
                    }
                }
                _ => {}
            }
        }
        let b = &mut self.browse;
        let request = b.queued.take().map(|ask| b.request(ask));
        let mut reply = match exchange(request) {
            Ok(reply) => reply,
            Err(e) => {
                b.retire_read();
                self.error(e);
                return;
            }
        };
        if let Some(reply) = reply.take_if(|r| Some(r.serial) == b.read_serial) {
            b.retire_read();
            if !matches!(self.note, Some((_, true))) {
                self.note = None;
            }
            match reply.page {
                Reply::Notice(s) => {
                    self.error(s);
                    return;
                }
                Reply::Catalog(c) if self.palette.is_some() && b.search.is_some() => {
                    b.matches = Some(c);
                    let selected = self.palette.as_ref().map_or(0, |p| p.selected);
                    self.search_palette();
                    if let Some(p) = &mut self.palette {
                        p.selected = selected.min(p.results.len().saturating_sub(1));
                    }
                    return;
                }
                Reply::Catalog(c) if self.page == Page::HubMaps => {
                    b.catalog = Some(c);
                    self.selected = 0;
                }
                Reply::Records(r) if self.page == Page::Ranks && b.target == Some(r.map.map) => {
                    self.selected = r
                        .rows
                        .iter()
                        .position(|row| Some(row.rank) == r.highlight_rank)
                        .unwrap_or(0);
                    b.records = Some(r);
                }
                _ => return,
            }
            self.offset = 0;
            self.hover = None;
            self.hits.clear();
        } else if let Some(carve_net::browse::Response {
            serial,
            page: Reply::Notice(text),
        }) = reply
            && (serial == u32::MAX || b.awaiting_action(serial))
        {
            if b.actions.iter().any(|&(n, spec)| n == serial && spec) {
                b.watch = None;
            }
            b.actions.retain(|(n, _)| *n != serial);
            self.error(text);
        } else if b.pending
            && b.sent
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(8))
        {
            b.retire_read();
            self.error("No browse reply. Press F5 to retry");
        }
    }

    pub(super) fn browsing(&mut self, action: BrowseAction) -> Result<Intent> {
        use BrowseAction::*;
        if self.browse.pending
            && matches!(action, Record { .. } | Map(_) | Result(_) | Room | Nominate)
        {
            return Ok(Intent::None);
        }
        self.note = None;
        match action {
            Channel(id) => {
                self.browse.channel = id;
                self.catalog(1)
            }
            Next(forward) => {
                let wr = self.page == Page::Ranks;
                let (page, pages) = self.browse.page(wr);
                let next = if forward {
                    page.saturating_add(1).min(pages)
                } else {
                    page.saturating_sub(1).max(1)
                };
                if next != page {
                    if wr {
                        return self.browsing(Jump(carve_net::browse::Jump::Page(next)));
                    }
                    self.catalog(next);
                }
            }
            Map(i) | Result(i) => {
                let palette = matches!(action, Result(_));
                let catalog = if palette {
                    &self.browse.matches
                } else {
                    &self.browse.catalog
                };
                let row = catalog
                    .as_ref()
                    .and_then(|c| c.rows.get(i))
                    .context("Select a map")?;
                let name = row.map;
                if palette {
                    self.browse.close_palette();
                    self.browse.catalog = None;
                    self.browse.channel = None;
                    self.browse.tiers = 0;
                    self.browse.saved_query.clear();
                    self.open(Page::HubMaps);
                } else {
                    self.selected = i;
                }
                self.open_records(name);
            }
            Back => {
                if !self.root() {
                    return self.act(Action::Back);
                }
                self.browse.direct = false;
                if self.live.current_hub {
                    self.open(Page::HubMaps);
                    self.live.query = self.browse.saved_query;
                } else {
                    self.open(Page::Maps);
                }
            }
            Record {
                generation,
                index,
                spec,
            } => {
                let records = self
                    .browse
                    .records
                    .as_ref()
                    .context("Waiting for records")?;
                ensure!(
                    self.live.map == Some(records.map.map)
                        && records.generation == generation
                        && usize::from(index) < records.rows.len(),
                    "Records changed"
                );
                return Ok(Intent::Browse(if spec {
                    Ask::SpecRecord {
                        generation,
                        row_index: index,
                        paused: true,
                    }
                } else {
                    Ask::ToggleGhostRecord {
                        generation,
                        row_index: index,
                    }
                }));
            }
            Room => {
                ensure!(self.live.is_vip(), "VIP membership required");
                let map = self
                    .browse
                    .records
                    .as_ref()
                    .context("Waiting for records")?
                    .map
                    .map;
                return Ok(Intent::Browse(
                    if self.live.solo() && self.live.map == Some(map) {
                        Ask::Leave
                    } else {
                        Ask::Solo(map)
                    },
                ));
            }
            Leave => {
                ensure!(
                    self.live.current_hub && self.has_session(),
                    "Already in the Hub Lobby"
                );
                return Ok(Intent::Browse(Ask::Leave));
            }
            Nominate => {
                let r = self
                    .browse
                    .records
                    .as_ref()
                    .filter(|r| r.can_nominate)
                    .context("Not eligible")?;
                let map = r.map.map;
                let cmd = Text::from(&format!("!nominate {map}"))
                    .ok()
                    .context("Map name too long")?;
                return Ok(Intent::Panel(cmd));
            }
            Find => {
                let input = self.browse.jump.trim();
                let jump = if let Some(rank) = input
                    .strip_prefix('#')
                    .or_else(|| input.bytes().all(|c| c.is_ascii_digit()).then_some(input))
                {
                    let n = rank.parse().context("Enter a rank or player")?;
                    ensure!(n != 0, "Ranks start at #1");
                    carve_net::browse::Jump::Rank(n)
                } else {
                    carve_net::browse::Jump::Search(
                        Name::from(input)
                            .ok()
                            .context("Player names have at most 48 bytes")?,
                    )
                };
                let result = self.browsing(Jump(jump))?;
                self.browse.jump.clear();
                return Ok(result);
            }
            Jump(_) | Course { .. } | Style(_) | Cycle { .. } => {
                let r = self
                    .browse
                    .records
                    .as_ref()
                    .context("Waiting for records")?;
                let mut board = r.board;
                let mut jump = carve_net::browse::Jump::Wr;
                match action {
                    Jump(j) => jump = j,
                    Course { track, stage } => {
                        board.track = track;
                        board.stage = stage;
                    }
                    Style(s) => board.style = s,
                    Cycle { style, forward } => {
                        let next = |i: usize, n: usize| {
                            if forward {
                                (i + 1) % n
                            } else {
                                (i + n - 1) % n
                            }
                        };
                        if style {
                            for _ in 0..6 {
                                board.style = carve_sim::Style::ALL[next(board.style as usize, 6)];
                                if r.available_styles & (1 << board.style.wire_id()) != 0 {
                                    break;
                                }
                            }
                        } else {
                            let stages = usize::from(r.map.stages);
                            let at = if board.track == 0 {
                                usize::from(board.stage)
                            } else {
                                stages
                                    + 1
                                    + r.bonus_tracks
                                        .iter()
                                        .position(|&n| n == board.track)
                                        .context("Unknown track")?
                            };
                            let index = next(at, 1 + stages + r.bonus_tracks.len());
                            (board.track, board.stage) = if index <= stages {
                                (0, index as u16)
                            } else {
                                (r.bonus_tracks[index - stages - 1], 0)
                            };
                        }
                    }
                    _ => {}
                }
                self.browse.wr(r.map.map, board, jump);
            }
        }
        Ok(Intent::None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_net::browse::Response;
    use winit::keyboard::KeyCode;
    #[test]
    fn page_serial_survives_actions_and_a_jump_is_consumed_once() -> Result<()> {
        let mut m = Lobby::new(
            Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.context("options")?,
        );
        let map = Text::from("bhop_a")?;
        m.live.map = Some(map);
        m.open(Page::Ranks);
        m.live.request = None;
        m.browse.target = Some(map);
        let mut records = Box::<Records>::default();
        records.map.map = map;
        records.generation = 73;
        records.rows.push(Default::default());
        m.browse.records = Some(records.clone());
        m.browse.jump = Text::from("#1")?;
        m.choose_row(0)?;
        assert!(m.browse.jump.is_empty());
        assert_eq!(m.choose_row(0)?, Intent::None);
        let mut read = None;
        m.exchange(|r| {
            read = r;
            Ok(None)
        });
        let read = read.context("read")?;
        assert!(matches!(
            read.ask,
            Ask::Records {
                jump: Jump::Rank(1),
                ..
            }
        ));
        for action in [
            Ask::SpecRecord {
                generation: 73,
                row_index: 0,
                paused: true,
            },
            Ask::ToggleGhostRecord {
                generation: 73,
                row_index: 0,
            },
            Ask::Solo(map),
            Ask::Leave,
        ] {
            let click = m.browse.request(action);
            let _later = m.browse.request(Ask::Status);
            m.exchange(|_| {
                Ok(Some(Response {
                    serial: click.serial,
                    page: Reply::Notice(Text::from("denied")?),
                }))
            });
            assert_eq!(m.note.as_ref().map(|n| n.0.as_str()), Some("denied"));
            assert!(!m.browse.awaiting_action(click.serial));
            assert!(m.browse.pending);
            assert_eq!(m.browse.read_serial, Some(read.serial));
        }
        records.generation = 74;
        m.exchange(|_| {
            Ok(Some(Response {
                serial: read.serial,
                page: Reply::Records(records),
            }))
        });
        assert!(!m.browse.pending);
        m.browse.jump = Text::from("  ")?;
        assert!(matches!(
            m.choose_row(0)?,
            Intent::Browse(Ask::SpecRecord { generation: 74, .. })
        ));
        m.browse.jump = Text::from("unused")?;
        m.key(KeyCode::Escape, None, false);
        assert!(m.browse.jump.is_empty());
        Ok(())
    }

    #[test]
    fn closing_palette_rejects_late_catalog_and_retains_filtered_page() -> Result<()> {
        let mut m = Lobby::new(
            Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.context("options")?,
        );
        m.live.current_hub = true;
        m.open(Page::HubMaps);
        m.live.request = None;
        m.browse.channel = Some(2);
        m.browse.tiers = 4;
        m.live.query = Text::from("surf")?;
        m.browse.catalog = Some(Box::new(Catalog {
            total: 100,
            page: 3,
            ..Default::default()
        }));
        m.selected = 12;
        m.offset = 7;
        for sent in [true, false] {
            m.palette(false);
            m.exchange(|r| {
                assert!(r.is_none());
                Ok(None)
            });
            m.insert("bhop");
            let mut reply = None;
            if sent {
                m.exchange(|r| {
                    let r = r.context("missing palette read")?;
                    assert!(matches!(
                        r.ask,
                        Ask::Catalog {
                            channel: None,
                            tiers: 0,
                            ..
                        }
                    ));
                    reply = Some(Response {
                        serial: r.serial,
                        page: Reply::Catalog(Box::default()),
                    });
                    Ok(None)
                });
            }
            assert_eq!(m.key(KeyCode::Escape, None, false), Intent::None);
            m.exchange(|r| {
                assert!(r.is_none());
                Ok(reply)
            });
            assert_eq!(m.browse.page(false), (3, 5));
            assert_eq!((m.browse.channel, m.browse.tiers), (Some(2), 4));
            assert_eq!(m.live.query.as_str(), "surf");
            assert_eq!((m.selected, m.offset), (12, 7));
            assert!(!m.browse.pending);
        }
        Ok(())
    }
}

#[test]
fn leave_retires_the_page_but_keeps_browse_serials() {
    let mut b = Browse::default();
    let first = b.request(Ask::Leave);
    b.send(Ask::Status);
    b.leave();
    assert!(b.actions.is_empty() && b.queued.is_none() && !b.pending);
    assert_eq!(b.request(Ask::Status).serial, first.serial + 1);
}
