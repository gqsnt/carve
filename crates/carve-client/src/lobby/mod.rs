//! Menu state and actions. The renderer records hit rectangles while laying
//! out each frame. Physical input, keyboard navigation and clicks all arrive
//! here, including when a server doesn't respond or a level fails to load.
mod browse;
pub use browse::{Browse, BrowseAction};
mod controls;
mod dialog;
mod dns;
pub use dialog::{Confirm, CopyState, MapDetails, SystemDialog};
mod tools;
pub use tools::{QUICK, Tool, ToolAction};
mod overlay;
mod palette;
use carve_net::menu::Choice;
pub use overlay::{Overlay, Tab};
pub use palette::Palette;
mod settings;
use crate::{
    config::{Endpoint, OFFICIAL, Official},
    input::Key,
    interface::{ClientModal, Intent, Interface, MenuInput, ModalInput, TextPane},
    link::{Endpoint as Target, Link, Route as LinkRoute},
    options::{Options, Page},
};
use anyhow::{Context, Result, ensure};
use carve_net::{Browser, Reply, Text};
use carve_server::{Catalog, MapFile};
use carve_sim::Mode;
pub use settings::{BindRow, Section, Setting};
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Steam,
    Confirm(bool),
    Details,
    CopyDetails,
    CopyLink(crate::link::Share),
    Open(Page),
    Quit,
    Back,
    Console,
    Go,
    Refresh,
    Search,
    Clear,
    Filter(Option<Mode>),
    Row(usize),
    Favorite(usize),
    Directory(Directory),
    Tier(u8),
    ResetFilters,
    Play(usize),
    Connect(usize),
    Add,
    ToggleFavorite,
    Setting(usize),
    Section(Section),
    Slider(Setting),
    Conflict(bool),
    Volume(crate::volume::Channel, u8),
    Mute(crate::volume::Channel),
    Bind(usize),
    AddBind(usize),
    Choice(Setting, usize),
    Studio,
    Resume,
    Zones,
    Disconnect,
    Palette,
    Quick(usize),
    Preference(Section, usize),
    Command(&'static str),
    Style(carve_sim::Style),
    Local(usize),
    Hub(usize),
    World(carve_net::world::Navigate),
    Board { style: bool, forward: bool },
    Browse(BrowseAction),
    Tool(ToolAction),
    Ask(Choice),
    Choose(usize),
    Defaults,
    Scroll(isize),
}
#[derive(Clone, Copy)]
pub struct Hit {
    pub bounds: [f32; 4],
    pub action: Action,
}
impl Hit {
    fn contains(&self, x: f32, y: f32) -> bool {
        let [l, t, w, h] = self.bounds;
        x >= l && x < l + w && y >= t && y < t + h
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Directory {
    #[default]
    Hubs,
    Favorites,
    Recent,
}
#[derive(Clone, Copy)]
struct Route {
    page: Page,
    section: Section,
    selected: usize,
    offset: usize,
    directory: Directory,
}

// Both sides of the submitted-frame swap must fit a full page of controls.
pub(crate) const MENU_HITS: usize = 224;

pub struct Lobby {
    pub(crate) steam: crate::steam::Steam,
    #[cfg(feature = "audio")]
    preview: Option<Box<crate::audio::Audio>>,
    #[cfg(feature = "audio")]
    audio_edit: Option<(crate::volume::Channel, Instant)>,
    pub dialog: Option<SystemDialog>,
    pub options: Options,
    pub page: Page,
    pub live: Overlay,
    pub browse: Browse,
    pub palette: Option<Box<Palette>>,
    pub modifiers: u8,
    held_modifier: Option<Key>,
    history: Vec<Route>,
    pub directory: Directory,
    hubs: Vec<Endpoint>,
    probes: Vec<SocketAddr>,
    dns: dns::Discovery,
    pub tiers: u16,
    pub metadata: Vec<carve_server::LocalMapSummary>,
    snapshot: Option<std::sync::mpsc::Receiver<Vec<carve_server::LocalMapSummary>>>,
    pub selected: usize,
    pub offset: usize,
    pub visible: usize,
    pub maps: Catalog,
    pub filtered: Vec<usize>,
    pub filter: Option<Mode>,
    pub search: Text,

    pub direct: Text,
    pub(crate) geometry_revision: u64,
    pub hits: Vec<Hit>,
    pub hover: Option<Action>,
    pub rows: Vec<BindRow>,
    pub bind_query: Text,
    pub bind_focus: bool,
    pub adding: bool,
    pub section: Section,
    pub conflict: Option<Key>,
    pub capture: Option<usize>,
    pointer_x: f32,
    drag: Option<(Setting, f32, f32)>,
    pub edit: Option<Setting>,
    pub value: Text,
    menu_input: Option<Box<MenuInput>>,
    pub note: Option<(String, bool)>,
    pub library_error: Option<String>,
    pub replies: Vec<Reply>,
    pub pending: bool,
    browser: Browser,
    probe: Option<Instant>,
    last_click: Option<(usize, Instant)>,
    replace: bool,
}

impl Lobby {
    /// Session data for pause pages. Only the active interface decides
    /// which surface is visible and receives input.
    pub fn has_session(&self) -> bool {
        self.live.map.is_some()
    }

    pub fn attach_console(&mut self, ui: &mut Interface) {
        if let Some(menu) = self.menu_input.take() {
            ui.inherit_console(menu.text);
        }
    }

    pub fn detach_console(&mut self, ui: &mut Interface) {
        self.menu_input = Some(Box::new(MenuInput::new(std::mem::take(&mut ui.text))));
    }

    pub fn input_mode(&self, focused: bool) -> ModalInput {
        self.menu_input
            .as_ref()
            .map_or(ModalInput::Pointer, |menu| {
                menu.input_mode(focused, self.editing())
            })
    }

    pub fn open_console(&mut self, enabled: bool) {
        if let Some(menu) = &mut self.menu_input
            && menu.visible() != enabled
        {
            menu.show(enabled);
            self.invalidate_geometry();
        }
    }

    pub fn invalidate_geometry(&mut self) {
        self.geometry_revision = self.geometry_revision.wrapping_add(1);
        self.hits.clear();
        self.hover = None;
    }

    /// The caller has submitted this frame. Discard output prepared for
    /// another selection, interaction, viewport or scene.
    pub fn submitted(
        &mut self,
        frame: &crate::render::hud::MenuOutput,
        viewport: [u32; 2],
        game: Option<&crate::game::Game>,
    ) -> bool {
        if !frame.current(self, viewport, game) {
            return false;
        }
        self.hits.clone_from(&frame.hits);
        self.selected = frame.selected;
        self.offset = frame.offset;
        self.visible = frame.visible;
        if let Some(scroll) = self.dialog.as_mut().and_then(|d| d.scroll()) {
            scroll.max = frame.max_scroll;
            scroll.move_by(0);
        }
        true
    }

    pub fn console(&self) -> Option<&TextPane> {
        self.menu_input
            .as_ref()
            .filter(|m| m.visible())
            .map(|m| &m.text)
    }

    pub fn console_message(&mut self, line: &str) {
        if let Some(menu) = &mut self.menu_input {
            menu.text.message(line);
        }
    }

    pub fn new(options: Options) -> Self {
        let page = options.page;
        let mut menu = Self {
            steam: Default::default(),
            #[cfg(feature = "audio")]
            preview: None,
            #[cfg(feature = "audio")]
            audio_edit: None,
            options,
            page: Page::Home,
            live: Overlay::default(),
            browse: Browse::default(),
            palette: None,
            modifiers: 0,
            held_modifier: None,
            dialog: None,
            history: Vec::new(),
            directory: Default::default(),
            hubs: vec![],
            probes: vec![],
            dns: Default::default(),
            tiers: 0,
            metadata: vec![],
            snapshot: None,
            selected: 0,
            offset: 0,
            visible: 8,
            maps: Catalog::default(),
            filtered: vec![],
            filter: None,
            search: Text::new(),

            direct: Text::new(),
            geometry_revision: 0,
            hits: Vec::with_capacity(MENU_HITS),
            hover: None,
            rows: vec![],
            bind_query: Text::new(),
            bind_focus: false,
            adding: false,
            section: Section::Game,
            conflict: None,
            capture: None,
            pointer_x: 0.,
            drag: None,
            edit: None,
            value: Text::new(),
            menu_input: Some(Box::new(MenuInput::new(TextPane::default()))),
            note: None,
            library_error: None,
            replies: Vec::new(),
            pending: false,
            browser: Browser::default(),
            probe: None,
            last_click: None,
            replace: false,
        };
        menu.console_message("map <name>   connect <host:port>   disconnect   quit");
        menu.rescan();
        menu.open(page);
        menu.load_steam();
        menu
    }
    pub fn error(&mut self, err: impl std::fmt::Display) {
        let msg = err.to_string();
        eprintln!("client  {msg}");
        self.note = Some((msg, true));
    }
    pub fn message(&mut self, msg: impl Into<String>) {
        self.note = Some((msg.into(), false));
    }
    pub fn root(&self) -> bool {
        self.history.is_empty()
    }
    pub fn directory_page(&self) -> bool {
        self.page == Page::Favorites || self.page == Page::Home && !self.live.current_hub
    }
    fn visit(&mut self, page: Page) {
        if self.page != page
            && !matches!(
                (self.page, page),
                (Page::Settings | Page::Binds, Page::Settings | Page::Binds)
            )
        {
            if self.history.len() >= 24 {
                self.history.remove(0);
            }
            self.history.push(Route {
                page: self.page,
                section: self.section,
                selected: self.selected,
                offset: self.offset,
                directory: self.directory,
            });
        }
        self.show(page);
    }
    pub fn open(&mut self, page: Page) {
        self.history.clear();
        self.directory = if page == Page::Favorites {
            Directory::Favorites
        } else {
            Directory::Hubs
        };
        self.show(page);
    }
    fn show(&mut self, page: Page) {
        if !matches!(page, Page::Settings | Page::Binds) {
            #[cfg(feature = "audio")]
            {
                self.preview = None;
                self.audio_edit = None;
            }
            self.options.profile.flush();
        }
        if !matches!(page, Page::Favorites | Page::Home | Page::Connect) {
            self.browser = Browser::default();
            self.pending = false;
        }
        self.page = page;
        self.bind_focus = false;
        self.adding = false;
        self.palette = None;
        self.live.sheet = None;
        self.live.request = None;
        self.live.previous = None;
        self.live.query.clear();
        if self.page == Page::HubMaps {
            self.live.query = self.browse.saved_query;
        }
        self.request_table();
        self.selected = match self.tool() {
            Some(Tool::Checkpoints) => self.live.tools.selected.saturating_sub(1) as usize,
            Some(Tool::Styles) => self
                .live
                .styles()
                .iter()
                .position(|v| *v == self.live.style)
                .unwrap_or(0),
            _ => 0,
        };
        self.offset = 0;
        self.invalidate_geometry();
        self.edit = None;
        self.drag = None;
        self.conflict = None;
        self.held_modifier = None;
        self.capture = None;
        self.last_click = None;
        self.note = None;
        self.replace = false;
        self.open_console(false);
        match page {
            _ if self.directory_page() => self.refresh(),
            Page::Settings if self.section == Section::Binds => self.section = Section::Game,
            Page::Binds => self.rebuild_binds(),
            Page::Maps => self.filter_maps(),
            Page::Connect => {
                self.replace = true;
                self.refresh();
            }
            _ => (),
        }
    }

    fn rescan(&mut self) {
        match Catalog::scan(&self.options.maps_dir) {
            Ok(maps) => {
                self.maps = maps;
                self.library_error = None;
            }
            Err(e) => {
                self.maps = Catalog::default();
                self.library_error = Some(format!("{e:#}"));
            }
        }
        self.metadata = vec![Default::default(); self.maps.files().len()];
        self.snapshot = None;
        if let Some(path) = self.options.db.clone().filter(|p| p.is_file()) {
            let names: Vec<_> = self
                .maps
                .files()
                .iter()
                .map(|m| m.name.to_ascii_lowercase())
                .collect();
            let (send, recv) = std::sync::mpsc::sync_channel(1);
            if std::thread::Builder::new()
                .name("carve-library".into())
                .spawn(move || {
                    if let Ok(data) = carve_server::local_map_summaries(&path) {
                        let _ = send.send(
                            names
                                .iter()
                                .map(|name| data.get(name).copied().unwrap_or_default())
                                .collect(),
                        );
                    }
                })
                .is_ok()
            {
                self.snapshot = Some(recv);
            }
        }
        self.filter_maps();
    }

    fn filter_maps(&mut self) {
        let query = self.search.trim();
        self.filtered.clear();
        self.filtered.extend(
            self.maps
                .files()
                .iter()
                .enumerate()
                .filter(|(i, m)| {
                    (self.tiers == 0
                        || self.tiers
                            & (1 << self.metadata.get(*i).and_then(|r| r.tier).unwrap_or(0))
                            != 0)
                        && self.filter.is_none_or(|f| Mode::for_map(&m.name) == f)
                        && carve_net::menu::fuzzy(query, &m.name).is_some()
                })
                .map(|(i, _)| i),
        );
        if !query.is_empty() {
            let files = self.maps.files();
            self.filtered
                .sort_unstable_by_key(|&i| (carve_net::menu::fuzzy(query, &files[i].name), i));
        }
        self.selected = 0;
        self.offset = 0;
    }
    pub fn map(&self, row: usize) -> Option<&MapFile> {
        self.maps.files().get(*self.filtered.get(row)?)
    }
    pub fn endpoints(&self) -> &[Endpoint] {
        let c = &self.options.profile.data;
        match self.directory {
            Directory::Hubs => &self.hubs,
            Directory::Recent => &c.recent,
            Directory::Favorites => &c.favorites,
        }
    }
    pub fn favorite(&self, addr: SocketAddr) -> bool {
        self.options
            .profile
            .data
            .favorites
            .iter()
            .any(|e| e.address == addr)
    }
    pub fn reply(&self, addr: SocketAddr) -> Option<&Reply> {
        let actual = self.dns.server(addr).unwrap_or(addr);
        self.replies.iter().find(|r| r.address == actual)
    }
    pub fn resolving(&self) -> bool {
        self.dns.pending()
    }
    pub(crate) fn unresolved(&self, addr: SocketAddr) -> bool {
        self.dns.requested() && self.dns.server(addr).is_none()
    }
    pub fn direct_host(&self) -> Option<Target> {
        self.dns.first()
    }
    pub fn direct_address(&self) -> Option<SocketAddr> {
        // Editing refreshes probes. Avoid reconstructing fallible parsers every frame.
        let addr = *self.probes.first()?;
        Some(
            self.direct_host()
                .and_then(Official::named)
                .map_or(addr, Official::address),
        )
    }
    pub fn same_hub(&self, endpoint: Target) -> bool {
        let Some(current) = self.options.connect.filter(|_| self.live.current_hub) else {
            return false;
        };
        if endpoint.literal() == Some(current) {
            return true;
        }
        Official::named(endpoint)
            .or_else(|| endpoint.literal().and_then(Official::at))
            .is_some_and(|target| self.options.profile.official(current) == Some(target))
    }
    fn connect_hub(addr: SocketAddr) -> Result<Intent> {
        Ok(if let Some(h) = Official::at(addr) {
            Intent::Link(Link {
                address: h.endpoint()?,
                route: LinkRoute::Hub,
            })
        } else {
            Intent::Connect(addr)
        })
    }
    fn toggle(&mut self, mut row: Endpoint) -> Result<()> {
        if let Some(h) = Official::at(row.address) {
            row.name = h.name.into();
        } else if let Some(reply) = self.reply(row.address) {
            row.name = reply.info.name.to_string();
        }
        let added = self.options.profile.update(|c| c.toggle_favorite(row))?;
        self.message(if added {
            "Added to favorites"
        } else {
            "Removed from favorites"
        });
        self.refresh();
        self.bound();
        Ok(())
    }
    pub fn joined(&mut self, addr: SocketAddr, name: &str) {
        let official = self.options.profile.official(addr);
        let entry = Endpoint {
            address: official.map_or(addr, Official::address),
            name: official.map_or(name, |h| h.name).into(),
        };
        if let Err(e) = self.options.profile.update(|c| {
            c.remember(entry);
            Ok(())
        }) {
            self.error(e);
        }
    }

    fn refresh(&mut self) {
        if self.page == Page::Maps {
            self.rescan();
            return;
        }
        let c = &self.options.profile.data;
        self.hubs.clone_from(&c.favorites);
        for item in &c.recent {
            if !self.hubs.iter().any(|e| e.address == item.address) {
                self.hubs.push(item.clone());
            }
        }
        for h in OFFICIAL {
            if !self.hubs.iter().any(|e| e.address == h.address()) {
                self.hubs.push(Endpoint {
                    address: h.address(),
                    name: h.name.into(),
                });
            }
        }
        let direct = self.page == Page::Connect;
        let targets = if direct {
            Target::parse(self.direct.trim())
                .into_iter()
                .collect::<Vec<_>>()
        } else {
            self.endpoints()
                .iter()
                .map(|e| {
                    Official::at(e.address)
                        .and_then(|h| h.endpoint().ok())
                        .unwrap_or(Target::Ip(e.address))
                })
                .collect()
        };
        let names = targets
            .iter()
            .filter(|t| t.literal().is_none())
            .copied()
            .collect();
        self.dns.request(names, direct);
        self.probes = targets.iter().filter_map(Target::literal).collect();
        self.replies.clear();
        self.start_probes();
    }

    fn start_probes(&mut self) {
        self.probe = Some(Instant::now());
        self.pending = false;
        if !self.probes.is_empty() {
            let missing = self
                .probes
                .iter()
                .copied()
                .filter(|addr| !self.replies.iter().any(|r| r.address == *addr));
            match self.browser.refresh(missing) {
                Ok(()) => self.pending = true,
                Err(err) => self.error(err),
            }
        }
    }

    pub fn wake_after(&self) -> Option<Duration> {
        if let Some(d) = &self.dialog {
            return d.pending().then_some(Duration::from_millis(16));
        }
        if self.snapshot.is_some()
            || self.pending
            || (self.directory_page() || self.page == Page::Connect) && self.resolving()
        {
            return Some(Duration::from_millis(16));
        }
        if !self.directory_page() && self.page != Page::Connect
            || self.probes.is_empty() && !self.dns.requested()
        {
            return None;
        }
        Some(Duration::from_secs(8).saturating_sub(self.probe?.elapsed()))
    }

    pub fn poll(&mut self) -> bool {
        if self.dialog.is_some() {
            return self.poll_copy();
        }
        if let Some(recv) = &self.snapshot {
            match recv.try_recv() {
                Ok(data) => {
                    self.snapshot = None;
                    self.metadata = data;
                    if self.page == Page::Maps && self.tiers != 0 {
                        self.filter_maps();
                    }
                    return true;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.snapshot = None,
                Err(_) => {}
            }
        }
        if !self.directory_page() && self.page != Page::Connect {
            return false;
        }
        if self.dns.poll() {
            if self.page == Page::Connect {
                self.probes.extend(self.dns.direct());
            } else {
                let resolved = self
                    .endpoints()
                    .iter()
                    .filter_map(|row| self.dns.server(row.address))
                    .collect::<Vec<_>>();
                self.probes.extend(resolved);
                self.probes.sort_unstable();
                self.probes.dedup();
            }
            self.start_probes();
            return true;
        }
        let elapsed = self.probe.map_or(Duration::MAX, |at| at.elapsed());
        if elapsed >= Duration::from_secs(8)
            && !self.resolving()
            && (!self.probes.is_empty() || self.dns.requested())
        {
            self.refresh();
            return true;
        }
        if !self.pending {
            return false;
        }
        let before = self.replies.len();
        if let Err(e) = self.browser.poll(|reply| {
            if self.probes.contains(&reply.address) {
                self.replies.push(reply);
            }
        }) {
            self.error(e);
            self.pending = false;
            return true;
        }
        self.pending =
            self.replies.len() < self.probes.len() && elapsed < Duration::from_millis(1600);
        before != self.replies.len() || !self.pending
    }

    pub fn count(&self) -> usize {
        if let Some(tool) = self.tool() {
            return match tool {
                Tool::Ssj => 0,
                Tool::Ghosts => self.live.tools.count(),
                Tool::Checkpoints => self.live.tools.checkpoints.len(),
                Tool::Styles => self.live.styles().len(),
            };
        }
        match self.page {
            Page::Maps => self.filtered.len(),
            _ if self.directory_page() => self.endpoints().len(),
            Page::Home => self.live.rows().count(),
            Page::HubMaps if self.live.sheet.is_none() => {
                self.browse.catalog.as_ref().map_or(0, |c| c.rows.len())
            }
            Page::Ranks if self.live.sheet.is_none() => {
                self.browse.records.as_ref().map_or(0, |r| r.rows.len())
            }
            Page::Settings => self.section.fields(&self.options).len(),
            Page::Binds => self.rows.len(),
            _ => self.live.sheet.as_ref().map_or(0, |s| s.rows.len()),
        }
    }
    pub fn bound(&mut self) {
        (self.selected, self.offset) = self.bounded(self.visible);
    }
    pub(crate) fn bounded(&self, visible: usize) -> (usize, usize) {
        let count = self.count();
        let selected = self.selected.min(count.saturating_sub(1));
        let offset = self
            .offset
            .min(count.saturating_sub(visible))
            .min(selected)
            .max((selected + 1).saturating_sub(visible));
        (selected, offset)
    }
    fn shift(&mut self, n: isize) {
        self.selected = self.selected.saturating_add_signed(n);
        self.bound();
        self.hover = None;
    }
    fn go(&mut self) -> Result<Intent> {
        if let Some(tool) = self.tool() {
            return self.tool_go(tool);
        }
        match self.page {
            Page::Home if self.directory_page() && self.count() == 0 => {
                self.act(Action::Open(Page::Maps))
            }
            Page::Maps => {
                let map = self.map(self.selected).context("Select a local map")?;
                Ok(Intent::Map(
                    Text::from(&map.name).ok().context("Map name too long")?,
                ))
            }
            _ if self.directory_page() => {
                let row = self
                    .endpoints()
                    .get(self.selected)
                    .context("Add a favorite or use Direct connect")?;
                Self::connect_hub(row.address)
            }
            Page::Connect => Intent::connect(&self.direct),
            Page::Settings => self.act(Action::Setting(self.selected)),
            Page::Binds => self.act(Action::Bind(self.selected)),
            _ => self.choose_row(self.selected),
        }
    }

    fn changed_audio(&mut self, channel: crate::volume::Channel) {
        #[cfg(not(feature = "audio"))]
        let _ = channel;
        #[cfg(feature = "audio")]
        {
            let at = Instant::now();
            let v = self.options.profile.data.audio;
            if self.has_session() {
                // Use the active device on the next settings frame.
                self.audio_edit = Some((channel, at));
            } else if !self.options.offscreen() {
                if self.preview.is_none() {
                    self.preview = crate::audio::Audio::for_settings(v).map(Box::new);
                }
                if let Some(output) = &mut self.preview {
                    output.levels(v);
                    output.preview(channel, at);
                }
            }
        }
    }
    #[cfg(feature = "audio")]
    pub(crate) fn apply_audio(&mut self, output: Option<&mut crate::audio::Audio>) {
        if let Some((channel, at)) = self.audio_edit.take()
            && let Some(output) = output
        {
            output.levels(self.options.profile.data.audio);
            output.preview(channel, at);
        }
    }
    pub fn cycle_height(&mut self, panel: ClientModal) -> Result<crate::config::Height> {
        self.options.profile.update(|c| {
            let h = if panel == ClientModal::Chat {
                &mut c.hud.options.chat_height
            } else {
                &mut c.hud.options.console_height
            };
            *h = h.next();
            Ok(())
        })?;
        let options = self.options.profile.data.hud.options;
        Ok(if panel == ClientModal::Chat {
            options.chat_height
        } else {
            options.console_height
        })
    }
    pub fn action(&mut self, action: Action) -> Intent {
        match self.act(action) {
            Ok(intent) => intent,
            Err(e) => {
                self.error(e);
                Intent::None
            }
        }
    }

    fn act(&mut self, a: Action) -> Result<Intent> {
        if self.dialog.is_some() {
            return self.dialog_action(a);
        }
        match a {
            Action::Confirm(_) | Action::Details | Action::CopyDetails => {}
            Action::CopyLink(target) => return Ok(Intent::CopyLink(target)),
            Action::Open(Page::Home) => self.open(Page::Home),
            Action::Open(Page::HubMaps) if self.live.current_hub => {
                self.browse.channel = None;
                self.browse.direct = false;
                self.browse.catalog = None;
                self.browse.saved_query.clear();
                self.browse.tiers = 0;
                self.visit(Page::HubMaps);
            }
            Action::Open(page) => self.visit(page),
            Action::Back if self.page == Page::Ssj && !self.has_session() => self.open(Page::Home),
            Action::Back if self.tool().is_some() => return Ok(Intent::Resume),
            Action::Back => {
                if let Some(route) = self.history.pop() {
                    self.directory = route.directory;
                    self.section = route.section;
                    self.show(route.page);
                    if route.page == Page::HubMaps && self.browse.catalog.is_some() {
                        self.live.request = None;
                    }
                    self.selected = route.selected;
                    self.offset = route.offset;
                    self.bound();
                } else if self.has_session() {
                    if self.live.sheet.is_some() {
                        return self.choose(Choice::Close);
                    }
                    return Ok(Intent::Resume);
                } else {
                    self.open(Page::Home);
                }
            }
            Action::Play(i) | Action::Connect(i) => {
                self.selected = i;
                return self.go();
            }
            Action::Tier(t) if self.page == Page::HubMaps && t <= 8 => {
                self.browse.tiers ^= 1 << t;
                self.catalog(1);
            }
            Action::ResetFilters if self.page == Page::HubMaps => {
                self.browse.tiers = 0;
                self.live.query.clear();
                self.catalog(1);
            }
            Action::Tier(t) if t <= 8 => {
                self.tiers ^= 1 << t;
                self.filter_maps();
            }
            Action::Tier(_) => {}
            Action::ResetFilters => {
                self.tiers = 0;
                self.filter = None;
                self.search.clear();
                self.filter_maps();
            }
            Action::Steam => self.steam_action()?,
            Action::Go => return self.go(),
            Action::Quit => return Ok(Intent::Quit),
            Action::Console if self.has_session() => return Ok(Intent::Console),
            Action::Console => self.open_console(true),
            Action::Volume(channel, percent) => {
                self.options.profile.update(|c| {
                    *channel.slider(&mut c.audio) = percent;
                    Ok(())
                })?;
                self.changed_audio(channel);
                self.message(format!("{}  {}%", channel.label(), percent));
            }
            Action::Mute(channel) => {
                self.options.profile.update(|c| {
                    channel.toggle(&mut c.audio);
                    Ok(())
                })?;
                self.changed_audio(channel);
            }
            Action::Refresh if matches!(self.page, Page::HubMaps | Page::Ranks) => {
                self.request_table()
            }
            Action::Refresh => self.refresh(),
            Action::Search => {
                self.replace = true;
                self.bind_focus = self.page == Page::Binds;
            }
            Action::Clear => {
                if self.page == Page::Binds {
                    self.bind_query.clear();
                    self.rebuild_binds();
                } else if self.page == Page::Ranks {
                    self.browse.jump.clear();
                } else if self.page.search_maps() {
                    self.live.query.clear();
                    self.request_table();
                } else if self.page == Page::Maps {
                    self.search.clear();
                    self.filter_maps();
                } else {
                    self.direct.clear();
                    self.refresh();
                }
                self.note = None;
            }
            Action::Filter(mode) => {
                self.filter = mode;
                self.filter_maps();
            }
            Action::Directory(directory) => {
                if !self.directory_page() {
                    self.visit(Page::Favorites);
                }
                self.directory = directory;
                self.selected = 0;
                self.offset = 0;
                self.refresh();
            }
            Action::Add => {
                self.direct.clear();
                self.visit(Page::Connect);
            }
            Action::ToggleFavorite => {
                let addr = self
                    .direct_address()
                    .context("Enter a valid server address and wait for DNS")?;
                self.toggle(Endpoint {
                    address: addr,
                    name: String::new(),
                })?;
            }
            Action::Favorite(i) => {
                let entry = self.endpoints().get(i).context("Select a server")?.clone();
                self.toggle(entry)?;
            }
            Action::Row(i) => {
                ensure!(i < self.count(), "Selection changed");
                self.selected = i;
                let double = self
                    .last_click
                    .is_some_and(|(j, at)| j == i && at.elapsed() < Duration::from_millis(380));
                self.last_click = Some((i, Instant::now()));
                if double {
                    return self.go();
                }
            }
            Action::Scroll(n) => self.shift(n * self.visible as isize),
            Action::Setting(i) => {
                self.selected = i;
                let setting = *self
                    .section
                    .fields(&self.options)
                    .get(i)
                    .context("Unknown setting")?;
                return self.setting(setting);
            }
            Action::Section(section) => {
                self.visit(if section == Section::Binds {
                    Page::Binds
                } else {
                    Page::Settings
                });
                self.section = section;
            }
            Action::Slider(field) => {
                let [x, _, w, _] = self
                    .hits
                    .iter()
                    .find(|h| h.action == a)
                    .context("Unknown slider")?
                    .bounds;
                self.drag = Some((field, x, w));
                self.slide()?;
            }
            Action::Conflict(swap) => {
                let key = self.conflict.context("No binding conflict")?;
                self.commit_bind(Some(key), swap)?;
            }
            Action::Choice(field, index) => {
                self.set_value(field, index)?;
                self.bound();
            }
            Action::Bind(i) | Action::AddBind(i) => {
                self.adding = matches!(a, Action::AddBind(_));
                self.bind_focus = false;
                ensure!(i < self.rows.len(), "Unknown bind");
                self.selected = i;
                self.capture = Some(i);
                self.note = None;
            }
            Action::Resume => return Ok(Intent::Resume),
            Action::Disconnect => return Ok(Intent::Disconnect),
            Action::Zones => return Ok(Intent::Zones),
            Action::Palette => self.palette(false),
            Action::Quick(i) => {
                let entry = self
                    .palette
                    .as_ref()
                    .and_then(|p| p.results.get(i))
                    .copied()
                    .context("No matching action")?;
                let palette = self.palette.take();
                self.invalidate_geometry();
                let intent = self.act(entry.action)?;
                // Delay removal until the command passes Run Protection.
                if intent.protected() && self.has_session() {
                    self.palette = palette;
                } else if !matches!(entry.action, Action::Browse(BrowseAction::Result(_))) {
                    self.browse.close_palette();
                }
                return Ok(intent);
            }
            Action::Preference(section, i) => {
                self.visit(if section == Section::Binds {
                    Page::Binds
                } else {
                    Page::Settings
                });
                self.section = section;
                self.selected = i;
                self.bound();
                if let Some(&field) = section.fields(&self.options).get(i)
                    && !field.toggle()
                {
                    return self.setting(field);
                }
            }
            Action::Hub(i) => {
                return Self::connect_hub(self.hubs.get(i).context("Unknown hub")?.address);
            }
            Action::Local(i) => {
                ensure!(i < self.maps.files().len(), "No local map");
                self.search.clear();
                self.filter = None;
                self.tiers = 0;
                self.visit(Page::Maps);
                self.selected = i;
                self.bound();
            }
            Action::World(to) => return Ok(Intent::Navigate(to)),
            Action::Choose(i) => return self.choose_row(i),
            Action::Board { style, forward } => return self.rotate_board(style, forward),
            Action::Browse(a) => return self.browsing(a),
            Action::Tool(a) => return self.tool_action(a),
            Action::Ask(choice) => return self.choose(choice),
            Action::Command(cmd) => return overlay::command(cmd),
            Action::Style(style)
                if self.tool() == Some(Tool::Styles) && style == self.live.style =>
            {
                return Ok(Intent::Resume);
            }
            Action::Style(style) => return overlay::command(&format!("!style {}", style.label())),
            Action::Studio => return Ok(Intent::Studio),
            Action::Defaults => self.confirm(Confirm::Bindings),
        }
        Ok(Intent::None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};
    use winit::keyboard::KeyCode::*;

    #[test]
    fn official_directory_and_hostname_direct_connect_preserve_the_host_until_loading() -> Result<()>
    {
        let mut menu =
            Lobby::new(Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.unwrap());
        assert_eq!(menu.endpoints().len(), OFFICIAL.len());
        assert!(menu.resolving());
        for (i, h) in OFFICIAL.into_iter().enumerate() {
            assert_eq!(menu.endpoints()[i].name, h.name);
            let link = Link {
                address: h.endpoint()?,
                route: LinkRoute::Hub,
            };
            assert_eq!(menu.action(Action::Connect(i)), Intent::Link(link));
            menu.action(Action::Favorite(i));
            assert!(menu.favorite(h.address()));
            assert_eq!(menu.endpoints().len(), OFFICIAL.len());
            menu.open(Page::Connect);
            menu.insert(&link.address.to_string());
            assert!(menu.resolving());
            assert_eq!(menu.key(Enter, None, false), Intent::Link(link));
            menu.open(Page::Home);
        }
        let surf = OFFICIAL[0];
        let bhop = OFFICIAL[1];
        assert!(!menu.same_hub(surf.endpoint()?));
        menu.live.current_hub = true;
        menu.options.connect = Some(surf.address());
        assert!(menu.same_hub(surf.endpoint()?));
        assert!(menu.same_hub(Target::Ip(surf.address())));
        assert!(!menu.same_hub(bhop.endpoint()?));
        let rotated: SocketAddr = "203.0.113.10:27025".parse()?;
        menu.options.profile.bind_official_test(surf, rotated)?;
        menu.options.connect = Some(rotated);
        assert!(menu.same_hub(surf.endpoint()?));
        assert!(menu.same_hub(Target::Ip(surf.address())));
        assert!(!menu.same_hub(bhop.endpoint()?));
        menu.live.current_hub = false;
        menu.options.connect = None;
        menu.open(Page::Connect);
        menu.insert("localhost:27025");
        assert!(menu.resolving() && menu.wake_after().is_some());
        assert!(menu.direct_address().is_none());
        let end = Instant::now() + Duration::from_secs(5);
        while menu.resolving() && Instant::now() < end {
            menu.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            menu.direct_address()
                .is_some_and(|a| a.ip().is_loopback() && a.port() == 27025)
        );
        assert!(menu.pending);
        menu.action(Action::Clear);
        menu.insert("127.0.0.1:12345");
        assert!(!menu.resolving());
        assert_eq!(menu.go()?, Intent::Connect("127.0.0.1:12345".parse()?));
        Ok(())
    }

    #[test]
    fn shell_navigation_preserves_context_and_cannot_quit_by_escape() -> Result<()> {
        let mut m = Lobby::new(
            Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.context("options")?,
        );
        assert!(m.directory_page() && m.root());
        m.action(Action::Open(Page::Maps));
        m.action(Action::Section(Section::Video));
        m.palette(false);
        m.key(PageDown, None, false);
        assert_eq!(m.palette.as_ref().unwrap().selected, 8);
        m.key(PageUp, None, false);
        assert_eq!(m.palette.as_ref().unwrap().selected, 0);
        for page in [Page::Settings, Page::Maps, Page::Home, Page::Home] {
            assert_eq!(m.key(Escape, None, false), Intent::None);
            assert_eq!(m.page, page);
        }
        m.live.map = Some("surf_test".try_into()?);
        m.open(Page::Maps);
        m.action(Action::Section(Section::Game));
        assert_eq!(m.key(Escape, None, false), Intent::None);
        assert_eq!(m.page, Page::Maps);
        assert_eq!(m.key(Escape, None, false), Intent::Resume);
        assert_eq!(m.key(KeyQ, None, false), Intent::None);
        assert_eq!(m.action(Action::Quit), Intent::Quit);
        m.palette(true);
        m.insert("quit");
        assert_eq!(m.key(Enter, None, false), Intent::Quit);
        Ok(())
    }

    #[test]
    fn a_single_editor_moves_between_menu_and_play_with_history_and_cursor() -> Result<()> {
        use winit::keyboard::KeyCode::*;
        let mut lobby =
            Lobby::new(Options::parse(vec!["--no-config".into(), "--no-game".into()])?.unwrap());
        lobby.open_console(true);
        lobby.insert("clear");
        assert_eq!(lobby.key(Enter, None, false), Intent::None);
        lobby.insert("café");
        lobby.key(ArrowLeft, None, false);
        let mut ui = Interface::default();
        ui.message("ready");
        lobby.attach_console(&mut ui);
        assert!(lobby.menu_input.is_none());
        assert_eq!(ui.text.spans(), ("caf", "é", false));
        ui.text.history(ArrowUp);
        assert_eq!(ui.text.input.as_str(), "clear");
        ui.text.history(ArrowDown);
        assert_eq!(ui.text.input.as_str(), "café");
        ui.text.remember(Text::from("!p")?);
        lobby.detach_console(&mut ui);
        lobby.open_console(true);
        assert_eq!(lobby.input_mode(false), ModalInput::Pointer);
        assert_eq!(lobby.input_mode(true), ModalInput::Text);
        lobby.key(ArrowUp, None, false);
        assert_eq!(lobby.console().unwrap().input.as_str(), "!p");
        assert!(
            lobby
                .console()
                .unwrap()
                .log
                .iter()
                .any(|line| line.as_str() == "ready")
        );
        lobby.key(ArrowUp, None, false);
        assert_eq!(lobby.console().unwrap().input.as_str(), "clear");
        Ok(())
    }

    #[test]
    fn quick_height_cycles_only_the_active_editor() -> Result<()> {
        let mut lobby =
            Lobby::new(Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.unwrap());
        let before = lobby.options.profile.data.hud.options;
        for (panel, original) in [
            (ClientModal::Chat, before.chat_height),
            (ClientModal::Console, before.console_height),
        ] {
            let second = lobby.cycle_height(panel)?;
            let third = lobby.cycle_height(panel)?;
            assert!(second != original && second != third && third != original);
            assert_eq!(lobby.cycle_height(panel)?, original);
            lobby.open_console(true);
            assert!(lobby.console().is_some());
            assert_eq!(lobby.input_mode(true), ModalInput::Text);
            lobby.open_console(false);
            assert_eq!(lobby.options.profile.data.hud.options, before);
        }
        Ok(())
    }

    #[test]
    fn only_a_known_favorite_can_skip_link_consent_in_lobby() -> Result<()> {
        use crate::link::Link;
        let link = Link::parse("carve://v1/watch/127.0.0.1:27025/1200")?;
        let mut lobby = Lobby::new(
            Options::parse(vec![
                "--no-config".into(),
                "--no-cfg".into(),
                link.to_string().into(),
            ])?
            .unwrap(),
        );
        assert_eq!(lobby.invitation(link, true), Intent::None);
        assert!(lobby.options.connect.is_none());
        assert_eq!(lobby.key(Backquote, None, false), Intent::None);
        assert_eq!(lobby.key(Escape, None, false), Intent::None);
        assert!(lobby.dialog.is_none());
        assert_eq!(lobby.invitation(link, true), Intent::None);
        assert_eq!(lobby.key(Enter, None, false), Intent::Link(link));
        lobby.options.profile.data.favorites.push(Endpoint {
            name: "Example".into(),
            address: link.address.literal().unwrap(),
        });
        assert_eq!(lobby.invitation(link, true), Intent::Link(link));
        lobby.live.map = Some(Text::from("surf_test")?);
        assert_eq!(lobby.invitation(link, true), Intent::None);
        assert_eq!(lobby.key(Escape, None, false), Intent::Resume);
        let remote = Link::parse("carve://v1/channel/club.example:27025/900")?;
        lobby.live.map = None;
        assert_eq!(lobby.invitation(remote, false), Intent::None);
        assert!(matches!(lobby.dialog, Some(SystemDialog::Invite {link, ..}) if link == remote));
        assert_eq!(lobby.key(Escape, None, false), Intent::None);
        assert!(
            Options::parse(vec![
                link.to_string().into(),
                "--command".into(),
                "quit".into()
            ])
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn local_search_filters_and_console_work_with_case_sensitive_files() -> Result<()> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!("browser-test-{}", std::process::id()));
        fs::create_dir(&dir)?;
        for name in ["surf_A.BSP", "surf_b.bsp", "bhop_a.bsp", "unrelated.txt"] {
            fs::write(dir.join(name), [])?;
        }
        let options = Options::parse(vec![
            "--no-config".into(),
            "--no-cfg".into(),
            "--maps-dir".into(),
            dir.clone().into(),
        ])?
        .context("missing options")?;
        let mut l = Lobby::new(options);
        assert_eq!(l.maps.files().len(), 3);
        assert!(matches!(
            l.key(Enter, None, false),
            Intent::Link(Link {
                route: LinkRoute::Hub,
                ..
            })
        ));
        l.key(KeyP, None, false);
        assert_eq!(l.page, Page::Maps);
        l.key(ArrowRight, None, false);
        assert_eq!(l.count(), 2);
        l.insert("_a");
        assert_eq!(l.count(), 1);
        assert_eq!(
            l.key(Enter, None, false),
            Intent::Map(Text::from("surf_A").unwrap())
        );
        l.options.select_local("SURF_A")?;
        assert_eq!(l.options.path, Some(dir.join("surf_A.BSP")));
        l.key(Escape, None, false);
        assert_eq!(l.count(), 2);
        l.key(Escape, None, false);
        assert_eq!(l.page, Page::Home);
        l.key(Backquote, None, false);
        l.insert("connect 127.0.0.1:27025");
        assert_eq!(
            l.key(Enter, None, false),
            Intent::Connect("127.0.0.1:27025".parse()?)
        );
        fs::remove_dir_all(&dir)?;
        Ok(())
    }

    #[test]
    fn editing_preferences_swaps_keys_and_preserves_a_prior_saved_address() -> Result<()> {
        let options = Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?
            .context("missing options")?;
        let mut l = Lobby::new(options);
        l.open(Page::Connect);
        l.insert("[::1]:27025");
        l.key(KeyF, None, true);
        assert_eq!(l.options.profile.data.favorites.len(), 1);
        assert_eq!(l.endpoints().len(), 1 + OFFICIAL.len());
        let addr = "[::1]:27025".parse()?;
        l.joined(addr, "Example");
        l.action(Action::Section(Section::Controls));
        l.action(Action::Setting(0));
        l.insert("1.85");
        l.key(Enter, None, false);
        assert_eq!(l.options.binds.sensitivity, 1.85);
        l.action(Action::Setting(0));
        l.insert("NaN");
        l.key(Enter, None, false);
        assert_eq!(l.options.binds.sensitivity, 1.85);
        assert!(l.note.as_ref().is_some_and(|(_, error)| *error));
        l.key(Escape, None, false);
        l.key(KeyB, None, false);
        assert_eq!(l.page, Page::Binds);
        l.key(Enter, None, false);
        l.key(KeyD, None, false);
        assert_eq!(l.conflict, Some(Key::code(KeyD)));
        assert_eq!(l.options.binds.labels()[0], "W");
        l.key(KeyS, None, false);
        assert_eq!(
            l.options.binds.labels(),
            ["D", "A", "S", "W", "SPACE", "CTRL"]
        );
        assert_eq!(
            l.options.profile.data.bindings()?.pairs(),
            l.options.binds.pairs()
        );
        assert_eq!(l.options.profile.data.recent[0].address, addr);
        assert!(l.favorite(addr));
        assert_eq!(l.action(Action::Favorite(0)), Intent::None);
        assert!(!l.favorite(addr));
        Ok(())
    }
}
