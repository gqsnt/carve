use crate::{
    game::Game,
    interface::{ClientModal, Intent, Interface},
    options::{Level, Options},
    render::{Gpu, World, actors::Actors, hud::Hud, view_pass},
    scene::{Camera, Scene},
};
use anyhow::{Context, Result, ensure};
use carve_assets::{Assets, import_props};
use carve_bsp::{Bsp, Vec3};
use carve_net::Remote;
use carve_server::{Arena, Local, Server};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use wgpu::{SubmissionIndex, TextureFormat, TextureView};

mod transfer;
pub use transfer::Transfer;

/// Maximum busy wait for a focused, capped game frame. Also used by
/// the offscreen pacing qualification under the same deadline budget.
pub fn frame_spin_tail(period: Duration) -> Duration {
    (period / 10).min(Duration::from_micros(180))
}

pub(crate) fn report_level(game: &Game, o: &Options) {
    println!(
        "{}  {:?}  dt {:?}  {:?}  air {}  auto {}  ramp {}  cap {}",
        game.arena.name,
        game.arena.identity,
        game.physics.rate.interval(),
        game.physics.body,
        game.physics.air_accel,
        game.physics.autobhop,
        game.physics.ramp_fix,
        o.fps
    );
}

pub struct Play {
    pub game: Game,
    pub ui: Interface,
    pub world: World,
    pub hud: Hud,
    pub(crate) actors: Actors,
    pub size: [u32; 2],
    pub fov: f32,
    #[cfg(any(test, feature = "qualification"))]
    pub eye: Option<[f32; 5]>,
    mounted: Vec<std::path::PathBuf>,
    presence: crate::presence::Publisher,
    address: Option<std::net::SocketAddr>,
    frames: u32,
    clock: Duration,
    committed: Option<Instant>,
}

#[cfg(test)]
pub(crate) fn load(o: &Options, level: &mut Level) -> Result<crate::cache::Loaded> {
    load_while(o, level, &|| true)
}
fn load_while(
    o: &Options,
    level: &mut Level,
    running: &impl Fn() -> bool,
) -> Result<crate::cache::Loaded> {
    if level.cooked.is_none() && level.visual.is_none() {
        return crate::cache::raw(o, level, running);
    }
    let mut assets = Assets::default();
    let has_bsp = level
        .path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("bsp"));
    let mut render = has_bsp.then(|| Bsp::open(&level.path)).transpose()?;
    if let (Some(dir), Some(bsp)) = (&o.cache, &mut render) {
        bsp.cache_gameplay(dir);
    }
    if (!o.shaded && !o.no_game) || level.auto_props {
        if has_bsp && let Err(e) = assets.mount_bsp(&level.path) {
            eprintln!("embedded archive unavailable  {e:#}");
        }
        if assets.stats.truncated_bytes > 0 {
            eprintln!(
                "truncated pakfile  {} missing bytes  {} entries recovered",
                assets.stats.truncated_bytes, assets.stats.recovered
            );
        }
        if (level.visual.is_none() || level.auto_props)
            && let Some(game) = &o.game
        {
            assets.mount_game(game)?;
        }
    }
    let hulls = if level.auto_props {
        let (hulls, stats) = import_props(
            &mut assets,
            &render
                .as_mut()
                .context("prop import requires BSP")?
                .static_props()?,
        )?;
        println!(
            "model collision  {}/{} solid props  {} missing  {} invalid  {} hulls",
            stats.included, stats.solid, stats.missing, stats.invalid, stats.hulls
        );
        Some(hulls)
    } else {
        None
    };
    // Two independent readers. Only collision data crosses from the
    // asset-capable side to the server. No worker survives level load.
    let transferred = level.decoded.sim.take();
    let prechecked = level.decoded.vis.take();
    let counts = &mut level.decoded.reads;
    let sim_count = &mut counts.sim;
    let path = &level.path;
    let cooked = &level.cooked;
    let props = &level.props;
    let result = std::thread::scope(|scope| -> Result<_> {
        let worker = std::thread::Builder::new()
            .name("carve-map".into())
            .spawn_scoped(scope, move || {
                if let Some(source) = cooked {
                    let (data, m) = match transferred {
                        Some(pair) => *pair,
                        None => crate::cache::Reads::simulation(sim_count, source)?,
                    };
                    Arena::from_cooked(source, source, data, m)
                } else if let Some(hulls) = hulls {
                    let mut file = Bsp::open(path)?;
                    if let Some(dir) = &o.cache {
                        file.cache_gameplay(dir);
                    }
                    Arena::compile(path, file, hulls)
                } else {
                    Arena::load(path, props.as_deref(), o.cache.as_deref())
                }
            })?;
        let (mut scene, manifest) = if let Some(path) = &level.visual {
            let (scene, manifest) = match prechecked {
                Some(pair) => *pair,
                None => crate::cache::Reads::visual(&mut counts.vis, path)?,
            };
            (scene, Some(manifest))
        } else {
            (
                Scene::load(
                    render.as_mut().context("missing visual source")?,
                    (!o.shaded && !o.no_game).then_some(&mut assets),
                    o.texture_limit,
                )?,
                None,
            )
        };
        let arena = worker
            .join()
            .map_err(|_| anyhow::anyhow!("map loader stopped"))??;
        if let Some(m) = manifest {
            let id = m.identity;
            ensure!(
                id.content == arena.map.collision.content
                    && (level.info.is_some()
                        || (id.source.directory == arena.identity.directory
                            && id.source.gameplay == arena.identity.gameplay
                            && id.source.supplement == arena.identity.supplement
                            && render
                                .as_ref()
                                .is_none_or(|b| b.header().directory_id() == id.source.directory))),
                "visual cache and simulation identity mismatch"
            );
            if o.shaded || o.no_game {
                scene.without_game(&arena.map.collision)?;
            } else if !level.auto_props {
                crate::cache::references(o, &mut assets, &scene, &arena)?;
            }
        }
        scene.complete_props(&arena.map.collision)?;
        Ok((scene, arena))
    })?;
    crate::cache::verify(level, result.1.map.collision.content)?;
    Ok((result.0, result.1, assets))
}

/// A local cooked scene can decode during adapter and window creation.
/// The window and GPU remain on the event-loop thread. A cold start uses
/// the same identity checks and texture residency rules as map rotation.
pub struct InitialScene {
    level: Level,
    scene: Scene,
    arena: Arc<Arena>,
    assets: Assets,
    duration: Duration,
}
impl InitialScene {
    #[cfg(all(test, feature = "audio"))]
    pub(crate) fn with_soundscape(o: &Options) -> Result<(Self, crate::audio::Soundscape)> {
        let scene = Self::decode(o, None, &|| true)?;
        let sound = crate::audio::Soundscape::new(
            &scene.scene,
            &scene.arena,
            &scene.assets,
            o.game.as_deref(),
        );
        Ok((scene, sound))
    }
    fn decode(
        o: &Options,
        destination: Option<&carve_net::auth::Resume>,
        running: &impl Fn() -> bool,
    ) -> Result<Self> {
        let start = Instant::now();
        let decode = |mut level: Level| -> Result<_> {
            ensure!(running(), "Loading cancelled");
            o.progress.phase(crate::loading::Phase::Building);
            let loaded = load_while(o, &mut level, running)?;
            Ok((level, loaded))
        };
        let local = o.resolve_world(destination, running);
        let retry = match &local {
            Ok(level) => level.try_download,
            Err(e) => {
                e.downcast_ref::<crate::options::MapIssue>()
                    .is_some_and(|m| m.mismatch)
                    && o.cache.is_some()
                    && o.profile.data.fastdl.enabled
                    && destination
                        .and_then(|r| r.scene())
                        .is_some_and(|i| i.has(carve_net::ServerInfo::FASTDL))
            }
        };
        let (level, (scene, arena, assets)) = match local.and_then(decode) {
            Err(e) if retry && running() => {
                eprintln!("Local destination rejected ({e:#}), checking FastDL");
                decode(o.select_world(destination, running, true)?)?
            }
            other => other?,
        };
        println!(
            "map reads  {:?}  archive  {:?}  gameplay  {:?}",
            level.decoded.reads, assets.stats, arena.reads
        );
        Ok(Self {
            level,
            scene,
            arena,
            assets,
            duration: start.elapsed(),
        })
    }
    pub fn alongside<T>(
        o: &Options,
        init: impl FnOnce() -> Result<T>,
    ) -> Result<(T, Option<Self>)> {
        if o.visual.is_none() || o.connect.is_some() || o.in_lobby() {
            return Ok((init()?, None));
        }
        std::thread::scope(|scope| {
            let task = std::thread::Builder::new()
                .name("carve-scene".into())
                .stack_size(4 << 20)
                .spawn_scoped(scope, || Self::decode(o, None, &|| true))?;
            let device = init();
            let scene = task
                .join()
                .map_err(|_| anyhow::anyhow!("scene loader stopped"))?;
            Ok((device?, Some(scene?)))
        })
    }
}

/// One prospective scene. The old Game stays authoritative until
/// Commit. No second runner, audio device or DB is opened while warming.
pub struct PreparedScene {
    level: Level,
    practice: Option<Box<Server>>,
    arena: Arc<Arena>,
    world: World,
    hud: Hud,
    actors: Actors,
    size: [u32; 2],
    #[cfg(feature = "audio")]
    soundscape: Option<crate::audio::Soundscape>,
}
impl PreparedScene {
    pub fn load(
        o: &Options,
        gpu: &Gpu,
        format: TextureFormat,
        size: [u32; 2],
        destination: Option<&carve_net::auth::Resume>,
        running: impl Fn() -> bool,
    ) -> Result<Self> {
        let data = InitialScene::decode(o, destination, &running)?;
        Self::upload(o, gpu, format, size, data, running)
    }
    fn upload(
        o: &Options,
        gpu: &Gpu,
        format: TextureFormat,
        size: [u32; 2],
        data: InitialScene,
        running: impl Fn() -> bool,
    ) -> Result<Self> {
        o.progress.phase(crate::loading::Phase::Uploading);
        let InitialScene {
            level,
            mut arena,
            mut scene,
            assets,
            duration,
        } = data;
        ensure!(running(), "Loading cancelled");
        if let Some(info) = level.info {
            Arc::get_mut(&mut arena)
                .context("shared preflight arena")?
                .name = info.map.to_string();
            ensure!(
                info.identity.gameplay_sha256 == arena.identity.gameplay_sha256,
                "Map revision mismatch for {}",
                info.map
            );
            ensure!(
                info.identity.supplement_sha256 == arena.identity.supplement_sha256,
                "Collision mismatch for {}. Supply a matching .cvp",
                info.map
            );
        }
        let c = &scene.counts;
        println!(
            "scene  {} faces  {} displacements  {} props ({} missing, {} invalid)  {} proxies  {} unique model vertices  {} charts  {}x{}  {:.3} ms",
            c.faces,
            c.displacements,
            c.props,
            c.missing_props,
            c.invalid_props,
            c.proxies,
            c.model_vertices,
            scene.atlas.charts,
            scene.atlas.width,
            scene.atlas.height,
            duration.as_secs_f64() * 1000.
        );
        #[cfg(feature = "audio")]
        let soundscape = (!o.offscreen())
            .then(|| crate::audio::Soundscape::new(&scene, &arena, &assets, o.game.as_deref()));
        // The BSP's first team spawn can be a distant lobby. Resolve the
        // actual local course once, including any saved spawn overrides.
        // Hub preloads never open a practice server.
        let (practice, origin) = if o.connect.is_none() && level.info.is_none() {
            let physics =
                o.profile
                    .data
                    .maps
                    .resolve_map(&arena.name, &o.rules, arena.map.max_velocity)?;
            let mode = o.rules.mode(&arena.name)?;
            let dir = level
                .path
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let db = o
                .db
                .clone()
                .or_else(|| (!o.offscreen()).then(|| o.profile.resolve(&o.profile.data.database)));
            let server = Server::practice(arena.clone(), physics, mode, db.as_deref(), Some(dir))?;
            let courses = server.host.courses();
            let main = courses.track(0).context("missing main course")?;
            println!(
                "local  {:?}  {} tracks  {} stages  timed {}  spawn {:?}",
                courses.source,
                courses.tracks.len(),
                main.stages,
                main.complete,
                main.spawn
            );
            let origin = main.spawn.position;
            (Some(Box::new(server)), origin)
        } else {
            (
                None,
                arena.map.spawns.first().map_or(Vec3::ZERO, |p| p.position),
            )
        };
        let eye = origin;
        #[cfg(any(test, feature = "qualification"))]
        let eye = o
            .capture
            .camera
            .map_or(eye, |[x, y, z, ..]| Vec3::new(x, y, z));
        scene.plan.cull = o.cull;
        let beams = std::mem::take(&mut scene.atmosphere.beams);
        #[cfg(any(test, feature = "qualification"))]
        println!(
            "lighting  {}  map exposure {:.3}  {} beams  correction {:?}",
            if scene.counts.hdr { "HDR" } else { "LDR" },
            scene.atmosphere.exposure,
            beams.len(),
            scene.atmosphere.correction.as_ref().map(|c| &c.path)
        );
        let mut world = World::streaming(gpu, scene, format, assets, eye)?;
        world.set_video(&o.profile.data.video, o.exposure);
        println!(
            "textures  {:?}  images {} B  geometry {} B",
            world.assets, world.image_bytes, world.geometry_bytes
        );
        let labels = o.binds.labels();
        println!(
            "controls  {labels:?}  sensitivity {}  yaw {}  pitch {}",
            o.binds.sensitivity, o.binds.yaw, o.binds.pitch
        );

        let actors = Actors::new(gpu, &world, format, beams);
        gpu.check()?;
        ensure!(running(), "Loading cancelled");

        let mode = if let Some(info) = level.info {
            info.mode
        } else {
            o.rules.mode(&arena.name)?
        };
        let hud = Hud::new(gpu, format, size, o.profile.data.hud.mode(mode).scale)?;
        Ok(Self {
            level,
            practice,
            arena,
            world,
            hud,
            actors,
            size,
            #[cfg(feature = "audio")]
            soundscape,
        })
    }
    /// The caller holds this scene until the Hub confirms activation.
    pub fn poll_commit(&self, game: &mut Game, offer: carve_net::WorldTransition) -> Result<bool> {
        ensure!(
            self.level
                .info
                .is_some_and(|info| transfer::same_scene(&info, &offer.info)),
            "prepared scene changed"
        );
        game.poll_commit(&self.arena, offer)
    }
    pub fn activate(self, play: &mut Play, o: &Options, commit: Instant) -> Result<()> {
        ensure!(
            Arc::ptr_eq(&play.game.arena, &self.arena),
            "wrong destination"
        );
        play.mounted = mounted_paths(&self.level);
        play.world = self.world;
        play.world.set_video(&o.profile.data.video, o.exposure);
        play.hud = self.hud;
        play.actors = self.actors;
        play.size = self.size;
        play.ui.arrive(&mut play.game);
        play.ui.configure_hud(&mut play.game, o.profile.data.hud)?;
        play.game.spectate_smooth = o.profile.data.spectate_smooth;
        play.game.set_ssj(o.profile.data.ssj)?;
        play.ui.chat.sync(&mut play.game)?;
        play.presence.update(&play.game, play.address);
        #[cfg(feature = "audio")]
        if let (Some(a), Some(scene)) = (play.game.sound.as_mut(), self.soundscape) {
            a.retarget(scene, play.game.physics.rate);
            play.game.bind_audio();
        }
        play.committed = Some(commit);
        Ok(())
    }
    pub fn join(self, o: &Options, running: impl Fn() -> bool) -> Result<Play> {
        self.resume(o, None, running)
    }
    pub fn resume(
        self,
        o: &Options,
        prior: Option<&carve_net::auth::Resume>,
        running: impl Fn() -> bool,
    ) -> Result<Play> {
        o.progress.phase(crate::loading::Phase::Joining);
        let mut scene = self;
        let link = o
            .link
            .filter(|l| prior.is_none() && o.connect.is_some() && l.address.literal() == o.connect);
        let game = if let Some(address) = o.connect {
            let fresh = if prior.is_none() { o.ticket()? } else { None };
            let ticket = prior.map_or(fresh.as_ref(), carve_net::auth::Resume::ticket);
            let name = match prior {
                Some(r) => r.name().to_owned(),
                None => o.connection_name(ticket)?,
            };
            let mut remote = Remote::connect_resume(
                address,
                &name,
                scene.arena.identity,
                &scene.arena.map,
                carve_net::auth::Credentials {
                    ticket,
                    resume: prior,
                    trust: &carve_net::HubTrust::Pinned(vec![
                        scene.level.hub_key.context("missing verified Hub signer")?,
                    ]),
                },
                &running,
            )?;
            if let Some(info) = scene.level.info {
                ensure!(
                    remote.info.map.eq_ignore_ascii_case(&info.map),
                    "Server changed level during connection"
                );
            }
            if let Some(action) = link.and_then(|l| l.navigation()) {
                remote.navigate(action)?;
            }
            if remote.status().is_none() {
                remote.browse(carve_net::browse::Request {
                    serial: u32::MAX,
                    ask: carve_net::browse::Ask::Status,
                })?;
            }
            Game::remote(scene.arena.clone(), remote, o.binds.clone())
        } else {
            let server = *scene
                .practice
                .take()
                .context("missing prepared practice server")?;
            Game::local(Local::new(server, &o.name)?, o.binds.clone())?
        };
        let mut play = scene.build(o, game)?;
        if let Some(crate::link::Route::Record { id, tick }) = link.map(|l| l.route) {
            play.ui.watch_record(&mut play.game, id, tick)?;
        }
        Ok(play)
    }
    fn enter(self, o: &Options, remote: Remote, commit: Instant) -> Result<Play> {
        let game = Game::remote(self.arena.clone(), remote, o.binds.clone());
        let mut play = self.build(o, game)?;
        play.committed = Some(commit);
        Ok(play)
    }
    fn build(self, o: &Options, mut game: Game) -> Result<Play> {
        let mounted = mounted_paths(&self.level);
        let Self {
            world,
            hud,
            actors,
            size,
            #[cfg(feature = "audio")]
            soundscape,
            ..
        } = self;
        report_level(&game, o);
        #[cfg(feature = "audio")]
        if let Some(scene) = soundscape {
            game.sound = crate::audio::Audio::start(scene, game.physics.rate, o.profile.data.audio)
                .map(Box::new);
            game.bind_audio();
        }
        let mut ui = Interface::default();
        for line in &o.commands {
            ensure!(game.enqueue(line), "invalid startup command");
            // A local --command !bot owns the pointer just like a typed
            // request. Never change capture on an incoming camera update.
            ui.accepted(&mut game, Intent::command(*line), Instant::now());
        }

        ui.chat.cfg = o.profile.data.chat.clone();
        game.spectate_smooth = o.profile.data.spectate_smooth;
        game.set_ssj(o.profile.data.ssj)?;
        ui.chat.sync(&mut game)?;
        ui.configure_hud(&mut game, o.profile.data.hud)?;
        ui.set_view(o.hud_view);
        ui.crosshair = o.crosshair;
        ui.debug = o.stats;
        ui.zones = o.zones;
        #[cfg(any(test, feature = "qualification"))]
        if o.capture.panel != ClientModal::Play {
            ui.open(&mut game, o.capture.panel);
        }
        Ok(Play {
            game,
            ui,
            world,
            hud,
            actors,
            size,
            fov: o.fov,
            #[cfg(any(test, feature = "qualification"))]
            eye: o.capture.camera,
            mounted,
            presence: Default::default(),
            address: o.connect,
            frames: 0,
            clock: Duration::ZERO,
            committed: None,
        })
    }
}
fn mounted_paths(level: &Level) -> Vec<std::path::PathBuf> {
    std::iter::once(&level.path)
        .chain(&level.cooked)
        .chain(&level.visual)
        .cloned()
        .collect()
}

impl Play {
    pub fn address(&self) -> Option<std::net::SocketAddr> {
        self.address
    }
    /// Subscribe a local adapter. Closing this stream clears presence.
    pub fn rich_presence(&mut self) -> std::sync::mpsc::Receiver<crate::presence::RichPresence> {
        let rx = self.presence.subscribe();
        self.presence.update(&self.game, self.address);
        rx
    }

    pub fn initial(
        o: &Options,
        gpu: &Gpu,
        format: TextureFormat,
        size: [u32; 2],
        initial: Option<InitialScene>,
    ) -> Result<Self> {
        if let Some(data) = initial {
            PreparedScene::upload(o, gpu, format, size, data, || true)?.join(o, || true)
        } else {
            Self::new(o, gpu, format, size)
        }
    }
    pub fn new(o: &Options, gpu: &Gpu, format: TextureFormat, size: [u32; 2]) -> Result<Self> {
        Self::load_while(o, gpu, format, size, || true)
    }
    pub fn load_while(
        o: &Options,
        gpu: &Gpu,
        format: TextureFormat,
        size: [u32; 2],
        running: impl Fn() -> bool,
    ) -> Result<Self> {
        PreparedScene::load(o, gpu, format, size, None, &running)?.join(o, running)
    }
    pub fn resize(&mut self, gpu: &Gpu, size: [u32; 2]) -> Result<()> {
        if self.size != size {
            self.ui.invalidate_frame();
        }
        self.size = size;
        // Clean has no HUD resources to refresh. Catch up on the first
        // visible view or explicitly opened editor, even after a resize.
        if self.ui.needs_viewport(&self.game.controls) {
            self.hud.sync_viewport(gpu, size, self.ui.mode_hud.scale)?;
        }
        Ok(())
    }
    pub fn camera(&self) -> Camera {
        let cam = self
            .game
            .camera(self.size[0] as f32 / self.size[1] as f32, self.fov);
        #[cfg(any(test, feature = "qualification"))]
        if let Some([x, y, z, pitch, yaw]) = self.eye {
            return Camera {
                eye: Vec3::new(x, y, z),
                pitch,
                yaw,
                ..cam
            };
        }
        cam
    }
    pub fn advance(&mut self, delta: Duration, paused: bool) -> Result<u32> {
        crate::interface::Scrub::flush(&mut self.game, &mut self.ui);
        let n = self.game.advance(delta, paused)?;
        crate::interface::Scrub::reconcile(&self.game, &mut self.ui);
        // A preloaded world has no age until activation. Drawing a frozen
        // frame again while textures stream must not change its grading.
        if !paused || !self.game.can_pause() {
            self.world.age = self.world.age.saturating_add(delta);
        }
        if self.ui.zones_visible() {
            self.game.request_zones()?;
        }
        self.ui.chat.sync(&mut self.game)?;
        self.ui.update(&self.game, delta);
        self.ui.reconcile_camera(&mut self.game);
        self.presence.update(&self.game, self.address);
        Ok(n)
    }
    /// Poll menu requests and deliver audio previews on the update path,
    /// even if the surface is occluded or a presentation is skipped.
    pub fn advance_menu(&mut self, menu: &mut crate::lobby::Lobby) {
        #[cfg(feature = "audio")]
        menu.apply_audio(self.game.sound.as_deref_mut());
        self.fov = menu.options.fov;
        self.game.spectate_smooth = menu.options.profile.data.spectate_smooth;
        self.world
            .set_video(&menu.options.profile.data.video, menu.options.exposure);
        menu.sync(&mut self.game);
    }
    /// Prime software pipelines on the disposable loading target, even on an empty map.
    pub fn warm_frame(
        &mut self,
        gpu: &Gpu,
        color: &TextureView,
        depth: &TextureView,
    ) -> Result<SubmissionIndex> {
        self.prepare_frame(gpu, None)?;
        self.submit_view(gpu, color, depth, None, |pass| {
            self.actors.warm(gpu, pass, &self.world, self.camera());
        })
    }

    pub fn frame(
        &mut self,
        gpu: &Gpu,
        color: &TextureView,
        depth: &TextureView,
    ) -> Result<SubmissionIndex> {
        self.draw(gpu, color, depth, None)
    }

    pub fn input_received(&mut self, now: Instant) {
        self.ui.latency.input(now);
    }
    pub fn acquired(&mut self, wait: Duration) {
        self.game.acquire_wait = wait;
    }

    pub fn draw(
        &mut self,
        gpu: &Gpu,
        color: &TextureView,
        depth: &TextureView,
        settings: Option<&mut crate::lobby::Lobby>,
    ) -> Result<SubmissionIndex> {
        self.draw_with_timestamps(gpu, color, depth, settings, None)
    }

    /// Carve-owned steady frame work, up to command encoder creation.
    pub(crate) fn prepare_frame(
        &mut self,
        gpu: &Gpu,
        settings: Option<&crate::lobby::Lobby>,
    ) -> Result<()> {
        // Called after swapchain acquisition, including on the native path.
        self.ui
            .latency
            .prepare(Instant::now(), self.game.acquire_wait);
        let camera = self.camera();
        self.ui.prepare_inspection(&self.game, camera);
        self.world.sync_brushes(gpu, &self.game);
        self.world.prepare(gpu, camera);
        self.actors
            .prepare(gpu, &self.game, camera, self.size[1], &self.ui);
        if settings.is_some() || self.ui.needs_viewport(&self.game.controls) {
            self.hud
                .sync_viewport(gpu, self.size, self.ui.mode_hud.scale)?;
        }
        if let Some(menu) = settings {
            self.hud.prepare_settings(gpu, menu, &self.game, &self.ui)?;
        } else {
            #[cfg(all(test, feature = "audio"))]
            let start = Instant::now();
            self.hud.prepare(gpu, &self.game, &self.ui);
            #[cfg(all(test, feature = "audio"))]
            {
                self.hud.prepare_ns = start.elapsed().as_nanos();
            }
        }
        Ok(())
    }
    pub(crate) fn draw_with_timestamps(
        &mut self,
        gpu: &Gpu,
        color: &TextureView,
        depth: &TextureView,
        settings: Option<&mut crate::lobby::Lobby>,
        writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) -> Result<SubmissionIndex> {
        self.prepare_frame(gpu, settings.as_deref())?;
        let id = self.submit_prepared(gpu, color, depth, writes)?;
        if let Some(menu) = settings {
            menu.submitted(self.hud.menu_geometry(), self.size, Some(&self.game));
        }
        Ok(id)
    }

    fn submit_view(
        &self,
        gpu: &Gpu,
        color: &TextureView,
        depth: &TextureView,
        writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
        actors: impl FnOnce(&mut wgpu::RenderPass<'_>),
    ) -> Result<SubmissionIndex> {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = view_pass(&mut encoder, color, depth, writes);
            self.world.draw(&mut pass);
            actors(&mut pass);
            self.hud.draw(&mut pass);
        }
        gpu.submit(encoder)
    }

    pub(crate) fn submit_prepared(
        &mut self,
        gpu: &Gpu,
        color: &TextureView,
        depth: &TextureView,
        writes: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) -> Result<SubmissionIndex> {
        let id = self.submit_view(gpu, color, depth, writes, |pass| {
            self.actors.draw(pass, &self.world);
        })?;
        if !self.paused() {
            self.ui
                .submitted(self.hud.geometry(), &self.game, self.size);
        }
        self.ui.draws =
            self.world.plan.draws.len() + self.actors.draws() + usize::from(self.hud.visible());
        Ok(id)
    }
    pub fn presented(&mut self, dt: Duration) {
        self.ui.latency.presented(dt);
        if let Some(then) = self.committed.take() {
            println!(
                "Transferred  {}  {:.1} ms from Commit  device_opens={}",
                self.game.arena.name,
                then.elapsed().as_secs_f64() * 1000.,
                self.game.device_opens()
            );
        }
        self.frames += 1;
        self.clock += dt;
        if self.clock >= Duration::from_millis(330) {
            self.ui.fps = self.frames as f32 / self.clock.as_secs_f32();
            self.frames = 0;
            self.clock = Duration::ZERO;
        }
    }
    pub fn paused(&self) -> bool {
        self.game.controls.modal() == ClientModal::Lobby
    }
    pub fn report(&self, gpu: &Gpu) {
        if self.game.view.hud.watching.is_some() {
            println!("spectator fraction  {:.8}", self.game.ghost_fraction());
        }
        #[cfg(any(test, feature = "qualification"))]
        println!(
            "grading  exposure {:.3}  LUT weight {:.4}",
            self.world.exposure,
            self.world.correction_weight(self.camera().eye)
        );
        for (entity, r) in self.world.rotated_brushes() {
            println!(
                "hinge  {entity}  {:?} {:?} {:?}",
                r.x_axis, r.y_axis, r.z_axis
            );
        }
        for (entity, translation) in self.world.moved_brushes() {
            println!("moved  {entity}  {translation:?}");
        }
        println!(
            "actors  {} runners  {} zones  {} translucent ghosts in {} draws",
            self.actors.runners,
            self.actors.zones,
            self.actors.ghost_count,
            self.actors.ghost_draws()
        );
        println!(
            "view  {:?}  cluster {}  {} draws ({} world)  {} triangles  {} geometry bytes  validation errors {}",
            self.camera(),
            self.world.plan.cluster(),
            self.ui.draws,
            self.world.plan.draws.len(),
            self.world.plan.indices.len() / 3,
            self.world.geometry_bytes,
            gpu.errors()
        );
        println!(
            "{} ticks  {} stalls  {} I/O overflows  speed {:.3}  {:?}  {:?}",
            self.game.ticks,
            self.game.stalls,
            self.game.overflows,
            self.game.view.player.speed(),
            self.game.view.hud,
            self.game.network()
        );
        for (i, line) in self.ui.text.log.iter().rev().take(8).enumerate() {
            let label = if i == 0 { "latest" } else { "prior" };
            println!("{label}  {line}");
        }
    }
}

#[cfg(all(test, target_os = "linux", feature = "audio"))]
mod mass;
