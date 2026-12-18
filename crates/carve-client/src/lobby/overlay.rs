//! Local navigation and a read-only projection of the two CRV18
//! directories. Refreshing this model never opens a page or grabs focus.
use super::*;
use crate::{game::Game, interface::Interface};
use carve_net::{
    menu::{Choice, Kind, Selector, Sheet},
    world::{CAN_CREATE_VIP, DirectoryRow, Navigate, flags},
};
use carve_sim::{Style, game::Stance};
use std::fmt::Write;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    Solo,
    #[default]
    Party,
    Invite,
}
impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Solo => "Solo",
            Self::Party => "Friends & Party",
            Self::Invite => "Invite Only",
        }
    }
    fn token(self) -> &'static str {
        match self {
            Self::Solo => "solo",
            Self::Party => "party",
            Self::Invite => "invite",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Play,
    Ranks,
    Practice,
    Settings,
}
impl Tab {
    pub const ALL: [Self; 4] = [Self::Play, Self::Ranks, Self::Practice, Self::Settings];
    pub fn page(self) -> Page {
        match self {
            Self::Play => Page::Home,
            Self::Ranks => Page::Ranks,
            Self::Practice => Page::Practice,
            Self::Settings => Page::Settings,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Play => "Play",
            Self::Ranks => "Ranks",
            Self::Practice => "Practice",
            Self::Settings => "Settings",
        }
    }
}
impl Page {
    pub fn tab(self) -> Tab {
        match self {
            Self::Ranks => Tab::Ranks,
            Self::Practice | Self::Sheet(Kind::Styles | Kind::Ssj | Kind::Saves) => Tab::Practice,
            Self::Settings | Self::Binds => Tab::Settings,
            _ => Tab::Play,
        }
    }
    pub fn table(self) -> Option<Kind> {
        Some(match self {
            Self::Ranks => Kind::Records,
            Self::Practice => Kind::Saves,
            Self::RoomMaps => Kind::RoomMaps,
            Self::HubMaps => Kind::Maps,
            Self::Unfinished => Kind::Unfinished,
            Self::Sheet(k) => k,
            _ => return None,
        })
    }
    pub fn search_maps(self) -> bool {
        matches!(self, Self::HubMaps | Self::RoomMaps | Self::Unfinished)
    }
    pub fn from_command(cmd: &str) -> Option<Self> {
        if cmd.starts_with("say ") && !cmd.starts_with("say !") && !cmd.starts_with("say /") {
            return None;
        }
        let line = cmd
            .strip_prefix("say ")
            .unwrap_or(cmd)
            .trim()
            .trim_start_matches(['!', '/']);
        let line = line.strip_prefix("sm_").unwrap_or(line);
        let (op, query) = line.split_once(' ').unwrap_or((line, ""));
        let mut op = Text::from(op).ok()?;
        op.make_ascii_lowercase();
        Some(match op.as_str() {
            "wr" | "top" | "maptop" if query.is_empty() => Self::Ranks,
            "style" | "styles" if query.is_empty() => Self::Sheet(Kind::Styles),
            "ssj" if query.is_empty() => Self::Sheet(Kind::Ssj),
            "maps" | "maplist" => Self::HubMaps,
            "unfinished" | "mapsleft" => Self::Unfinished,
            "room" if query.is_empty() => Self::Rooms,
            "roommaps" => Self::RoomMaps,
            "saves" if query.is_empty() => Self::Practice,
            _ if query == "menu" => Self::Sheet(Kind::Extension),
            _ => return None,
        })
    }
}

pub struct Destination {
    pub row: DirectoryRow,
    pub current: bool,
    pub locked: bool,
    pub to: Option<Navigate>,
}

#[derive(Default)]
pub struct Overlay {
    pub worlds: Vec<Destination>,
    pub party: Vec<carve_net::world::Member>,
    pub room_owner: bool,
    pub solo: bool,
    pub entitled: bool,
    pub scope: Scope,
    pub switch_map: bool,
    pub recipient: Text,
    pub invite_ready: bool,
    pub map: Text,
    pub current_hub: bool,
    pub extension: bool,
    pub stance: Stance,
    pub style: Style,
    pub origin: Selector,
    pub tool: carve_sim::Weapon,
    pub hidden: bool,
    pub noclip: bool,
    pub hold: Option<f32>,
    pub sheet: Option<Box<Sheet>>,
    pub query: Text,
    pub request: Option<Text>,
    pub previous: Option<u32>,
    pub epoch: u32,
}

impl Overlay {
    pub fn rows(&self, rooms: bool) -> impl Iterator<Item = (usize, &Destination)> {
        self.worlds
            .iter()
            .enumerate()
            .filter(move |(_, w)| (w.row.flags & flags::CHANNEL == 0) == rooms)
    }
    pub fn sync(&mut self, g: &Game, ui: &Interface) {
        let h = g.view.hud;
        self.stance = g.stance();
        self.extension = g.sheet().is_some_and(|s| s.kind == Kind::Extension);
        self.map = Text::from(&g.arena.name).unwrap_or_default();
        self.style = g.view.player.style;
        self.origin = Selector {
            style: self.style,
            track: h.track,
            stage: if h.single_stage { h.stage } else { 0 },
        };
        self.tool = g.view.player.equipment.active;
        self.noclip = g.view.player.mode == carve_sim::MoveMode::Noclip;
        self.hidden = h.hidden;
        self.hold = ui.protection.progress(Instant::now());
        self.invite_ready = ui
            .invite
            .is_some_and(|(_, at)| at.elapsed() < Duration::from_secs(118));
        self.directory(g.view.world_epoch, g.hub(), g.personal());
    }
    pub(crate) fn directory(
        &mut self,
        epoch: u32,
        hub: Option<&carve_net::world::HubSummary>,
        personal: Option<&carve_net::world::Personal>,
    ) {
        self.worlds.clear();
        self.party.clear();
        self.current_hub = hub.is_some();
        let caps = personal.map_or(0, |p| p.viewer_caps);
        self.entitled = caps & CAN_CREATE_VIP != 0;
        self.room_owner = false;
        self.solo = false;
        if let Some(p) = personal {
            self.party.extend_from_slice(&p.party);
        }
        let public = hub.into_iter().flat_map(|h| h.worlds.iter());
        let private = personal.into_iter().flat_map(|p| p.private_worlds.iter());
        for (index, row) in public.chain(private).enumerate() {
            if row.flags & flags::PRIVATE != 0 && row.flags & flags::OWNER != 0 {
                self.room_owner = true;
                self.solo = row.flags & flags::SOLO != 0;
            }
            self.worlds.push(Destination {
                row: row.clone(),
                current: row.epoch != 0 && row.epoch == epoch,
                locked: row.locked(index, caps),
                to: row.navigate(epoch, index, caps),
            });
        }
    }
}

impl Lobby {
    pub fn sync(&mut self, g: &mut Game, ui: &Interface) {
        if self.live.epoch != g.view.world_epoch {
            self.live.sheet = None;
            self.live.previous = None;
            self.live.epoch = g.view.world_epoch;
            if self.live.request.is_none() {
                self.request_table();
            }
        }
        self.live.sync(g, ui);
        if self.page.table().is_none() {
            return;
        }
        if let Some(line) = self.live.request.take() {
            self.live.previous = g.sheet().map(|s| s.generation);
            self.live.sheet = None;
            if let Err(e) = g.request_table(&line) {
                self.error(e);
                return;
            }
        }
        if let Some(table) = g.sheet().filter(|s| {
            Some(s.kind) == self.page.table() && Some(s.generation) != self.live.previous
        }) {
            if self
                .live
                .sheet
                .as_ref()
                .is_none_or(|old| old.generation != table.generation)
            {
                self.live.sheet = Some(Box::new(table.clone()));
                self.selected = 0;
                self.offset = 0;
                self.hover = None;
            }
        } else {
            self.live.sheet = None;
        }
    }
    pub(super) fn request_table(&mut self) {
        let op = match self.page {
            Page::Ranks => "!wr",
            Page::Practice => "!saves",
            Page::HubMaps => "!maps",
            Page::Unfinished => "!unfinished",
            Page::RoomMaps => "!roommaps",
            Page::Sheet(Kind::Ssj) => "!ssj",
            Page::Sheet(Kind::Styles) => "!styles",
            _ => return,
        };
        let mut line = Text::new();
        if self.in_game
            && write!(
                line,
                "{op} {}",
                if self.page.search_maps() {
                    self.live.query.as_str()
                } else {
                    ""
                }
            )
            .is_ok()
        {
            self.live.request = Some(line);
        }
    }
    pub fn table_command(&mut self, page: Page, cmd: Text) {
        self.open(page);
        if page.search_maps() {
            self.live.query = cmd
                .split_once(' ')
                .and_then(|(_, q)| Text::from(q).ok())
                .unwrap_or_default();
        }
        if page.table().is_some() {
            self.live.request = Some(cmd);
        }
    }

    pub(super) fn choose_row(&mut self, i: usize) -> Result<Intent> {
        match self.page {
            Page::Home | Page::Rooms => {
                let (_, dest) = self
                    .live
                    .rows(self.page == Page::Rooms)
                    .nth(i)
                    .context("No destination")?;
                if dest.current {
                    return Ok(Intent::Resume);
                }
                ensure!(!dest.locked, "Channel locked");
                Ok(Intent::Navigate(dest.to.context("Unavailable")?))
            }
            Page::Ranks => self.choose(Choice::Watch(i.try_into()?)),
            Page::RoomMaps => {
                let name = self
                    .live
                    .sheet
                    .as_ref()
                    .and_then(|s| s.maps.get(i))
                    .context("Select a certified map")?;
                self.room(name)
            }
            Page::HubMaps | Page::Unfinished if self.options.connect.is_none() => {
                let name = self
                    .live
                    .sheet
                    .as_ref()
                    .and_then(|s| s.maps.get(i))
                    .context("Select a map")?;
                Ok(Intent::Map(*name))
            }
            _ => self.choose(Choice::Pick(i.try_into()?)),
        }
    }
    pub fn room(&self, name: &str) -> Result<Intent> {
        ensure!(
            self.live.entitled && carve_net::valid_stem(name),
            "VIP access required"
        );
        let mut cmd = Text::new();
        if self.live.switch_map {
            write!(cmd, "!room map {name}")?;
        } else {
            write!(cmd, "!room {name} private {}", self.live.scope.token())?;
        }
        Ok(Intent::Command(cmd))
    }
    pub(super) fn invite(&self) -> Result<Intent> {
        let id = self
            .live
            .recipient
            .trim()
            .trim_start_matches('#')
            .parse::<u32>()
            .context("Enter a runner’s session number")?;
        ensure!(id > 0, "Invalid session");
        let mut cmd = Text::new();
        write!(cmd, "!room invite #{id}")?;
        Ok(Intent::Command(cmd))
    }
    pub(super) fn choose(&self, choice: Choice) -> Result<Intent> {
        let table = self.live.sheet.as_ref().context("Waiting for table")?;
        let ask = table.ask(choice);
        ensure!(table.accepts(ask), "Selection unavailable");
        Ok(Intent::Ask(ask, table.kind))
    }
    pub(super) fn rotate_board(&self, style: bool, forward: bool) -> Result<Intent> {
        let table = self.live.sheet.as_ref().context("No board")?;
        let Selector {
            mut track,
            mut stage,
            style: mut selected,
        } = table.board;
        let cycle = |i: usize, n: usize| {
            if forward {
                (i + 1) % n
            } else {
                (i + n - 1) % n
            }
        };
        if style {
            selected = Style::ALL[cycle(selected as usize, Style::ALL.len())];
        } else {
            let stages = usize::from(table.stages);
            let current = if track == 0 {
                usize::from(stage)
            } else {
                stages + 1 + table.bonuses.iter().position(|t| *t == track).unwrap_or(0)
            };
            let next = cycle(current, stages + 1 + table.bonuses.len());
            if next <= stages {
                track = 0;
                stage = next as u16;
            } else {
                track = table.bonuses[next - stages - 1];
                stage = 0;
            }
        }
        self.choose(Choice::Board(Selector {
            track,
            stage,
            style: selected,
        }))
    }
}

pub(super) fn command(line: &str) -> Result<Intent> {
    Ok(Intent::Command(
        Text::from(line).ok().context("Command too long")?,
    ))
}
