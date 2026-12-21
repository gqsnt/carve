//! The client owns input, presentation and interpolation. A link owns the
//! ordered command queue and the authority supplying views and menu data.
use super::names::Names;
use anyhow::{Result, bail, ensure};
use carve_net::{
    Adjust, Avatar, CourseContext, Definitions, NetworkStats, Remote, Scoreboard, ServerInfo,
    SessionId, Text, VISIBLE_PEERS, View, WorldTransition,
    auth::Resume,
    browse,
    chat::Channels,
    menu::{Ask, Sheet},
    ordered::Event,
    watch::{WatchAsk, WatchMeta, WatchSamples},
    world::{HubSummary, Navigate, Prepared},
};
use carve_plugins::Features;
use carve_server::{Local, Session};
use carve_sim::{
    Mode, Physics, UserCmd,
    game::{Map, MapState, Step, Zone},
};
use std::{collections::VecDeque, time::Duration};

pub(crate) struct InputFrame {
    pub view: View,
    pub result: Step,
    /// Prediction can run ahead of the authoritative HUD tick.
    pub input_tick: u32,
}

pub(crate) struct Update {
    pub view: View,
    pub adjust: Adjust,
    pub pacing: f64,
}

/// Ghosts and moving platforms follow one clock, sampled once per poll.
pub(crate) enum PoseClock {
    Input,
    Snapshot(f32),
}

pub(crate) trait SessionLink: Send {
    fn send_input(&mut self, map: &Map, cmd: UserCmd) -> Result<InputFrame>;
    fn seek_ready(&self) -> bool;
    fn send_command(&mut self, line: &str) -> bool;
    fn poll_view(&mut self, map: &Map, show_scores: bool) -> Result<Option<Update>>;
    fn pose_clock(&self) -> PoseClock;
    fn can_pause(&self) -> bool;
    fn committing(&self) -> bool {
        false
    }
    fn disconnect(&mut self);

    fn mode(&self) -> Mode;
    fn features(&self) -> Features;
    fn context(&self) -> Option<CourseContext>;
    fn vote_prompt(&self) -> Option<carve_net::MapVote>;
    fn watch_ask(&mut self, ask: WatchAsk) -> Result<()>;
    fn watch_meta(&self) -> Option<&WatchMeta>;
    fn watch_samples(&self) -> Option<&WatchSamples>;
    fn run_status(&self) -> Option<carve_net::results::RunStatus>;
    fn widgets(&self) -> Definitions;
    fn map_state(&self) -> Option<&MapState>;
    fn zones(&self, track: u16) -> &[Zone];
    fn zones_ready(&self, track: u16) -> bool;
    fn zones_generation(&self) -> Option<u32>;
    fn request_zones(&mut self, track: u16) -> Result<()>;
    // Catalog and pinned record pages have their own request serials,
    // including while mapless. Sheet actions below belong to a live
    // world's menu generation and never reuse a Browse row token.
    fn browse(&mut self, request: browse::Request) -> Result<()>;
    fn take_browse(&mut self) -> Option<browse::Response>;
    fn poll_menu(&mut self) -> Result<Option<View>> {
        Ok(None)
    }
    fn sheet(&self) -> Option<&Sheet>;
    fn request_table(&mut self, line: &str) -> Result<()>;
    fn ask(&mut self, ask: Ask) -> Result<()>;
    fn channels(&self) -> &Channels;
    fn subscribe(&mut self, mask: u64) -> Result<()>;
    fn notice_after(&self, seen: Option<u32>) -> Option<Event>;
    fn tools(&self) -> Option<carve_net::tools::Tools>;
    fn comparisons(&self, fraction: f32) -> [Option<Avatar>; carve_net::tools::GHOSTS];
    fn peers(&self) -> [Option<Avatar>; VISIBLE_PEERS];
    fn peer_ids(&self) -> [SessionId; VISIBLE_PEERS];
    fn session_name(&self, id: SessionId) -> Option<&str>;
    #[cfg(feature = "audio")]
    fn audio_session(&self) -> u64;

    // Optional services. A practice world changes maps in-process, while
    // a Hub offers an authenticated Prepare / Commit transition.
    fn changing_to(&self) -> Option<&str> {
        None
    }
    fn server_info(&self) -> Option<&ServerInfo> {
        None
    }
    fn network(&self) -> Option<(NetworkStats, Duration)> {
        None
    }
    fn scores(&self) -> Option<&Scoreboard> {
        None
    }
    fn turn_scores(&mut self, _forward: bool) {}
    fn status(&self) -> Option<browse::Status> {
        None
    }
    fn into_remote(self: Box<Self>) -> Option<Remote> {
        None
    }
    fn hub(&self) -> Option<&HubSummary> {
        None
    }
    fn navigate(&mut self, _to: Navigate) -> Result<()> {
        Ok(())
    }
    fn resume(&self) -> Option<&Resume> {
        None
    }
    fn transition(&self) -> Option<WorldTransition> {
        None
    }
    fn prepared(&mut self, _reply: Prepared) -> Result<()> {
        Ok(())
    }
    fn poll_commit(
        &mut self,
        _map: &Map,
        _offer: WorldTransition,
    ) -> Result<Option<(Physics, View)>> {
        bail!("no Hub connection")
    }

    #[cfg(any(test, feature = "qualification"))]
    fn loading_replay(&self) -> bool {
        false
    }
    #[cfg(any(test, feature = "qualification"))]
    fn flush(&mut self) -> Result<Option<View>> {
        Ok(None)
    }
    #[cfg(test)]
    fn fixture_local(&mut self) -> Result<&mut Local> {
        bail!("this fixture requires local practice")
    }
}

const CAPACITY: usize = 16;
fn queue(commands: &mut VecDeque<Text>, line: &str) -> bool {
    if line.trim().is_empty() || line.chars().any(char::is_control) || commands.len() >= CAPACITY {
        return false;
    }
    let Some(text) = outbound_text(line) else {
        return false;
    };
    commands.push_back(text);
    true
}

struct Practice {
    local: Local,
    previous: [Option<Avatar>; carve_net::tools::GHOSTS],
    menu_change: bool,
    commands: VecDeque<Text>,
}

pub(super) fn practice(local: Local) -> Box<dyn SessionLink> {
    Box::new(Practice {
        local,
        previous: Default::default(),
        menu_change: false,
        commands: VecDeque::with_capacity(CAPACITY),
    })
}

impl Practice {
    fn extra(&self) -> [Option<Avatar>; carve_net::tools::GHOSTS] {
        self.local
            .server
            .session(self.local.id())
            .map(Session::comparison_poses)
            .unwrap_or_default()
    }
    fn target(&self) -> Option<&Session> {
        let local = &self.local;
        local
            .server
            .focus(local.id())
            .or_else(|| local.server.session(local.id()))
    }
}

impl SessionLink for Practice {
    fn seek_ready(&self) -> bool {
        self.commands.is_empty()
    }
    fn watch_ask(&mut self, ask: WatchAsk) -> Result<()> {
        self.local.watch_ask(ask);
        Ok(())
    }
    fn watch_meta(&self) -> Option<&WatchMeta> {
        self.local.watch_meta()
    }
    fn watch_samples(&self) -> Option<&WatchSamples> {
        self.local.watch_samples()
    }

    fn send_input(&mut self, _map: &Map, cmd: UserCmd) -> Result<InputFrame> {
        self.previous = self.extra();
        let frame = self.local.step(cmd, self.commands.pop_front())?;
        Ok(InputFrame {
            view: frame.view,
            result: frame.result,
            input_tick: frame.view.tick,
        })
    }
    fn send_command(&mut self, line: &str) -> bool {
        queue(&mut self.commands, line)
    }
    fn poll_view(&mut self, _map: &Map, _show_scores: bool) -> Result<Option<Update>> {
        // Input and authority advance together in-process.
        Ok(None)
    }
    fn pose_clock(&self) -> PoseClock {
        PoseClock::Input
    }
    fn can_pause(&self) -> bool {
        true
    }
    fn disconnect(&mut self) {}
    fn mode(&self) -> Mode {
        self.local.server.host.setup().mode
    }
    fn features(&self) -> Features {
        self.local.server.host.setup().features
    }
    fn context(&self) -> Option<CourseContext> {
        self.local.server.course_context(self.local.id())
    }
    fn vote_prompt(&self) -> Option<carve_net::MapVote> {
        let viewer = self.local.server.session(self.local.id())?;
        self.local.server.vote_prompt(viewer.runner.id)
    }
    fn run_status(&self) -> Option<carve_net::results::RunStatus> {
        Some(
            self.local
                .server
                .session(self.local.id())?
                .run_status(self.local.server.world_epoch),
        )
    }
    fn widgets(&self) -> Definitions {
        self.target()
            .map_or_else(Default::default, Session::widget_definitions)
    }
    fn map_state(&self) -> Option<&MapState> {
        Some(self.target()?.runner.view_io())
    }
    fn zones(&self, track: u16) -> &[Zone] {
        self.local
            .server
            .host
            .courses()
            .track(track)
            .map_or(&[], |c| &c.zones)
    }
    fn zones_ready(&self, _track: u16) -> bool {
        true
    }
    fn zones_generation(&self) -> Option<u32> {
        None
    }
    fn request_zones(&mut self, _track: u16) -> Result<()> {
        Ok(())
    }
    fn browse(&mut self, request: browse::Request) -> Result<()> {
        self.local.browse(request)
    }
    fn take_browse(&mut self) -> Option<browse::Response> {
        self.local.take_browse()
    }
    fn poll_menu(&mut self) -> Result<Option<View>> {
        let v = self.local.poll_menu()?;
        if std::mem::take(&mut self.menu_change) || v.is_some() {
            self.previous = self.extra();
            return self.local.view().map(Some);
        }
        Ok(None)
    }
    fn sheet(&self) -> Option<&Sheet> {
        self.local.server.session(self.local.id())?.sheet()
    }
    fn request_table(&mut self, line: &str) -> Result<()> {
        // Reading a table must not advance a paused simulation.
        self.menu_change = true;
        self.local.server.command(self.local.id(), line)
    }
    fn ask(&mut self, ask: Ask) -> Result<()> {
        self.local.server.ask(self.local.id(), ask)
    }
    fn channels(&self) -> &Channels {
        &self.local.server.channels
    }
    fn subscribe(&mut self, mask: u64) -> Result<()> {
        if let Some(s) = self.local.server.session_mut(self.local.id()) {
            s.subscribe(mask);
        }
        Ok(())
    }
    fn notice_after(&self, seen: Option<u32>) -> Option<Event> {
        self.local
            .server
            .session(self.local.id())?
            .event_after(seen)
    }
    fn tools(&self) -> Option<carve_net::tools::Tools> {
        Some(self.local.server.session(self.local.id())?.tools())
    }
    fn comparisons(&self, fraction: f32) -> [Option<Avatar>; carve_net::tools::GHOSTS] {
        let next = self.extra();
        std::array::from_fn(|i| {
            next[i].map(|b| self.previous[i].map_or(b, |a| a.between(b, fraction)))
        })
    }
    fn peers(&self) -> [Option<Avatar>; VISIBLE_PEERS] {
        if self.local.server.online() <= 1 {
            return [None; VISIBLE_PEERS];
        }
        let mut people = self.local.server.peers().poses;
        if let Some(me) = people.get_mut(self.local.id()) {
            *me = None;
        }
        people
    }
    fn peer_ids(&self) -> [SessionId; VISIBLE_PEERS] {
        if self.local.server.online() > 1 {
            self.local.server.peers().occupants
        } else {
            Default::default()
        }
    }
    fn session_name(&self, id: SessionId) -> Option<&str> {
        let world = &self.local.server;
        Some(&world.session(world.lookup(id)?)?.runner.name)
    }
    #[cfg(feature = "audio")]
    fn audio_session(&self) -> u64 {
        self.local
            .server
            .session(self.local.id())
            .map_or(0, |s| u64::from(s.session.0))
    }
    fn changing_to(&self) -> Option<&str> {
        self.local.server.host.requested_change()
    }
    #[cfg(any(test, feature = "qualification"))]
    fn loading_replay(&self) -> bool {
        self.local
            .server
            .session(self.local.id())
            .is_some_and(|s| s.runner.replay_in_flight())
    }
    #[cfg(any(test, feature = "qualification"))]
    fn flush(&mut self) -> Result<Option<View>> {
        self.local.server.flush_records()?;
        self.local.view().map(Some)
    }
    #[cfg(test)]
    fn fixture_local(&mut self) -> Result<&mut Local> {
        Ok(&mut self.local)
    }
}

struct Online {
    remote: Remote,
    commands: VecDeque<Text>,
    names: Names,
    fraction: f32,
}

pub(super) fn online(remote: Remote) -> Box<dyn SessionLink> {
    Box::new(Online {
        remote,
        commands: VecDeque::with_capacity(CAPACITY),
        names: Names::new(),
        fraction: 1.,
    })
}

impl SessionLink for Online {
    fn seek_ready(&self) -> bool {
        self.commands.is_empty() && self.remote.client.waiting_lines() == 0
    }
    fn watch_ask(&mut self, ask: WatchAsk) -> Result<()> {
        self.remote.watch_ask(ask)
    }
    fn watch_meta(&self) -> Option<&WatchMeta> {
        self.remote.watch_meta()
    }
    fn watch_samples(&self) -> Option<&WatchSamples> {
        self.remote.watch_samples()
    }

    fn send_input(&mut self, map: &Map, cmd: UserCmd) -> Result<InputFrame> {
        let line = if self.remote.client.waiting_lines() < 8 {
            self.commands.pop_front()
        } else {
            None
        };
        let result = self.remote.step(map, cmd, line)?;
        Ok(InputFrame {
            view: self.remote.view(),
            result,
            input_tick: self.remote.client.current.tick,
        })
    }
    fn send_command(&mut self, line: &str) -> bool {
        queue(&mut self.commands, line)
    }
    fn poll_view(&mut self, map: &Map, show_scores: bool) -> Result<Option<Update>> {
        let r = &mut self.remote;
        let adjust = r.poll(map)?;
        self.fraction = (r.age().as_secs_f32() / r.physics.rate.dt()).min(1.);
        let view = r.view();
        if r.transition().is_none() {
            if let Some(page) = self.names.observe(r.scores(), view.focus, show_scores) {
                r.score_page(page)?;
            } else if show_scores || view.hud.watching.is_some() {
                r.request_scores()?;
            }
        }
        Ok(Some(Update {
            view,
            adjust,
            pacing: r.client.pacing(),
        }))
    }
    fn pose_clock(&self) -> PoseClock {
        PoseClock::Snapshot(self.fraction)
    }
    fn can_pause(&self) -> bool {
        false
    }
    fn committing(&self) -> bool {
        self.remote.committing()
    }
    fn disconnect(&mut self) {
        self.remote.disconnect()
    }
    fn mode(&self) -> Mode {
        self.remote.info.mode
    }
    fn features(&self) -> Features {
        let info = &self.remote.info;
        Features {
            zones: info.has(ServerInfo::ZONES),
            practice: info.has(ServerInfo::PRACTICE),
            replays: info.has(ServerInfo::REPLAYS),
            mapvote: info.has(ServerInfo::MAPVOTE),
        }
    }
    fn context(&self) -> Option<CourseContext> {
        self.remote.context().copied()
    }
    fn vote_prompt(&self) -> Option<carve_net::MapVote> {
        self.remote.vote_prompt()
    }
    fn run_status(&self) -> Option<carve_net::results::RunStatus> {
        self.remote.run_status()
    }
    fn widgets(&self) -> Definitions {
        self.remote.widgets().clone()
    }
    fn map_state(&self) -> Option<&MapState> {
        Some(&self.remote.client.current.io)
    }
    fn zones(&self, track: u16) -> &[Zone] {
        self.remote.zones(track)
    }
    fn zones_ready(&self, track: u16) -> bool {
        self.remote.zones_ready(track)
    }
    fn zones_generation(&self) -> Option<u32> {
        Some(self.remote.zones_generation())
    }
    fn request_zones(&mut self, track: u16) -> Result<()> {
        self.remote.request_zones(track)
    }
    fn browse(&mut self, request: browse::Request) -> Result<()> {
        self.remote.browse(request)
    }
    fn take_browse(&mut self) -> Option<browse::Response> {
        self.remote.take_browse()
    }
    fn sheet(&self) -> Option<&Sheet> {
        self.remote.sheet()
    }
    fn request_table(&mut self, line: &str) -> Result<()> {
        ensure!(self.send_command(line), "Command queue is full");
        Ok(())
    }
    fn ask(&mut self, ask: Ask) -> Result<()> {
        self.remote.ask(ask)
    }
    fn channels(&self) -> &Channels {
        self.remote.channels()
    }
    fn subscribe(&mut self, mask: u64) -> Result<()> {
        self.remote.subscribe(mask)
    }
    fn notice_after(&self, seen: Option<u32>) -> Option<Event> {
        self.remote.events().after(seen).copied()
    }
    fn tools(&self) -> Option<carve_net::tools::Tools> {
        self.remote.tools().cloned()
    }
    fn comparisons(&self, fraction: f32) -> [Option<Avatar>; carve_net::tools::GHOSTS] {
        self.remote.comparisons(fraction)
    }
    fn peers(&self) -> [Option<Avatar>; VISIBLE_PEERS] {
        self.remote.peers()
    }
    fn peer_ids(&self) -> [SessionId; VISIBLE_PEERS] {
        self.remote.peer_ids()
    }
    fn session_name(&self, id: SessionId) -> Option<&str> {
        self.names.get(id)
    }
    #[cfg(feature = "audio")]
    fn audio_session(&self) -> u64 {
        self.remote.audio_session()
    }
    fn server_info(&self) -> Option<&ServerInfo> {
        Some(&self.remote.info)
    }
    fn network(&self) -> Option<(NetworkStats, Duration)> {
        Some((self.remote.stats(), self.remote.age()))
    }
    fn scores(&self) -> Option<&Scoreboard> {
        self.remote.scores()
    }
    fn turn_scores(&mut self, forward: bool) {
        self.remote.turn_scores(forward)
    }
    fn status(&self) -> Option<browse::Status> {
        self.remote.status()
    }
    fn into_remote(self: Box<Self>) -> Option<Remote> {
        Some(self.remote)
    }
    fn hub(&self) -> Option<&HubSummary> {
        self.remote.hub()
    }
    fn navigate(&mut self, to: Navigate) -> Result<()> {
        self.remote.navigate(to)
    }
    fn resume(&self) -> Option<&Resume> {
        self.remote.resume()
    }
    fn transition(&self) -> Option<WorldTransition> {
        self.remote.transition()
    }
    fn prepared(&mut self, reply: Prepared) -> Result<()> {
        self.remote.prepared(reply)
    }
    fn poll_commit(
        &mut self,
        map: &Map,
        offer: WorldTransition,
    ) -> Result<Option<(Physics, View)>> {
        if !self.remote.poll_commit(map, offer)? {
            return Ok(None);
        }
        self.commands.clear();
        self.fraction = 1.;
        Ok(Some((self.remote.physics, self.remote.view())))
    }
}
// Legacy servers interpret "say !..." as a plugin command. Preserve literal
// client chat with the existing explicit world channel. Imported Source binds
// have already been translated to their actual plugin actions.
fn outbound_text(line: &str) -> Option<Text> {
    use carve_plugins::command::CommandTable;
    if let Ok(c) = CommandTable::parse(line)
        && c.name.as_str() == "say"
        && c.args.starts_with(['!', '/'])
    {
        let mut text = Text::from("/world ").ok()?;
        text.try_push_str(c.args).ok()?;
        return Some(text);
    }
    Text::from(line).ok()
}

#[test]
fn literal_say_never_reenters_the_server_command_parser_as_an_action() -> Result<()> {
    use carve_plugins::command::{Action, Chat, CommandTable};
    for payload in ["!p", "noclip", "noclip is fun", "/end", "!maps", "/hub !p"] {
        let line = format!("say {payload}");
        assert!(crate::options::Page::from_command(&line).is_none());
        let outbound = outbound_text(&line).unwrap();
        let parsed = CommandTable::player(&outbound)?;
        assert_eq!(parsed.action, Action::Chat(Chat::World));
        assert_eq!(parsed.args, payload);
    }
    Ok(())
}
