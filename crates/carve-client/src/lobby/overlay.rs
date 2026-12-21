//! Read-only projection of the CRV20 channel directory. Refreshing
//! the model never opens a page or grabs focus.
use super::*;
use crate::game::Game;
use carve_net::{
    menu::{Choice, Kind, Selector, Sheet},
    world::{DirectoryRow, Navigate, flags},
};
use carve_plugins::Stance;
use carve_sim::Style;
use std::fmt::Write;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Hubs,
    Local,
    Settings,
}
impl Tab {
    pub const ALL: [Self; 3] = [Self::Hubs, Self::Local, Self::Settings];
    pub fn page(self) -> Page {
        match self {
            Self::Hubs => Page::Home,
            Self::Local => Page::Maps,
            Self::Settings => Page::Settings,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Hubs => "Hubs",
            Self::Local => "Local",
            Self::Settings => "Settings",
        }
    }
}
impl Page {
    pub fn tab(self) -> Tab {
        match self {
            Self::Maps => Tab::Local,
            Self::Settings | Self::Binds => Tab::Settings,
            _ => Tab::Hubs,
        }
    }
    pub fn table(self) -> Option<Kind> {
        Some(match self {
            Self::Ranks => Kind::Records,
            Self::Practice => Kind::Saves,
            Self::HubMaps => Kind::Maps,
            Self::Sheet(k) => k,
            _ => return None,
        })
    }
    pub fn search_maps(self) -> bool {
        matches!(self, Self::HubMaps)
    }
    pub fn from_command(cmd: &str) -> Option<Self> {
        Self::from_session(&crate::interface::SessionCommand::parse(
            Text::from(cmd).ok()?,
        )?)
    }
    pub fn from_session(cmd: &crate::interface::SessionCommand) -> Option<Self> {
        use carve_plugins::command::Action;
        Some(match cmd.action() {
            Action::WorldRecord | Action::Top if cmd.args().is_empty() => Self::Ranks,
            Action::Ghost if cmd.args().is_empty() => Self::Ghosts,
            Action::Style if cmd.args().is_empty() => Self::Sheet(Kind::Styles),
            Action::Maps => Self::HubMaps,
            Action::Saves if cmd.args().is_empty() => Self::Practice,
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
    pub map: Option<Text>,
    pub current_hub: bool,
    pub status: Option<carve_net::browse::Status>,
    pub name: Text,
    pub online: u32,
    pub stance: Stance,
    pub style: Style,
    pub tool: carve_sim::Weapon,
    pub bhop: bool,
    pub hidden: bool,
    pub network: bool,
    pub tools: carve_net::tools::Tools,
    pub noclip: bool,
    pub noclip_ignore_triggers: bool,
    pub confirmation: Option<crate::interface::Confirmation>,
    pub sheet: Option<Box<Sheet>>,
    pub query: Text,
    pub request: Option<Text>,
    pub previous: Option<u32>,
    pub epoch: u32,
    pub watch: Option<crate::link::Share>,
    pub finish: Option<u64>,
    pub(super) share: Option<super::dialog::ShareRequest>,
    pub(super) copying: super::CopyState,
}

impl Overlay {
    pub fn solo(&self) -> bool {
        self.is_vip()
            && self
                .status
                .is_some_and(|s| s.place == carve_net::browse::Place::Solo)
    }
    pub fn is_vip(&self) -> bool {
        self.current_hub && self.status.is_some_and(|s| s.is_vip)
    }
    pub fn leave_label(&self) -> &'static str {
        if self.solo() {
            "Close Solo Room"
        } else {
            "Leave Channel"
        }
    }
    pub fn rows(&self) -> impl Iterator<Item = (usize, &Destination)> {
        self.worlds.iter().enumerate()
    }
    pub fn sync(&mut self, g: &Game) {
        let h = g.view.hud;
        self.name = g
            .server_info()
            .and_then(|s| Text::from(&s.name).ok())
            .unwrap_or_default();
        self.online = g.hub().map_or(0, |h| h.total);
        self.stance = g.stance();
        self.bhop = g.mode() == Mode::Bhop;
        self.map = Some(Text::from(&g.arena.name).unwrap_or_default());
        self.style = g.view.player.style;
        self.tool = g.view.player.equipment.active;
        self.noclip = g.view.player.mode == carve_sim::MoveMode::Noclip;
        self.noclip_ignore_triggers = h.noclip_ignore_triggers;
        self.hidden = h.hidden;
        self.network = g.server_info().is_some();
        self.tools = g.tools().unwrap_or_default();
        self.finish = g
            .run_status()
            .and_then(|s| s.completion)
            .filter(|f| {
                self.network
                    && g.view.hud.watching.is_none()
                    && !f.practice
                    && matches!(
                        f.outcome,
                        Some(
                            carve_net::TimerTone::PersonalBest | carve_net::TimerTone::WorldRecord
                        )
                    )
                    && self
                        .tools
                        .finish
                        .is_some_and(|(_, time)| Some(time) == f.elapsed_ns)
            })
            .map(|f| f.serial);
        self.watch = g
            .view
            .playback
            .filter(|_| {
                self.network
                    && g.watch_meta().is_some_and(|m| {
                        !matches!(m.selector, carve_net::watch::Selector::Saved(_))
                    })
            })
            .map(|p| crate::link::Share::Watch {
                epoch: g.view.view_epoch,
                tick: p.tick,
            });
        self.confirmation = g.controls.confirmation(Instant::now());
        self.status = g.status();
        self.directory(g.view.world_epoch, g.hub());
    }
    pub(crate) fn directory(&mut self, epoch: u32, hub: Option<&carve_net::world::HubSummary>) {
        self.worlds.clear();
        self.current_hub = hub.is_some();
        for row in hub.into_iter().flat_map(|h| h.worlds.iter()) {
            // Enhanced workspace lists public channel heads. Keep the
            // original directory for servers without session metadata.
            if self.status.is_some()
                && (row.flags & flags::CHANNEL == 0
                    || row.flags & (flags::RESTRICTED | flags::WATCH_ONLY) != 0)
            {
                continue;
            }
            self.worlds.push(Destination {
                row: row.clone(),
                current: row.epoch != 0 && row.epoch == epoch,
                locked: row.flags & flags::LOCKED != 0,
                to: row.navigate(epoch),
            });
        }
    }
}

impl Lobby {
    pub fn sync(&mut self, g: &mut Game) {
        if self.live.epoch != g.view.world_epoch {
            self.live.sheet = None;
            self.live.previous = None;
            self.live.epoch = g.view.world_epoch;
            if self.live.request.is_none() {
                self.request_table();
            }
        }
        let selected = self.live.tools.selected;
        if let Err(e) = g.set_ssj(self.options.profile.data.ssj) {
            self.error(e);
        }
        if let Err(e) = g.poll_menu() {
            self.error(e);
        }
        self.live.sync(g);
        self.sync_browse(g);
        if self.tool().is_some() {
            if self.tool() == Some(Tool::Checkpoints) && selected != self.live.tools.selected {
                self.selected = self.live.tools.selected.saturating_sub(1) as usize;
            }
            self.bound();
            self.live.request = None;
            return;
        }
        if self.page.table().is_none() || matches!(self.page, Page::HubMaps | Page::Ranks) {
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
        if self.tool().is_some() {
            return;
        }
        let op = match self.page {
            Page::Ranks => "!wr",
            Page::Practice => "!saves",
            Page::HubMaps => "!maps",
            Page::Sheet(Kind::Styles) => "!styles",
            _ => return,
        };
        let mut line = Text::new();
        if (self.has_session() || self.live.current_hub)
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
        if matches!(page, Page::Ranks | Page::HubMaps) {
            self.shortcut(cmd);
        }
        if page.search_maps() {
            self.live.query = carve_plugins::command::CommandTable::player(&cmd)
                .ok()
                .and_then(|command| Text::from(command.args).ok())
                .unwrap_or_default();
        }
        if page.table().is_some() && self.tool().is_none() {
            self.live.request = Some(cmd);
        }
    }

    pub(super) fn choose_row(&mut self, i: usize) -> Result<Intent> {
        match self.page {
            Page::Home => {
                let (_, dest) = self.live.rows().nth(i).context("No destination")?;
                if dest.current {
                    return Ok(Intent::Resume);
                }
                ensure!(!dest.locked, "Channel locked");
                Ok(Intent::Navigate(dest.to.context("Unavailable")?))
            }
            Page::HubMaps if self.live.sheet.is_none() => self.browsing(BrowseAction::Map(i)),
            Page::Ranks if self.live.sheet.is_none() => {
                if !self.browse.jump.trim().is_empty() {
                    return self.browsing(BrowseAction::Find);
                }
                let r = self
                    .browse
                    .records
                    .as_ref()
                    .context("Waiting for records")?;
                self.browsing(BrowseAction::Record {
                    generation: r.generation,
                    index: i.try_into()?,
                    spec: true,
                })
            }
            Page::Ranks => self.choose(Choice::Watch(i.try_into()?)),
            Page::HubMaps if self.options.connect.is_none() => {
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
    Ok(Intent::typed(
        Text::from(line).ok().context("Command too long")?,
    ))
}
