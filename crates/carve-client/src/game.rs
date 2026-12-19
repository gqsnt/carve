//! Tick and camera bridge shared by windowed and offscreen play.
mod names;
use crate::{
    input::{Bindings, Controls},
    scene::Camera,
};
use anyhow::{Result, ensure};
use carve_net::{Avatar, NetworkStats, Remote, Text, VISIBLE_PEERS, View};
use carve_server::{Arena, Local};
use carve_sim::game::Zone;
use carve_sim::{MoveMode, Physics, UserCmd, Vec3, game::Step};
use std::{collections::VecDeque, sync::Arc, time::Duration};

type Offsets = arrayvec::ArrayVec<(u32, f32), { carve_sim::game::MAX_MOVING }>;

enum Link {
    Local(Box<Local>),
    Remote(Box<Remote>),
}

/// Source of the render camera. A live target always has a logical
/// session, even when it is outside this client's visible peer slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraFeed {
    LocalRunner,
    LiveSpectate(carve_net::SessionId),
    ReplayTimeline(carve_net::ReplayTimeline),
}
pub struct Game {
    #[cfg(test)]
    pub(crate) test_card: Option<carve_net::CourseContext>,
    #[cfg(test)]
    pub(crate) test_scores: Option<Box<carve_net::Scoreboard>>,
    #[cfg(test)]
    pub(crate) test_widgets: Option<carve_net::Definitions>,
    #[cfg(test)]
    pub(crate) test_hub: Option<Box<carve_net::world::HubSummary>>,
    link: Link,
    names: names::Names,
    pub arena: Arc<Arena>,
    pub physics: Physics,
    pub controls: Controls,
    pub view: View,
    pub(crate) motion: crate::interface::telemetry::Motion,
    #[cfg(feature = "audio")]
    pub(crate) sound: Option<Box<crate::audio::Audio>>,
    pub last_input: UserCmd,
    pub last_step: Step,
    pub ticks: u64,
    pub overflows: u64,
    pub stalls: u64,
    generation: u64,
    commands: VecDeque<Text>,
    elapsed: Duration,
    interval: Duration,
    from_eye: Vec3,
    correction: Vec3,
    ghosts: [Option<Avatar>; 2],
    from_height: u16,
    from_offsets: Offsets,
    remote_fraction: f32,
}

pub(crate) fn changed_camera(a: &View, b: &View) -> bool {
    let source = |v: &View| {
        v.hud
            .watching
            .map(|w| (w.world, v.ghosts[usize::from(!w.world)].map(|g| g.cut)))
    };
    a.view_epoch != b.view_epoch
        || a.world_epoch != b.world_epoch
        || a.focus != b.focus
        || source(a) != source(b)
        || (a.player.mode == MoveMode::Noclip) != (b.player.mode == MoveMode::Noclip)
}
impl Game {
    pub fn local(link: Local, binds: Bindings) -> Result<Self> {
        let view = link.view()?;
        let cfg = link.server.host.physics();
        let arena = link.server.arena.clone();
        Ok(Self::new(
            arena,
            Link::Local(Box::new(link)),
            cfg,
            view,
            binds,
        ))
    }
    pub fn remote(arena: Arc<Arena>, remote: Remote, binds: Bindings) -> Self {
        let view = remote.view();
        let cfg = remote.physics;
        Self::new(arena, Link::Remote(Box::new(remote)), cfg, view, binds)
    }
    fn new(arena: Arc<Arena>, link: Link, physics: Physics, view: View, binds: Bindings) -> Self {
        Self {
            #[cfg(test)]
            test_card: None,
            #[cfg(test)]
            test_scores: None,
            #[cfg(test)]
            test_widgets: None,
            #[cfg(test)]
            test_hub: None,
            arena,
            names: if matches!(link, Link::Remote(_)) {
                names::Names::new()
            } else {
                Default::default()
            },
            link,
            physics,
            controls: Controls::new(binds, view.player.pitch, view.player.yaw),
            view,
            motion: crate::interface::telemetry::Motion::new(&view, &physics),
            #[cfg(feature = "audio")]
            sound: None,
            last_input: view.player.look(),
            last_step: Step::default(),
            ticks: 0,
            stalls: 0,
            overflows: 0,
            generation: 1,
            commands: VecDeque::with_capacity(16),
            elapsed: Duration::ZERO,
            interval: physics.rate.interval(),
            from_eye: view.player.eye(),
            correction: Vec3::ZERO,
            ghosts: view.ghosts,
            from_height: view.hud.watching.map_or(0, |w| w.eye),
            from_offsets: Offsets::new(),
            remote_fraction: 1.,
        }
    }

    pub fn hub(&self) -> Option<&carve_net::world::HubSummary> {
        #[cfg(test)]
        if let Some(h) = self.test_hub.as_deref() {
            return Some(h);
        }
        match &self.link {
            Link::Remote(r) => r.hub(),
            _ => None,
        }
    }
    pub fn navigate(&mut self, to: carve_net::world::Navigate) -> Result<()> {
        if let Link::Remote(r) = &mut self.link {
            r.navigate(to)?
        }
        Ok(())
    }
    pub fn resume(&self) -> Option<&carve_net::auth::Resume> {
        match &self.link {
            Link::Remote(r) => r.resume(),
            _ => None,
        }
    }
    pub fn transition(&self) -> Option<carve_net::WorldTransition> {
        match &self.link {
            Link::Remote(r) => r.transition(),
            _ => None,
        }
    }
    pub fn prepared(&mut self, reply: carve_net::world::Prepared) -> Result<()> {
        if let Link::Remote(r) = &mut self.link {
            r.prepared(reply)?;
        }
        Ok(())
    }
    #[cfg(feature = "audio")]
    pub(crate) fn bind_audio(&mut self) {
        if let Some(audio) = self.sound.as_mut() {
            let session = match &self.link {
                Link::Remote(r) => r.audio_session(),
                Link::Local(l) => l
                    .server
                    .session(l.id())
                    .map_or(0, |s| u64::from(s.session.0)),
            };
            audio.bind(session, self.view.world_epoch)
        }
    }
    pub fn server_info(&self) -> Option<&carve_net::ServerInfo> {
        match &self.link {
            Link::Local(_) => None,
            Link::Remote(r) => Some(&r.info),
        }
    }

    pub fn channels(&self) -> &carve_net::chat::Channels {
        match &self.link {
            Link::Local(l) => &l.server.channels,
            Link::Remote(r) => r.channels(),
        }
    }
    pub fn subscribe(&mut self, mask: u64) -> Result<()> {
        match &mut self.link {
            Link::Local(l) => {
                if let Some(s) = l.server.session_mut(l.id()) {
                    s.subscribe(mask)
                }
                Ok(())
            }
            Link::Remote(r) => r.subscribe(mask),
        }
    }
    pub fn notice_after(&self, seen: Option<u32>) -> Option<carve_net::ordered::Event> {
        match &self.link {
            Link::Local(l) => l.server.session(l.id())?.event_after(seen),
            Link::Remote(r) => r.events().after(seen).copied(),
        }
    }

    pub fn sheet(&self) -> Option<&carve_net::menu::Sheet> {
        match &self.link {
            Link::Local(l) => l.server.session(l.id())?.sheet(),
            Link::Remote(r) => r.sheet(),
        }
    }

    /// Reading a table must not advance a paused local simulation.
    pub fn request_table(&mut self, line: &str) -> Result<()> {
        if let Link::Local(l) = &mut self.link {
            return l.server.command(l.id(), line);
        }
        ensure!(self.enqueue(line), "Command queue is full");
        Ok(())
    }

    pub fn ask(&mut self, ask: carve_net::menu::Ask) -> Result<()> {
        match &mut self.link {
            Link::Local(l) => l.server.ask(l.id(), ask),
            Link::Remote(r) => r.ask(ask),
        }
    }

    pub fn context(&self) -> Option<carve_net::CourseContext> {
        #[cfg(test)]
        if let Some(c) = self.test_card {
            return Some(c);
        }
        match &self.link {
            Link::Local(l) => Some(
                l.server
                    .focus(l.id())
                    .or_else(|| l.server.session(l.id()))?
                    .context(),
            ),
            Link::Remote(r) => r.context().copied(),
        }
    }
    pub fn widgets(&self) -> carve_net::Definitions {
        #[cfg(test)]
        if let Some(defs) = &self.test_widgets {
            return defs.clone();
        }
        match &self.link {
            Link::Local(l) => l
                .server
                .focus(l.id())
                .or_else(|| l.server.session(l.id()))
                .map_or_else(Default::default, |s| s.widget_definitions()),
            Link::Remote(r) => r.widgets().clone(),
        }
    }
    pub fn mode(&self) -> carve_sim::Mode {
        match &self.link {
            Link::Local(l) => l.server.host.setup().mode,
            Link::Remote(r) => r.info.mode,
        }
    }

    pub fn features(&self) -> carve_plugins::Features {
        use carve_net::ServerInfo;
        match &self.link {
            Link::Local(l) => l.server.host.setup().features,
            Link::Remote(r) => carve_plugins::Features {
                zones: r.info.has(ServerInfo::ZONES),
                practice: r.info.has(ServerInfo::PRACTICE),
                replays: r.info.has(ServerInfo::REPLAYS),
                mapvote: r.info.has(ServerInfo::MAPVOTE),
            },
        }
    }

    pub fn changing_to(&self) -> Option<&str> {
        match &self.link {
            Link::Local(l) => l.server.host.requested_change(),
            Link::Remote(_) => None,
        }
    }

    #[cfg(any(test, feature = "qualification"))]
    pub(crate) fn loading_local_replay(&self) -> bool {
        matches!(&self.link, Link::Local(l)
            if l.server.session(l.id()).is_some_and(|s| s.runner.replay_in_flight()))
    }

    /// Offline capture can advance a whole course in a few milliseconds.
    /// Drain its final database job before reading the presentation state.
    #[cfg(any(test, feature = "qualification"))]
    pub(crate) fn flush_local(&mut self) -> Result<()> {
        if let Link::Local(l) = &mut self.link {
            l.server.flush_records()?;
            self.view = l.view()?;
            self.motion.snap(&self.view);
        }
        Ok(())
    }

    pub(crate) fn poll_commit(
        &mut self,
        arena: &Arc<Arena>,
        offer: carve_net::WorldTransition,
    ) -> Result<bool> {
        let Link::Remote(r) = &mut self.link else {
            anyhow::bail!("no Hub connection")
        };
        ensure!(
            offer.info.identity.same_gameplay(arena.identity),
            "destination changed"
        );
        if !r.poll_commit(&arena.map, offer)? {
            return Ok(false);
        }
        self.arena = arena.clone();
        self.physics = r.physics;
        self.view = r.view();
        self.interval = self.physics.rate.interval();
        self.elapsed = Duration::ZERO;
        self.commands.clear();
        self.remote_fraction = 1.;
        self.last_input = self.view.player.look();
        self.last_step = Step::default();
        self.generation = self.generation.wrapping_add(1);
        self.controls.route(self.controls.owner);
        self.cut(true);
        Ok(true)
    }
    pub fn device_opens(&self) -> u32 {
        #[cfg(feature = "audio")]
        if let Some(audio) = self.sound.as_ref() {
            return audio.device_opens();
        }
        0
    }
    #[cfg(any(test, feature = "qualification"))]
    pub(crate) fn disconnect(&mut self) {
        if let Link::Remote(r) = &mut self.link {
            r.disconnect();
        }
    }

    pub(crate) fn map_state(&self) -> Option<&carve_sim::game::MapState> {
        match &self.link {
            Link::Local(l) => Some(
                l.server
                    .focus(l.id())
                    .or_else(|| l.server.session(l.id()))?
                    .runner
                    .view_io(),
            ),
            Link::Remote(r) => Some(&r.client.current.io),
        }
    }

    fn offsets(&self) -> Offsets {
        self.map_state().map_or_else(Offsets::new, |io| {
            self.arena.map.moved_brushes(io).collect()
        })
    }

    /// Interpolate the platform on exactly the camera's clock. A spectator
    /// advances with the authoritative ghost pose, even while predicting.
    pub(crate) fn brush_pose(
        &self,
        id: u32,
        io: &carve_sim::game::MapState,
    ) -> (carve_bsp::Mat3, Vec3) {
        let from = self
            .from_offsets
            .iter()
            .find(|(e, _)| *e == id)
            .map(|s| s.1);
        let t = if let Some(view) = self.view.hud.watching {
            let i = usize::from(!view.world);
            if self.ghosts[i]
                .zip(self.view.ghosts[i])
                .is_some_and(|(a, b)| a.cut != b.cut)
            {
                1.
            } else {
                self.ghost_fraction()
            }
        } else {
            self.fraction()
        };
        self.arena.map.brush_pose(id, from, io, t)
    }

    pub fn zones(&self) -> &[Zone] {
        match &self.link {
            Link::Local(l) => l
                .server
                .host
                .courses()
                .track(self.view.hud.track)
                .map_or(&[], |c| &c.zones),
            Link::Remote(r) => r.zones(self.view.hud.track),
        }
    }
    pub(crate) fn request_zones(&mut self) -> Result<()> {
        if let Link::Remote(r) = &mut self.link {
            r.request_zones(self.view.hud.track)?;
        }
        Ok(())
    }
    pub fn peers(&self) -> [Option<Avatar>; VISIBLE_PEERS] {
        if self.view.hud.hidden {
            return [None; VISIBLE_PEERS];
        }
        match &self.link {
            Link::Remote(r) => r.peers(),
            Link::Local(l) if l.server.online() > 1 => {
                let mut people = l.server.peers().poses;
                if let Some(me) = people.get_mut(l.id()) {
                    *me = None;
                }
                people
            }
            Link::Local(_) => [None; VISIBLE_PEERS],
        }
    }
    pub fn peer_ids(&self) -> [carve_net::SessionId; VISIBLE_PEERS] {
        match &self.link {
            Link::Remote(r) => r.peer_ids(),
            Link::Local(l) if l.server.online() > 1 => l.server.peers().occupants,
            Link::Local(_) => Default::default(),
        }
    }
    pub fn focus_target(&self, index: usize) -> Option<carve_net::SessionId> {
        if let Some(scores) = self.scores() {
            return scores
                .slots
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != usize::from(scores.viewer))
                .filter_map(|(_, row)| row.as_ref().filter(|r| !r.spectating).map(|r| r.session))
                .nth(index);
        }
        let peers = self.peers();
        self.peer_ids()
            .into_iter()
            .zip(peers)
            .filter_map(|(id, pose)| pose.map(|_| id))
            .nth(index)
    }
    pub fn turn_scores(&mut self, forward: bool) {
        if let Link::Remote(r) = &mut self.link {
            r.turn_scores(forward)
        }
    }
    pub(crate) fn session_name(&self, id: carve_net::SessionId) -> Option<&str> {
        if let Some(row) = self
            .scores()
            .and_then(|b| b.slots.iter().flatten().find(|r| r.session == id))
        {
            return Some(row.name.as_str());
        }
        match &self.link {
            Link::Local(l) => Some(&l.server.session(l.server.lookup(id)?)?.runner.name),
            Link::Remote(_) => self.names.get(id),
        }
    }
    pub fn scores(&self) -> Option<&carve_net::Scoreboard> {
        #[cfg(test)]
        if let Some(s) = self.test_scores.as_deref() {
            return Some(s);
        }
        match &self.link {
            Link::Local(_) => None,
            Link::Remote(r) => r.scores(),
        }
    }

    pub fn network(&self) -> Option<(NetworkStats, Duration)> {
        match &self.link {
            Link::Local(_) => None,
            Link::Remote(r) => Some((r.stats(), r.age())),
        }
    }
    pub fn enqueue(&mut self, line: &str) -> bool {
        #[cfg(feature = "audio")]
        if self.sound.as_ref().is_some_and(|s| s.command(line)) {
            return true;
        }
        if line.trim().is_empty() || line.chars().any(char::is_control) || self.commands.len() >= 16
        {
            return false;
        }
        if let Some(s) = outbound_text(line) {
            self.commands.push_back(s);
            true
        } else {
            false
        }
    }
    pub fn until_tick(&self) -> Duration {
        self.interval.saturating_sub(self.elapsed)
    }
    pub fn fraction(&self) -> f32 {
        (self.elapsed.as_secs_f32() / self.interval.as_secs_f32()).clamp(0., 1.)
    }
    pub fn stance(&self) -> carve_plugins::Stance {
        use carve_plugins::Stance;
        use carve_sim::game::Phase;
        let hud = self.view.hud;
        if hud.watching.is_some() {
            Stance::Spectate
        } else if hud.phase == Phase::Practice {
            Stance::Practice
        } else {
            Stance::Run
        }
    }

    /// The server guards its own deferred work. This local serial also
    /// invalidates UI work that hasn't reached the ordered channel yet.
    pub fn attempt(&self) -> u64 {
        self.generation
    }

    fn observe_attempt(&mut self, previous: &View) {
        use carve_sim::game::Phase::*;
        let (a, b) = (previous.hud, self.view.hud);
        if previous.view_epoch != self.view.view_epoch
            || previous.world_epoch != self.view.world_epoch
            || previous.focus != self.view.focus
            || a.watching.is_some() != b.watching.is_some()
            || a.phase != b.phase && matches!(b.phase, Running | Practice | Ready | Invalid)
            || b.phase == Running && b.elapsed_ns < a.elapsed_ns
        {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    pub fn camera_feed(&self) -> CameraFeed {
        if let Some(id) = self.view.focus {
            CameraFeed::LiveSpectate(id)
        } else if let Some(t) = self.view.playback {
            CameraFeed::ReplayTimeline(t)
        } else {
            CameraFeed::LocalRunner
        }
    }
    pub fn camera(&self, aspect: f32, fov: f32) -> Camera {
        if self.camera_feed() != CameraFeed::LocalRunner
            && let Some(view) = self.view.hud.watching
            && let Some(bot) = self.ghosts()[usize::from(!view.world)]
        {
            let height = if view.eye == 0 {
                // Older ghosts have only a stance, no measured head height.
                let natural = if bot.ducked {
                    self.physics.body.duck_eye()
                } else {
                    64.
                };
                self.map_state().map_or(natural, |io| {
                    self.physics.body.view_limit(
                        &self.arena.map.world(io),
                        bot.position,
                        bot.ducked,
                        natural,
                    )
                })
            } else {
                let to = f32::from(view.eye) / 64.;
                let from = f32::from(self.from_height) / 64.;
                if from > 0.
                    && self.ghosts[usize::from(!view.world)].is_some_and(|a| a.cut == bot.cut)
                {
                    from + (to - from) * self.ghost_fraction()
                } else {
                    to
                }
            };
            return Camera {
                eye: bot.position + Vec3::Z * height,
                pitch: bot.pitch,
                yaw: bot.yaw,
                aspect,
                fov,
            };
        }
        let [pitch, yaw] = self.controls.look();
        let eye = self.from_eye.lerp(self.view.player.eye(), self.fraction()) + self.correction;
        Camera {
            eye,
            pitch,
            yaw,
            aspect,
            fov,
        }
    }
    pub(crate) fn ghost_fraction(&self) -> f32 {
        // A paused cursor already names the exact frame. Even blending
        // identical positions can round differently as the render clock moves.
        if self.view.playback.is_some_and(|p| p.quarters == 0) {
            return 1.;
        }
        // The predicting client's next input can occur before the next
        // remote pose arrives. Do not rewind a ghost on that boundary.
        match &self.link {
            Link::Local(_) => self.fraction(),
            Link::Remote(_) => self.remote_fraction,
        }
    }

    pub fn ghosts(&self) -> [Option<Avatar>; 2] {
        let f = self.ghost_fraction();
        std::array::from_fn(|i| {
            self.view.ghosts[i].map(|b| self.ghosts[i].map_or(b, |a| a.between(b, f)))
        })
    }

    fn cut(&mut self, aim: bool) {
        self.motion.cut(&self.view, &self.physics);
        let player = self.view.player;
        self.from_eye = player.eye();
        self.correction = Vec3::ZERO;
        self.ghosts = self.view.ghosts;
        self.from_offsets = self.offsets();
        self.from_height = self.view.hud.watching.map_or(0, |w| w.eye);
        if aim {
            self.controls.aim(player.pitch, player.yaw);
        }
    }
    fn poll(&mut self) -> Result<()> {
        let watching = self.arena.map.has_movers() && self.view.hud.watching.is_some();
        let offsets = watching.then(|| self.offsets());
        if let Link::Remote(r) = &mut self.link {
            let adjust = r.poll(&self.arena.map)?;
            // Use one sample for the bot camera, head clearance, platforms,
            // runner poses and report. GPU submission can span several ticks.
            self.remote_fraction = (r.age().as_secs_f32() / self.physics.rate.dt()).min(1.);
            let previous = self.view;
            self.view = r.view();
            if r.transition().is_none() {
                if let Some(page) =
                    self.names
                        .observe(r.scores(), self.view.focus, self.controls.scores)
                {
                    r.score_page(page)?;
                } else if self.controls.scores || self.view.hud.watching.is_some() {
                    r.request_scores()?;
                }
            }
            #[cfg(feature = "audio")]
            if let Some(output) = &mut self.sound {
                output.authority(
                    &previous,
                    &self.view,
                    adjust.cut || changed_camera(&previous, &self.view),
                );
            }
            self.interval = self.physics.rate.interval().mul_f64(r.client.pacing());
            if previous.tick != self.view.tick {
                if let Some(old) = offsets {
                    self.from_offsets = old;
                }
                self.ghosts = previous.ghosts;
                self.from_height = previous.hud.watching.map_or(0, |w| w.eye);
            }
            self.observe_attempt(&previous);
            if self.view.hud.watching.is_some() {
                // A fresh authoritative pose can arrive between input ticks.
                self.motion.watch(&self.view, &self.physics);
            } else {
                self.motion.authority(&self.view);
            }
            if adjust.cut || changed_camera(&previous, &self.view) {
                self.cut(true);
            } else if !adjust.matched {
                // Smooth a small rewind only on screen. Both endpoints
                // of the camera segment move together on the correction.
                self.from_eye -= adjust.offset;
                self.correction = (self.correction + adjust.offset).clamp_length_max(64.);
            }
        }
        Ok(())
    }
    pub fn tick(&mut self) -> Result<()> {
        let cmd = self.controls.sample_mode(
            self.mode(),
            self.view.player.mode == MoveMode::Noclip,
            self.physics.rate,
        );
        self.step(cmd)
    }
    pub fn step(&mut self, cmd: UserCmd) -> Result<()> {
        ensure!(cmd.valid(), "invalid player command");
        let previous = self.view;
        self.from_eye = previous.player.eye();
        self.last_input = cmd;
        if self.arena.map.has_movers()
            && (previous.hud.watching.is_none() || matches!(self.link, Link::Local(_)))
        {
            self.from_offsets = self.offsets();
        }
        match &mut self.link {
            Link::Local(local) => {
                self.ghosts = previous.ghosts;
                self.from_height = previous.hud.watching.map_or(0, |w| w.eye);
                let frame = local.step(cmd, self.commands.pop_front())?;
                self.view = frame.view;
                self.last_step = frame.result;
            }
            Link::Remote(remote) => {
                let line = if remote.client.waiting_lines() < 8 {
                    self.commands.pop_front()
                } else {
                    None
                };
                self.last_step = remote.step(&self.arena.map, cmd, line)?;
                self.view = remote.view();
            }
        }
        #[cfg(feature = "audio")]
        if self.sound.is_some() {
            let tick = match &self.link {
                Link::Remote(r) => r.client.current.tick,
                Link::Local(_) => self.view.tick,
            };
            let peers = self
                .sound
                .as_ref()
                .is_some_and(|s| s.peers())
                .then(|| self.peers());
            if let Some(output) = &mut self.sound {
                output.step(tick, previous, self.view, self.last_step, peers);
            }
        }
        self.observe_attempt(&previous);
        let reset = changed_camera(&previous, &self.view) || self.last_step.reset_view;
        if reset
            || self.last_step.teleported
            || self.last_step.died
            || self.last_step.block_reset
            || self.from_eye.distance_squared(self.view.player.eye()) > 512. * 512.
        {
            self.cut(reset);
        } else {
            let limit = if self.view.hud.phase == carve_sim::game::Phase::Ready {
                self.context().and_then(|c| c.prespeed_limit)
            } else {
                None
            };
            self.motion
                .tick(&self.view, &self.last_step, &self.physics, limit);
        }
        self.ticks += 1;
        self.overflows += u64::from(self.last_step.overflow);
        Ok(())
    }

    /// The client changes wall-clock spacing only. Each physics step always
    /// advances by the rate's exact integer number of nanoseconds.
    pub fn advance(&mut self, delta: Duration, paused: bool) -> Result<u32> {
        self.motion.pause(&self.view, paused);
        if paused && matches!(self.link, Link::Local(_))
            || matches!(&self.link,Link::Remote(r) if r.committing())
        {
            return Ok(0);
        }
        self.poll()?;
        if self.changing_to().is_some() {
            return Ok(0);
        }
        let max = Duration::from_millis(250);
        if delta > max {
            self.stalls += 1;
        }
        self.elapsed += delta.min(max);
        self.correction *= (-delta.as_secs_f32() * 24.).exp();
        let mut n = 0;
        while self.elapsed >= self.interval {
            self.elapsed -= self.interval;
            self.tick()?;
            n += 1;
            if self.changing_to().is_some() {
                break;
            }
        }
        Ok(n)
    }
}

#[cfg(test)]
impl Game {
    pub(crate) fn fixture_local(&mut self) -> Result<&mut Local> {
        match &mut self.link {
            Link::Local(l) => Ok(l),
            _ => anyhow::bail!("this fixture requires local practice"),
        }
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
