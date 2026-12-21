//! Tick and camera bridge shared by windowed and offscreen play.
mod interpolation;
mod names;
mod session;
mod ssj;
use crate::{
    input::{Bindings, Controls},
    scene::Camera,
};
use anyhow::{Result, ensure};
use carve_net::{Avatar, NetworkStats, Remote, VISIBLE_PEERS, View};
use carve_server::{Arena, Local};
use carve_sim::game::Zone;
use carve_sim::{MoveMode, Physics, UserCmd, Vec3, game::Step};
use session::{PoseClock, SessionLink};
#[cfg(all(test, feature = "audio"))]
pub(crate) use ssj::line::report as sample_ssj;
use std::{sync::Arc, time::Duration};

type Offsets = arrayvec::ArrayVec<(u32, f32), { carve_sim::game::MAX_MOVING }>;

/// Source of the render camera. A live target always has a logical
/// session, even when it is outside this client's visible peer slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraFeed {
    LocalRunner,
    LiveSpectate(carve_net::SessionId),
    ReplayTimeline(carve_net::ReplayTimeline),
}
pub struct Game {
    ssj: ssj::Tracker,
    #[cfg(test)]
    pub(crate) test_meta: Option<Box<carve_net::watch::WatchMeta>>,
    #[cfg(test)]
    pub(crate) test_tools: Option<carve_net::tools::Tools>,
    #[cfg(test)]
    pub(crate) test_status: Option<carve_net::results::RunStatus>,
    #[cfg(test)]
    pub(crate) test_card: Option<carve_net::CourseContext>,
    #[cfg(test)]
    pub(crate) test_vote: Option<carve_net::MapVote>,
    #[cfg(test)]
    pub(crate) test_scores: Option<Box<carve_net::Scoreboard>>,
    #[cfg(test)]
    pub(crate) test_widgets: Option<carve_net::Definitions>,
    #[cfg(test)]
    pub(crate) test_hub: Option<Box<carve_net::world::HubSummary>>,
    link: Box<dyn SessionLink>,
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
    pub(crate) camera_cuts: u64,
    pub(crate) catch_up: u64,
    pub(crate) correction_units: f32,
    pub(crate) acquire_wait: Duration,
    local_generation: u64,
    elapsed: Duration,
    interval: Duration,
    from_eye: Vec3,
    correction: Vec3,
    pose_clock: PoseClock,
    pub(crate) spectate_smooth: bool,
    live: interpolation::Live,
    ghosts: [Option<Avatar>; 2],
    from_height: u16,
    from_offsets: Offsets,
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
        Ok(Self::new(arena, session::practice(link), cfg, view, binds))
    }
    pub fn remote(arena: Arc<Arena>, remote: Remote, binds: Bindings) -> Self {
        let view = remote.view();
        let cfg = remote.physics;
        let mut game = Self::new(arena, session::online(remote), cfg, view, binds);
        game.controls
            .arrive(game.stance() == carve_plugins::Stance::Spectate);
        game
    }
    fn new(
        arena: Arc<Arena>,
        link: Box<dyn SessionLink>,
        physics: Physics,
        view: View,
        binds: Bindings,
    ) -> Self {
        Self {
            #[cfg(test)]
            test_meta: None,
            ssj: Default::default(),
            #[cfg(test)]
            test_tools: None,
            #[cfg(test)]
            test_status: None,
            #[cfg(test)]
            test_card: None,
            #[cfg(test)]
            test_vote: None,
            #[cfg(test)]
            test_scores: None,
            #[cfg(test)]
            test_widgets: None,
            #[cfg(test)]
            test_hub: None,
            arena,
            pose_clock: if link.can_pause() {
                PoseClock::Input(0)
            } else {
                PoseClock::Snapshot(1.)
            },
            spectate_smooth: false,
            live: Default::default(),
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
            camera_cuts: 0,
            catch_up: 0,
            correction_units: 0.,
            acquire_wait: Duration::ZERO,
            overflows: 0,
            local_generation: 1,
            elapsed: Duration::ZERO,
            interval: physics.rate.interval(),
            from_eye: view.player.eye(),
            correction: Vec3::ZERO,
            ghosts: view.ghosts,
            from_height: view.hud.watching.map_or(0, |w| w.eye),
            from_offsets: Offsets::new(),
        }
    }

    pub fn status(&self) -> Option<carve_net::browse::Status> {
        self.link.status()
    }
    pub fn into_remote(self) -> Option<Remote> {
        self.link.into_remote()
    }
    pub fn hub(&self) -> Option<&carve_net::world::HubSummary> {
        #[cfg(test)]
        if let Some(h) = self.test_hub.as_deref() {
            return Some(h);
        }
        self.link.hub()
    }
    pub fn navigate(&mut self, to: carve_net::world::Navigate) -> Result<()> {
        self.link.navigate(to)
    }
    pub fn resume(&self) -> Option<&carve_net::auth::Resume> {
        self.link.resume()
    }
    pub fn transition(&self) -> Option<carve_net::WorldTransition> {
        self.link.transition()
    }
    pub fn prepared(&mut self, reply: carve_net::world::Prepared) -> Result<()> {
        self.link.prepared(reply)
    }
    #[cfg(feature = "audio")]
    pub(crate) fn bind_audio(&mut self) {
        if let Some(audio) = self.sound.as_mut() {
            audio.bind(self.link.audio_session(), self.view.world_epoch)
        }
    }
    pub fn server_info(&self) -> Option<&carve_net::ServerInfo> {
        self.link.server_info()
    }

    pub fn channels(&self) -> &carve_net::chat::Channels {
        self.link.channels()
    }
    pub fn subscribe(&mut self, mask: u64) -> Result<()> {
        self.link.subscribe(mask)
    }
    pub fn notice_after(&self, seen: Option<u32>) -> Option<carve_net::ordered::Event> {
        self.link.notice_after(seen)
    }

    pub fn browse(&mut self, request: carve_net::browse::Request) -> Result<()> {
        self.link.browse(request)
    }
    pub fn take_browse(&mut self) -> Option<carve_net::browse::Response> {
        self.link.take_browse()
    }
    pub fn poll_menu(&mut self) -> Result<()> {
        if let Some(view) = self.link.poll_menu()? {
            let previous = self.view;
            let cut = changed_camera(&previous, &view);
            self.view = view;
            self.observe_local_transition(&previous);
            if cut {
                self.cut(true)
            }
        }
        Ok(())
    }
    pub fn sheet(&self) -> Option<&carve_net::menu::Sheet> {
        self.link.sheet()
    }

    /// Reading a table must not advance a paused local simulation.
    pub fn request_table(&mut self, line: &str) -> Result<()> {
        self.link.request_table(line)
    }

    pub fn ask(&mut self, ask: carve_net::menu::Ask) -> Result<()> {
        self.link.ask(ask)
    }

    pub fn run_status(&self) -> Option<carve_net::results::RunStatus> {
        #[cfg(test)]
        if let Some(s) = self.test_status {
            return Some(s);
        }
        self.link.run_status().filter(|s| {
            s.world_epoch == self.view.world_epoch && s.view_epoch == self.view.view_epoch
        })
    }
    pub fn context(&self) -> Option<carve_net::CourseContext> {
        #[cfg(test)]
        if let Some(c) = self.test_card {
            return Some(c);
        }
        self.link.context().filter(|c| c.matches(&self.view))
    }
    pub fn vote_prompt(&self) -> Option<carve_net::MapVote> {
        #[cfg(test)]
        if let Some(vote) = self.test_vote {
            return Some(vote);
        }
        self.link.vote_prompt()
    }
    pub fn widgets(&self) -> carve_net::Definitions {
        #[cfg(test)]
        if let Some(defs) = &self.test_widgets {
            return defs.clone();
        }
        self.link.widgets()
    }
    pub fn mode(&self) -> carve_sim::Mode {
        self.link.mode()
    }

    pub fn features(&self) -> carve_plugins::Features {
        self.link.features()
    }

    pub fn changing_to(&self) -> Option<&str> {
        self.link.changing_to()
    }

    #[cfg(any(test, feature = "qualification"))]
    pub(crate) fn loading_local_replay(&self) -> bool {
        self.link.loading_replay()
    }

    /// Offline capture can advance a whole course in a few milliseconds.
    /// Drain its final database job before reading the presentation state.
    #[cfg(any(test, feature = "qualification"))]
    pub(crate) fn flush_local(&mut self) -> Result<()> {
        if let Some(view) = self.link.flush()? {
            self.view = view;
            self.motion.snap(&self.view);
        }
        Ok(())
    }

    pub(crate) fn poll_commit(
        &mut self,
        arena: &Arc<Arena>,
        offer: carve_net::WorldTransition,
    ) -> Result<bool> {
        ensure!(
            offer.info.identity.same_gameplay(arena.identity),
            "destination changed"
        );
        let Some((physics, view)) = self.link.poll_commit(&arena.map, offer)? else {
            return Ok(false);
        };
        self.ssj.cut();
        self.arena = arena.clone();
        self.physics = physics;
        self.view = view;
        self.interval = self.physics.rate.interval();
        self.elapsed = Duration::ZERO;
        self.last_input = self.view.player.look();
        self.last_step = Step::default();
        self.local_generation = self.local_generation.wrapping_add(1);
        self.controls
            .arrive(self.stance() == carve_plugins::Stance::Spectate);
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
    pub fn disconnect(&mut self) {
        self.link.disconnect()
    }

    pub(crate) fn map_state(&self) -> Option<&carve_sim::game::MapState> {
        self.link.map_state()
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
        self.link.zones(self.view.hud.track)
    }
    pub(crate) fn zones_for(&self, track: u16) -> &[Zone] {
        self.link.zones(track)
    }
    pub(crate) fn zones_ready(&self, track: u16) -> bool {
        self.link.zones_ready(track)
    }
    pub(crate) fn zones_generation(&self) -> Option<u32> {
        self.link.zones_generation()
    }
    pub(crate) fn request_zones(&mut self) -> Result<()> {
        self.link.request_zones(self.view.hud.track)
    }
    pub(crate) fn request_zones_for(&mut self, track: u16) -> Result<()> {
        self.link.request_zones(track)
    }
    pub fn peers(&self) -> [Option<Avatar>; VISIBLE_PEERS] {
        if self.view.hud.hidden {
            return [None; VISIBLE_PEERS];
        }
        self.link.peers()
    }
    pub fn peer_ids(&self) -> [carve_net::SessionId; VISIBLE_PEERS] {
        self.link.peer_ids()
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
        self.link.turn_scores(forward)
    }
    pub(crate) fn session_name(&self, id: carve_net::SessionId) -> Option<&str> {
        if let Some(row) = self
            .scores()
            .and_then(|b| b.slots.iter().flatten().find(|r| r.session == id))
        {
            return Some(row.name.as_str());
        }
        self.link.session_name(id)
    }
    pub fn scores(&self) -> Option<&carve_net::Scoreboard> {
        #[cfg(test)]
        if let Some(s) = self.test_scores.as_deref() {
            return Some(s);
        }
        self.link.scores()
    }

    pub fn network(&self) -> Option<(NetworkStats, Duration)> {
        self.link.network()
    }
    pub(crate) fn seek_ready(&self) -> bool {
        self.link.seek_ready()
    }
    pub fn enqueue(&mut self, line: &str) -> bool {
        if crate::config::SsjCommand::parse(line).is_some() {
            return false;
        }
        #[cfg(feature = "audio")]
        if self.sound.as_ref().is_some_and(|s| s.command(line)) {
            return true;
        }
        self.link.send_command(line)
    }
    /// Whether a menu can stop this simulation's clock.
    pub fn can_pause(&self) -> bool {
        self.link.can_pause()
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

    /// Client-observed discontinuities, including predicted changes before
    /// a fresh server CourseContext arrives. Only the server owns an attempt.
    pub fn local_generation(&self) -> u64 {
        self.local_generation
    }

    fn observe_local_transition(&mut self, previous: &View) {
        use carve_sim::game::Phase::*;
        let (a, b) = (previous.hud, self.view.hud);
        if previous.view_epoch != self.view.view_epoch
            || previous.world_epoch != self.view.world_epoch
            || previous.focus != self.view.focus
            || a.watching.is_some() != b.watching.is_some()
            || a.phase != b.phase && matches!(b.phase, Running | Practice | Ready | Invalid)
            || b.phase == Running && b.elapsed_ns < a.elapsed_ns
        {
            self.local_generation = self.local_generation.wrapping_add(1);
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
            let height = if let Some((_, height)) = self.buffered()
                && height > 0.
            {
                height
            } else if view.eye == 0 {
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
        // The native surface may have blocked after the last advance.
        // Late-latch the raw mouse and turn projection only, never UserCmd.
        let fraction = (self.fraction()
            + self.acquire_wait.as_secs_f32() / self.interval.as_secs_f32())
        .min(1.);
        let [pitch, yaw] = self
            .controls
            .visual_look(self.mode(), self.physics.rate, fraction);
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
        let ticks = match self.pose_clock {
            PoseClock::Input(held) => f32::from(held) + self.fraction(),
            PoseClock::Snapshot(t) => t,
        };
        let duration = self
            .view
            .playback
            .map_or(1., |p| (4. / f32::from(p.quarters)).max(1.));
        (ticks / duration).min(1.)
    }

    pub fn tools(&self) -> Option<carve_net::tools::Tools> {
        #[cfg(test)]
        if let Some(t) = &self.test_tools {
            return Some(t.clone());
        }
        self.link.tools()
    }

    pub fn comparisons(&self) -> [Option<Avatar>; carve_net::tools::GHOSTS] {
        if self.view.focus.is_some() {
            return [None; carve_net::tools::GHOSTS];
        }
        let mut poses = self.link.comparisons(self.ghost_fraction());
        let camera = self.view.hud.watching.map(|w| usize::from(!w.world));
        for (i, pose) in self.ghosts().into_iter().enumerate() {
            if Some(i) != camera {
                poses[i] = pose;
            }
        }
        poses
    }

    pub fn ghosts(&self) -> [Option<Avatar>; 2] {
        let f = self.ghost_fraction();
        let mut ghosts = std::array::from_fn(|i| {
            self.view.ghosts[i].map(|b| self.ghosts[i].map_or(b, |a| a.between(b, f)))
        });
        if let Some((bot, _)) = self.buffered()
            && let Some(w) = self.view.hud.watching
        {
            ghosts[usize::from(!w.world)] = Some(bot);
        }
        ghosts
    }

    fn cut(&mut self, aim: bool) {
        self.live = Default::default();
        self.camera_cuts += 1;
        self.correction_units = 0.;
        if self.view.hud.watching.is_none() {
            self.ssj.cut();
        }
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
    fn poll(&mut self, delta: Duration) -> Result<()> {
        let watching = self.arena.map.has_movers() && self.view.hud.watching.is_some();
        let offsets = watching.then(|| self.offsets());
        if let Some(update) = self
            .link
            .poll_view(&self.arena.map, self.controls.scores())?
        {
            let previous = self.view;
            self.view = update.view;
            let adjust = update.adjust;
            #[cfg(feature = "audio")]
            if let Some(output) = &mut self.sound {
                output.authority(
                    &previous,
                    &self.view,
                    adjust.cut || changed_camera(&previous, &self.view),
                );
            }
            self.interval = self.physics.rate.interval().mul_f64(update.pacing);
            self.update_poses(&previous, offsets, Some((update.age, delta)));
            self.observe_local_transition(&previous);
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
                self.correction_units = adjust.offset.length();
                self.from_eye -= adjust.offset;
                self.correction = (self.correction + adjust.offset).clamp_length_max(64.);
            }
        }
        self.watch_ssj();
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
        let synchronous = matches!(self.pose_clock, PoseClock::Input(_));
        let offsets = (self.arena.map.has_movers()
            && (previous.hud.watching.is_none() || synchronous))
            .then(|| self.offsets());
        let frame = self.link.send_input(&self.arena.map, cmd)?;
        self.view = frame.view;
        if synchronous {
            self.update_poses(&previous, offsets, None);
        } else if let Some(old) = offsets {
            self.from_offsets = old;
        }
        self.last_step = frame.result;
        #[cfg(feature = "audio")]
        if self.sound.is_some() {
            let peers = self
                .sound
                .as_ref()
                .is_some_and(|s| s.peers())
                .then(|| self.peers());
            if let Some(output) = &mut self.sound {
                output.step(frame.input_tick, previous, self.view, self.last_step, peers);
            }
        }
        self.observe_local_transition(&previous);
        let reset = changed_camera(&previous, &self.view) || self.last_step.reset_view;
        if reset
            || self.last_step.teleported
            || self.last_step.died
            || self.last_step.block_reset
            || self.from_eye.distance_squared(self.view.player.eye()) > 512. * 512.
        {
            self.cut(reset);
        } else {
            if self.view.hud.watching.is_none() {
                self.own_ssj(frame.input_tick, previous.player);
            }
            let limit = if self.view.hud.phase == carve_sim::game::Phase::Ready {
                self.context().and_then(|c| c.prespeed_limit)
            } else {
                None
            };
            self.motion
                .tick(&self.view, &self.last_step, &self.physics, limit);
        }
        if synchronous {
            self.watch_ssj();
        }
        self.ticks += 1;
        self.overflows += u64::from(self.last_step.overflow);
        Ok(())
    }

    /// The client changes wall-clock spacing only. Each physics step always
    /// advances by the rate's exact integer number of nanoseconds.
    pub fn advance(&mut self, delta: Duration, paused: bool) -> Result<u32> {
        self.acquire_wait = Duration::ZERO;
        let paused = paused && self.can_pause();
        self.motion.pause(&self.view, paused);
        if paused || self.link.committing() {
            return Ok(0);
        }
        self.poll(delta)?;
        if self.changing_to().is_some() {
            return Ok(0);
        }
        let max = Duration::from_millis(250);
        if delta > max {
            self.stalls += 1;
        }
        self.elapsed += delta.min(max);
        self.correction *= (-delta.as_secs_f32() * 24.).exp();
        let mut n = 0u32;
        while self.elapsed >= self.interval {
            self.elapsed -= self.interval;
            self.tick()?;
            n += 1;
            if self.changing_to().is_some() {
                break;
            }
        }
        self.catch_up += u64::from(n.saturating_sub(1));
        Ok(n)
    }
}

#[cfg(test)]
impl Game {
    pub(crate) fn fixture_local(&mut self) -> Result<&mut Local> {
        self.link.fixture_local()
    }
}
