use crate::{
    config::{Endpoint, Mouse, Profile},
    input::Bindings,
    interface::ClientModal,
};
use anyhow::{Context, Result, bail, ensure};
use carve_net::ServerInfo;
use carve_server::Rules;
use carve_server::{Catalog, map_name};
use std::{
    ffi::OsString,
    net::SocketAddr,
    path::{Path, PathBuf},
};

pub const USAGE: &str = "carve-client [map.bsp] [options]   (no map opens the main menu)
  --config FILE      read and save client preferences, default client.toml
  --no-config        ignore client.toml and keep changes in memory
  --maps-dir DIR     local BSP directory for the browser and online play
  --map NAME         local map by name
  --props-dir DIR    look for <map>.cvp collision data
  --import-cfg FILE  migrate known binds and mouse settings into client.toml
  --no-game          procedural surfaces, no game archives or Steam discovery
  --vis FILE         use a matching .cvmap-vis cache, optionally alongside a BSP
  --sim FILE         load collision from .cvmap-sim
  --game DIR         installation root containing cstrike and hl2, or CARVE_GAME
  --cfg FILE         import movement, look and timer bindings from bhop.cfg
  --no-cfg           keep built-in WASD, Space, Ctrl, Shift and mouse bindings
  --name NAME        local record name or LAN display name
  --db PATH          SQLite WAL file for singleplayer, default carve.sqlite
  --connect IP:PORT  query server and open the matching local map
  --cache DIR        cache local simulation and visual pairs, default carve-cache
  --no-cache         skip local caching and FastDL
  --props FILE       load a matching collision-only .cvp supplement
  --no-props         no automatic model collision import for local play
  --preset NAME      auto, surf, surf_66, bhop, bhop_100 or sdk (SDK reference body)
  --tick RATE        66.666, 100 or 128 Hz
  --auto on|off      automatic jump on landing
  --ramp-fix on|off  surf contact recovery
  --jump-align on|off  align takeoff to the ground probe
  --contact-offset on|off  extra CS:S airborne world clearance
  --equalize-weapon-speed on|off  use the full run speed with every weapon
  --speed NUMBER     ground run speed
  --air-accel NUM    air acceleration
  --max-velocity NUM per-axis velocity cap
  --shaded           BSP geometry, reflectivity and lightmaps only
  --textured         mount embedded models, materials and installed packs (default)
  --texture-limit N  prefer a mip no larger than N, default 1024
  --rgba             decode block textures on the CPU
  --no-pvs           disable cluster visibility culling
  --size WxH         initial window or offscreen image, default 1600x900
  --no-blur-pause    keep Spectate visible on focus loss (testing only)
  --fullscreen       borderless on the current monitor
  --fps RATE         frame cap, default 360, 0 uncapped
  --vsync            request FIFO presentation
  --frames N         exit after presenting N native window frames
  --fov DEGREES      horizontal at 4:3, default 90
  --sensitivity N    override cfg sensitivity
  --exposure N       lightmap exposure, default 2
  --stats            show frame and tick information
  --zones            show local timing zones
  --no-hud           hide the movement overlay (Ctrl+F7 opens HUD Studio)
  --command LINE     enqueue a console command at join, repeatable
  --render FILE.png  render one offscreen view, no window
  --camera 'X Y Z PITCH YAW'  override the offscreen eye
  --settle SECONDS   advance the local simulation before capture, default 0.75
  --panel NAME       play, chat, menu, console, scores, home, maps, favorites, connect, ranks, practice, settings or binds
  --benchmark N      time N offscreen frames after a warmup
  --freeze-reference FILE   freeze fully textured pixels for a local benchmark
  --reference FILE   qualify the first matching textured frame in a benchmark
  --drive            hold forward and jump during an offscreen run
  --jump-after SEC   jump after this much ground time in --drive, default 0.32";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Home,
    Ranks,
    Practice,
    HubMaps,
    Sheet(carve_net::menu::Kind),
    Maps,
    Favorites,
    Connect,
    Settings,
    Binds,
}

/// An authenticated catalog supplies the two digests even when the server
/// cannot distribute this map. Preserve them through the loading thread.
#[derive(Debug, Clone)]
pub struct MapIssue {
    pub map: String,
    pub expected: String,
    pub supplement: Option<String>,
    pub searched: Vec<String>,
    pub mismatch: bool,
}
impl MapIssue {
    pub(crate) fn new(
        info: ServerInfo,
        id: carve_sim::ContentIdentity,
        checked: &[PathBuf],
        mismatch: bool,
    ) -> Self {
        Self {
            map: info.map.to_string(),
            expected: carve_db::blob::hex(id.map_sha256),
            supplement: (info.identity.supplement != 0)
                .then(|| carve_db::blob::hex(id.supplement_sha256)),
            searched: checked.iter().map(|p| p.display().to_string()).collect(),
            mismatch,
        }
    }
    pub fn title(&self) -> &'static str {
        if self.mismatch {
            "Map version differs"
        } else {
            "Map needed"
        }
    }
}
impl std::fmt::Display for MapIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}  {}.bsp  expected map SHA-256 {}",
            self.title(),
            self.map,
            self.expected
        )?;
        if let Some(s) = &self.supplement {
            write!(f, "  collision SHA-256 {s}")?;
        }
        write!(
            f,
            "  checked {}. Point maps_dir at the folder containing the matching CS:S map and reconnect.",
            self.searched.join(", ")
        )
    }
}
impl std::error::Error for MapIssue {}

pub struct Level {
    pub path: PathBuf,
    pub info: Option<ServerInfo>,
    pub cooked: Option<PathBuf>,
    pub visual: Option<PathBuf>,
    pub props: Option<PathBuf>,
    pub auto_props: bool,
    pub(crate) decoded: crate::cache::Decoded,
    pub(crate) hub_key: Option<carve_sim::Hash>,
    pub(crate) expected: Option<carve_sim::ContentIdentity>,
    pub(crate) checked: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub profile: Profile,
    pub page: Page,
    pub maps_dir: PathBuf,
    pub props_dir: Option<PathBuf>,
    pub path: Option<PathBuf>,
    pub game: Option<PathBuf>,
    pub no_game: bool,
    pub visual: Option<PathBuf>,
    pub simulation: Option<PathBuf>,
    pub binds: Bindings,
    pub name: String,
    pub db: Option<PathBuf>,
    pub connect: Option<SocketAddr>,
    pub link: Option<crate::link::Link>,
    pub cache: Option<PathBuf>,
    pub props: Option<PathBuf>,
    pub auto_props: bool,
    pub rules: Rules,
    pub shaded: bool,
    pub texture_limit: u32,
    pub native_bc: bool,
    pub cull: bool,
    pub size: [u32; 2],
    pub no_blur_pause: bool,
    pub fullscreen: bool,
    pub fps: u32,
    pub vsync: bool,
    pub frames: usize,
    pub fov: f32,
    pub exposure: f32,
    pub stats: bool,
    pub zones: bool,
    pub hud: bool,
    pub crosshair: bool,
    pub commands: Vec<carve_net::Text>,
    pub render: Option<PathBuf>,
    pub camera: Option<[f32; 5]>,
    pub settle: f32,
    pub panel: ClientModal,
    pub scores: bool,
    pub benchmark: usize,
    pub(crate) reference: Option<(PathBuf, bool)>,
    pub drive: bool,
    pub jump_after: f32,
}

fn install(path: &Path) -> Option<PathBuf> {
    let dir = path.ancestors().skip(1).find(|p| {
        p.file_name()
            .and_then(|v| v.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("cstrike"))
    })?;
    dir.parent().map(Path::to_owned)
}

fn detect_install() -> Option<PathBuf> {
    let relative = "steamapps/common/Counter-Strike Source";
    let mut steam = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for dir in [
            "snap/steam/common/.local/share/Steam",
            ".local/share/Steam",
            ".steam/steam",
            ".var/app/com.valvesoftware.Steam/.local/share/Steam",
            "Library/Application Support/Steam",
        ] {
            steam.push(home.join(dir));
        }
    }
    for key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(dir) = std::env::var_os(key) {
            steam.push(PathBuf::from(dir).join("Steam"));
        }
    }
    steam
        .into_iter()
        .map(|p| p.join(relative))
        .find(|p| p.join("cstrike").is_dir())
}

impl Options {
    pub fn local_physics(&self, name: &str) -> Result<carve_sim::Physics> {
        self.profile.data.maps.resolve(name, &self.rules)
    }
    pub fn from_env() -> Result<Option<Self>> {
        Self::parse(std::env::args_os().skip(1).collect())
    }

    pub fn offscreen(&self) -> bool {
        self.render.is_some() || self.benchmark > 0
    }
    pub fn in_lobby(&self) -> bool {
        self.path.is_none() && self.connect.is_none()
    }

    pub(crate) fn parse(mut args: Vec<OsString>) -> Result<Option<Self>> {
        if args.iter().any(|a| a == "--help" || a == "-h") {
            println!("{USAGE}");
            return Ok(None);
        }
        let mut required = false;
        let path = if let Some(i) = args
            .iter()
            .position(|a| a == "--config" || a == "--no-config")
        {
            if args.remove(i) == "--no-config" {
                None
            } else {
                ensure!(i < args.len(), "missing --config file");
                required = !args.iter().any(|a| a == "--import-cfg");
                Some(PathBuf::from(args.remove(i)))
            }
        } else {
            Some(PathBuf::from("client.toml"))
        };
        let profile = Profile::load(path, required)?;
        let c = &profile.data;
        let mut args = args.into_iter();
        let mut cfg = None;
        let mut import = false;
        let mut auto_cfg = !profile.loaded;
        let mut sens = None;
        let mut maps_dir = c.maps_dir.as_deref().map(|d| profile.resolve(d));
        let mut explicit_maps = false;
        let mut explicit_game = false;
        let mut explicit_name = false;
        let mut options = Self {
            path: None,
            visual: None,
            simulation: None,
            no_game: false,
            maps_dir: PathBuf::new(),
            props_dir: c.props_dir.as_deref().map(|d| profile.resolve(d)),
            game: c
                .steam_autodiscovery
                .then(|| std::env::var_os("CARVE_GAME"))
                .flatten()
                .map(PathBuf::from)
                .or_else(|| c.game.as_deref().map(|d| profile.resolve(d))),
            binds: c.bindings()?,
            name: c.name.clone(),
            db: None,
            connect: None,
            link: None,
            cache: c.cache_enabled.then(|| profile.resolve(&c.cache)),
            props: None,
            auto_props: c.auto_props,
            rules: Rules::default(),
            shaded: c.video.shaded,
            texture_limit: c.video.texture_limit,
            native_bc: true,
            cull: true,
            size: [c.video.width, c.video.height],
            no_blur_pause: false,
            fullscreen: c.video.fullscreen,
            fps: c.video.fps,
            vsync: c.video.vsync,
            frames: 0,
            fov: c.video.fov,
            exposure: c.video.exposure,
            stats: c.hud.options.stats,
            zones: c.hud.options.zones,
            hud: c.hud.options.enabled,
            crosshair: c.hud.options.crosshair,
            commands: vec![],
            render: None,
            camera: None,
            settle: 0.75,
            panel: ClientModal::Play,
            scores: false,
            page: Page::Home,
            benchmark: 0,
            reference: None,
            drive: false,
            jump_after: 0.32,
            profile,
        };
        let o = &mut options;
        while let Some(flag) = args.next() {
            let flag = flag.to_str().context("invalid option")?;
            match flag {
                arg if arg.starts_with("carve:") => {
                    ensure!(o.link.is_none(), "only one invitation at a time");
                    o.link = Some(crate::link::Link::parse(arg)?);
                }
                arg if !arg.starts_with('-') => {
                    ensure!(o.path.is_none(), "specify one map");
                    o.path = Some(arg.into());
                }
                "--no-cfg" => {
                    ensure!(!import, "--no-cfg conflicts with --import-cfg");
                    auto_cfg = false;
                    o.binds = Bindings::default();
                    cfg = None;
                }
                "--no-cache" => o.cache = None,
                "--no-props" => o.auto_props = false,
                "--no-game" => o.no_game = true,
                "--shaded" => o.shaded = true,
                "--textured" => o.shaded = false,
                "--rgba" => o.native_bc = false,
                "--no-pvs" => o.cull = false,
                "--no-blur-pause" => o.no_blur_pause = true,
                "--fullscreen" => o.fullscreen = true,
                "--vsync" => o.vsync = true,
                "--stats" => o.stats = true,
                "--zones" => o.zones = true,
                "--no-hud" => o.hud = false,
                "--drive" => o.drive = true,
                _ => {
                    let value = args
                        .next()
                        .with_context(|| format!("missing argument to {flag}"))?;
                    let text = || value.to_str().context("expected text");
                    match flag {
                        "--vis" => o.visual = Some(value.into()),
                        "--sim" => o.simulation = Some(value.into()),
                        "--game" => {
                            explicit_game = true;
                            o.game = Some(value.into());
                        }
                        "--map" => {
                            ensure!(o.path.is_none(), "specify one map");
                            o.path = Some(value.into());
                        }
                        "--maps" | "--maps-dir" => {
                            explicit_maps = true;
                            maps_dir = Some(PathBuf::from(value));
                        }
                        "--props-dir" => o.props_dir = Some(value.into()),
                        "--cfg" | "--import-cfg" => {
                            ensure!(cfg.is_none(), "specify one cfg");
                            import = flag == "--import-cfg";
                            cfg = Some(PathBuf::from(value));
                        }
                        "--name" => {
                            explicit_name = true;
                            o.name = text()?.to_owned();
                        }
                        "--db" => o.db = Some(value.into()),
                        "--connect" => o.connect = Some(text()?.parse()?),
                        "--cache" => o.cache = Some(value.into()),
                        "--props" => o.props = Some(value.into()),
                        "--texture-limit" => o.texture_limit = text()?.parse()?,
                        "--size" => {
                            let (w, h) = text()?
                                .split_once(['x', 'X'])
                                .context("size is WIDTHxHEIGHT")?;
                            o.size = [w.parse()?, h.parse()?];
                        }
                        "--fps" => o.fps = text()?.parse()?,
                        "--frames" => o.frames = text()?.parse()?,
                        "--fov" => o.fov = text()?.parse()?,
                        "--sensitivity" => sens = Some(text()?.parse::<f32>()?),
                        "--exposure" => o.exposure = text()?.parse()?,
                        "--command" => {
                            ensure!(o.commands.len() < 16, "at most 16 join commands");
                            o.commands.push(
                                carve_net::Text::from(text()?)
                                    .ok()
                                    .context("startup command too long")?,
                            );
                        }
                        "--render" => o.render = Some(value.into()),
                        "--settle" => o.settle = text()?.parse()?,
                        "--jump-after" => {
                            o.drive = true;
                            o.jump_after = text()?.parse()?;
                            ensure!(
                                (0. ..=120.).contains(&o.jump_after),
                                "jump delay outside range"
                            );
                        }
                        "--freeze-reference" | "--reference" => {
                            ensure!(
                                o.reference.is_none(),
                                "one benchmark reference per invocation"
                            );
                            o.reference = Some((value.into(), flag == "--freeze-reference"));
                        }
                        "--benchmark" => {
                            o.benchmark = text()?.parse()?;
                            ensure!((1..=1_000_000).contains(&o.benchmark), "frame count");
                        }
                        "--panel" => {
                            let name = text()?;
                            o.scores = name == "scores";
                            o.panel = match name {
                                "scores" => ClientModal::Play,
                                "play" => ClientModal::Play,
                                "menu" => ClientModal::Lobby,
                                "chat" => ClientModal::Chat,
                                "console" => ClientModal::Console,
                                name => {
                                    o.page = match name {
                                        "home" => Page::Home,
                                        "ranks" => Page::Ranks,
                                        "practice" => Page::Practice,
                                        "maps" => Page::Maps,
                                        "favorites" => Page::Favorites,
                                        "connect" => Page::Connect,
                                        "settings" => Page::Settings,
                                        "binds" => Page::Binds,
                                        _ => bail!("unknown panel {name}"),
                                    };
                                    ClientModal::Play
                                }
                            }
                        }
                        "--camera" => {
                            let v = text()?
                                .split_ascii_whitespace()
                                .map(str::parse)
                                .collect::<Result<Vec<f32>, _>>()?;
                            ensure!(
                                v.len() == 5
                                    && v.iter().all(|v| v.abs() <= 1e7)
                                    && v[3].abs() <= 90.,
                                "camera is 'x y z pitch yaw'"
                            );
                            o.camera = Some([v[0], v[1], v[2], v[3], v[4]]);
                        }
                        _ => o.rules.set(flag, text()?)?,
                    }
                }
            }
        }
        ensure!(
            o.name.trim() == o.name
                && !o.name.is_empty()
                && o.name.len() <= 48
                && !o.name.chars().any(char::is_control),
            "invalid player name"
        );
        let [w, h] = o.size;
        ensure!(
            (320..=8192).contains(&w) && (180..=8192).contains(&h) && w * h <= 32 * 1024 * 1024,
            "unsupported size"
        );
        ensure!(
            (30. ..=150.).contains(&o.fov) && (0.1..=16.).contains(&o.exposure),
            "invalid FOV or exposure"
        );
        ensure!(
            (64..=4096).contains(&o.texture_limit)
                && o.fps <= 4000
                && o.frames <= 1_000_000
                && (o.frames == 0 || !o.offscreen())
                && (0. ..=120.).contains(&o.settle),
            "render settings outside range"
        );
        if let Some((file, freeze)) = &o.reference {
            ensure!(
                o.benchmark > 0
                    && o.connect.is_none()
                    && !o.shaded
                    && !o.no_game
                    && o.page == Page::Home
                    && o.panel == ClientModal::Play,
                "texture verification requires a local textured --benchmark in play view"
            );
            ensure!(
                *freeze != file.try_exists()?,
                "require a new freeze file or an existing --reference"
            );
        }
        ensure!(
            o.render
                .as_ref()
                .is_none_or(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("png"))),
            "use a .png output file"
        );
        ensure!(
            o.offscreen()
                || (!o.drive && !o.scores && o.camera.is_none() && o.panel == ClientModal::Play),
            "camera, drive and panel require --render or --benchmark"
        );
        ensure!(
            o.page != Page::Connect || o.in_lobby(),
            "lobby panels cannot open a map"
        );
        if o.path
            .as_ref()
            .and_then(|p| p.extension())
            .is_some_and(|s| s == "cvmap-vis")
        {
            ensure!(o.visual.is_none(), "specify one visual cache");
            o.visual = o.path.take();
        }
        if let Some(vis) = &o.visual {
            ensure!(vis.is_file(), "missing visual cache {}", vis.display());
            let raw = vis.with_extension("bsp");
            if o.path.is_none() {
                o.path = Some(if raw.is_file() { raw } else { vis.clone() });
            }
            let sim = vis.with_extension("cvmap-sim");
            if o.simulation.is_none() && sim.is_file() {
                o.simulation = Some(sim);
            }
            ensure!(
                o.simulation.is_some() || o.path.as_ref() != Some(vis),
                "visual cache requires .cvmap-sim or a local BSP"
            );
        }
        ensure!(
            o.simulation.is_none() || o.path.is_some(),
            "--sim needs a BSP or visual cache"
        );
        ensure!(
            o.link.is_none()
                || (o.in_lobby() && o.commands.is_empty() && !o.offscreen() && !import),
            "invitations must be opened on their own"
        );
        if o.no_game {
            ensure!(!explicit_game, "--no-game conflicts with --game");
            o.game = None;
            auto_cfg = false;
            o.shaded = true;
        }
        ensure!(
            !o.in_lobby() || (o.camera.is_none() && !o.drive && !o.scores && o.benchmark == 0),
            "a gameplay capture needs a map or server"
        );
        if let Some(address) = o.connect {
            Endpoint {
                address,
                name: String::new(),
            }
            .validate()?;
        }
        o.game = o.game.take().or_else(|| {
            if o.no_game || !o.profile.data.steam_autodiscovery {
                return None;
            }
            o.path
                .as_deref()
                .and_then(install)
                .or_else(|| maps_dir.as_deref().and_then(install))
                .or_else(detect_install)
        });
        o.maps_dir = maps_dir
            .or_else(|| {
                o.path
                    .as_deref()
                    .filter(|p| p.is_file())
                    .and_then(|p| p.parent().filter(|dir| !dir.as_os_str().is_empty()))
                    .map(Path::to_owned)
            })
            .or_else(|| {
                o.game
                    .as_ref()
                    .map(|game| game.join("cstrike/download/maps"))
            })
            .unwrap_or_else(|| PathBuf::from("maps"));
        if let Some(p) = &mut o.path
            && !p.is_file()
        {
            let name = p.to_str().context("map name must be UTF-8")?;
            let result = Catalog::scan(&o.maps_dir).and_then(|lib| Ok(lib.get(name)?.path.clone()));
            *p = match (result, &o.game) {
                (Ok(path), _) => path,
                (Err(err), Some(game)) if !explicit_maps => {
                    Catalog::scan(&game.join("cstrike/maps"))
                        .and_then(|lib| Ok(lib.get(name)?.path.clone()))
                        .map_err(|_| err)?
                }
                (Err(err), _) => return Err(err),
            };
        }
        if cfg.is_none()
            && auto_cfg
            && let Some(game) = &o.game
        {
            let file = game.join("cstrike/cfg/bhop.cfg");
            if file.is_file() {
                cfg = Some(file);
            }
        }
        if let Some(file) = cfg {
            let imported = o
                .binds
                .read(&file)
                .with_context(|| file.display().to_string())?;
            println!(
                "cfg {}  supported {} binds, {} settings  |  skipped {} binds, {} other lines (unsupported, chained or invalid)",
                file.display(),
                imported.binds,
                imported.settings,
                imported.ignored_binds,
                imported.ignored_lines
            );
        }
        o.binds.default_watch_key();
        if let Some(v) = sens {
            ensure!((0.001..=100.).contains(&v), "invalid sensitivity");
            o.binds.sensitivity = v;
        }
        if import {
            let dest = o
                .profile
                .path
                .clone()
                .context("--import-cfg requires a config destination")?;
            let abs = |p: &Path| std::path::absolute(p).map_err(anyhow::Error::from);
            print!(
                "Compatibility diff relative to {}\n{}",
                dest.display(),
                o.binds.diff(&o.profile.data.bindings()?)
            );
            o.profile.migrate(|c| {
                c.binds = Some(o.binds.pairs());
                c.mouse = Mouse::from(&o.binds);
                if explicit_name {
                    c.name = o.name.clone();
                }
                if explicit_game {
                    c.game = o.game.as_deref().map(abs).transpose()?;
                }
                if explicit_maps {
                    c.maps_dir = Some(abs(&o.maps_dir)?);
                }
                Ok(())
            })?;
            println!("Saved {} binds  {}", o.binds.pairs().len(), dest.display());
            if o.in_lobby() && !o.offscreen() {
                return Ok(None);
            }
        }
        Ok(Some(options))
    }

    pub fn select_local(&mut self, name: &str) -> Result<()> {
        self.path = Some(Catalog::scan(&self.maps_dir)?.get(name)?.path.clone());
        self.connect = None;
        self.props = None;
        self.visual = None;
        self.simulation = None;
        Ok(())
    }

    pub fn select_remote(&mut self, address: SocketAddr) {
        self.path = None;
        self.connect = Some(address);
        self.props = None;
        self.visual = None;
        self.simulation = None;
    }

    /// Keep a remote server authoritative across level changes. The next
    /// query will resolve its current map even if it rotates again meanwhile.
    pub fn follow(&mut self, name: &str) -> Result<()> {
        if let Some(address) = self.connect {
            self.select_remote(address);
        } else {
            self.select_local(name)?;
        }
        self.commands.clear();
        println!("Loading local map  {name}");
        Ok(())
    }

    pub fn ticket(&self) -> Result<Option<carve_net::auth::Ticket>> {
        self.profile
            .data
            .auth_ticket
            .as_ref()
            .map(|p| carve_net::auth::Ticket::load(&self.profile.resolve(p)))
            .transpose()
    }
    /// The preflight and optional verified transfer run on the loading worker.
    /// No name from a datagram is passed to the filesystem as a path.
    pub fn resolve_level(&self, running: impl Fn() -> bool) -> Result<Level> {
        self.resolve_world(None, running)
    }

    pub(crate) fn resolve_world(
        &self,
        route: Option<&carve_net::auth::Resume>,
        running: impl Fn() -> bool,
    ) -> Result<Level> {
        let destination = route.and_then(|r| r.scene());
        let info = if let Some(scene) = destination {
            Some(scene)
        } else if let Some(address) = self.connect {
            let reply =
                carve_net::query_while(address, std::time::Duration::from_secs(3), &running)?;
            println!(
                "server  {}  {}  {}  {} Hz  {}/{}  {:.2} ms",
                reply.info.name,
                reply.info.map,
                reply.info.mode.label(),
                reply.info.physics.rate.label(),
                reply.info.players,
                reply.info.capacity,
                reply.ping.as_secs_f64() * 1000.
            );
            Some(reply.info)
        } else {
            None
        };
        // Discovery is an untrusted routing hint. Only the signed preflight
        // selects the scene, download descriptors and signer for this Join.
        let preflight = |address, identity, trust: &carve_net::HubTrust| -> Result<_> {
            Ok(carve_net::Remote::manifest_for(
                address,
                &self.name,
                identity,
                carve_net::auth::Credentials {
                    trust,
                    ticket: self.ticket()?.as_ref(),
                    resume: route,
                },
                &running,
            )?)
        };
        let (info, manifest, hub_key) = if let Some(hint) = info {
            let addr = self.connect.context("missing server address")?;
            let (bound, manifest, key) =
                preflight(addr, hint.identity, &self.profile.hub_trust(addr)?)?;
            ensure!(
                bound.identity.same_gameplay(hint.identity) && bound.map == hint.map,
                "server rotated before preflight"
            );
            self.profile.remember_hub(addr, key)?;
            (Some(bound), Some(manifest), Some(key))
        } else {
            (None, None, None)
        };
        let expected = manifest.as_ref().map(|m| m.content);
        let mut checked = vec![];
        let mut decoded = crate::cache::Decoded::default();
        let mut cooked = self.simulation.clone();
        let mut visual = self.visual.clone();
        let path = if let Some(path) = &self.path {
            if let Some(info) = &info {
                ensure!(
                    map_name(path)?.eq_ignore_ascii_case(&info.map),
                    "Server is on {}. Omit the map argument to follow automatically.",
                    info.map
                );
            }
            checked.push(path.clone());
            path.clone()
        } else {
            let info = info.context("no map selected")?;
            let manifest = manifest.as_ref().context("missing map manifest")?;
            let mut local = None;
            let fallback = self.game.iter().flat_map(|root| {
                [
                    root.join("cstrike/download/maps"),
                    root.join("cstrike/maps"),
                ]
            });
            for dir in std::iter::once(self.maps_dir.clone()).chain(fallback) {
                if checked.contains(&dir) {
                    continue;
                }
                checked.push(dir.clone());
                if dir.is_dir()
                    && let Ok(entry) = Catalog::scan(&dir)?.get(&info.map)
                {
                    local = Some(entry.path.clone());
                    break;
                }
            }
            let prefs = &self.profile.data.fastdl;
            let has = |kind| manifest.files.iter().any(|f| f.format == kind);
            let standalone = has(carve_net::Format::Bsp)
                || (has(carve_net::Format::CvmapSim) && has(carve_net::Format::CvmapVis));
            if info.has(carve_net::ServerInfo::FASTDL)
                && prefs.enabled
                && (local.is_some() || standalone)
                && let Some(cache) = &self.cache
            {
                let address = self.connect.context("missing address")?;
                let ready = prefs.fetch(
                    &cache.join("fastdl"),
                    local,
                    info,
                    manifest,
                    &running,
                    || {
                        ensure!(running(), "World changed");
                        let trust = carve_net::HubTrust::Pinned(vec![
                            hub_key.context("missing Hub signer")?,
                        ]);
                        let (now, current, _) = preflight(address, info.identity, &trust)
                            .context("Hub or map changed during download")?;
                        ensure!(&current == manifest, "manifest changed during download");
                        Ok(now)
                    },
                )?;
                cooked = ready.cooked;
                visual = ready.visual;
                decoded = ready.data;
                ready.path
            } else {
                local.ok_or_else(|| MapIssue::new(info, manifest.content, &checked, false))?
            }
        };
        let mut props = self.props.clone();
        let wants_props = cooked.is_none() && info.is_none_or(|i| i.identity.supplement != 0);
        if wants_props && self.auto_props && props.is_none() {
            let name = map_name(&path)?;
            for cvp in self
                .props_dir
                .iter()
                .map(|dir| dir.join(format!("{name}.cvp")))
                .chain(std::iter::once(path.with_extension("cvp")))
            {
                checked.push(cvp.clone());
                if cvp.is_file() {
                    props = Some(cvp);
                    break;
                }
            }
        }
        let auto_props = self.auto_props
            && !self.no_game
            && (!self.shaded || info.is_some())
            && props.is_none()
            && wants_props;
        if let (Some(i), Some(content)) = (info, expected)
            && i.identity.supplement != 0
            && cooked.is_none()
            && props.is_none()
            && !auto_props
        {
            return Err(MapIssue::new(i, content, &checked, true).into());
        }
        Ok(Level {
            path,
            cooked,
            visual,
            info,
            props,
            auto_props,
            decoded,
            hub_key,
            expected,
            checked,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn options(args: &[&str]) -> Result<Options> {
        Options::parse(args.iter().map(OsString::from).collect())?
            .context("expected launch options")
    }

    #[test]
    fn migration_is_versioned_and_backed_up_before_each_change() -> Result<()> {
        use std::{
            fs,
            time::{SystemTime, UNIX_EPOCH},
        };
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tests")
            .join(format!(
                "import-{}-{}",
                std::process::id(),
                SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
            ));
        fs::create_dir_all(&dir)?;
        let config = dir.join("client.toml");
        let cfg = dir.join("bhop.cfg");
        let initial = "# retain me\n[mouse]\nsensitivity=2.1\n";
        fs::write(&config, initial)?;
        let migrate = || {
            Options::parse(vec![
                "--config".into(),
                config.clone().into_os_string(),
                "--import-cfg".into(),
                cfg.clone().into_os_string(),
            ])
        };
        fs::write(&cfg, "cl_yawspeed 360\nbind x +right\nexec unknown\n")?;
        assert!(migrate()?.is_none());
        let next = fs::read_to_string(&config)?;
        assert!(next.contains("# retain me"));
        let saved = Profile::load(Some(config.clone()), true)?;
        let b = saved.data.bindings()?;
        assert_eq!(b.cl_yawspeed, 360.);
        assert!(b.diff(&Bindings::default()).contains("+right"));
        fs::write(&cfg, "cl_yawspeed 45")?;
        migrate()?;
        assert_eq!(fs::read_to_string(dir.join("client.toml.bak"))?, initial);
        assert_eq!(fs::read_to_string(dir.join("client.toml.bak.1"))?, next);
        assert_eq!(
            Profile::load(Some(config), true)?.data.mouse.cl_yawspeed,
            45.
        );
        Ok(())
    }
    #[test]
    fn browser_and_direct_launch_do_not_require_a_positional_map() -> Result<()> {
        let home = options(&["--no-config", "--no-cfg"])?;
        assert!(home.in_lobby());
        assert!(!home.no_blur_pause);
        assert!(options(&["--no-config", "--no-cfg", "--no-blur-pause"])?.no_blur_pause);
        assert_eq!(home.page, Page::Home);
        let remote = options(&["--no-config", "--connect", "[::1]:27025", "--no-cfg"])?;
        assert!(!remote.in_lobby());
        assert!(remote.path.is_none());
        assert_eq!(remote.connect, Some("[::1]:27025".parse()?));
        assert!(options(&["--no-config", "--connect", "0.0.0.0:0"]).is_err());
        Ok(())
    }

    #[test]
    fn hub_switch_releases_initial_cache_pins() -> Result<()> {
        let address = "127.0.0.1:27025".parse()?;
        let mut o = options(&[
            "--no-config",
            "--no-cfg",
            "--no-game",
            "--connect",
            "127.0.0.1:27025",
            "--maps-dir",
            "library",
        ])?;
        o.path = Some("first.bsp".into());
        o.props = Some("first.cvp".into());
        o.visual = Some("first.cvmap-vis".into());
        o.simulation = Some("first.cvmap-sim".into());
        o.select_remote(address);
        assert!(
            o.path.is_none() && o.props.is_none() && o.visual.is_none() && o.simulation.is_none()
        );
        assert_eq!(o.connect, Some(address));
        assert_eq!(o.maps_dir, Path::new("library"));
        assert!(o.no_game);
        Ok(())
    }

    #[test]
    fn example_is_usable_and_cli_does_not_mutate_saved_settings() -> Result<()> {
        let o = options(&[
            "--config",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../config/client.toml"),
            "--name",
            "trial",
            "--fps",
            "240",
            "--sensitivity",
            "2.5",
            "--shaded",
        ])?;
        assert_eq!(o.binds.labels(), ["W", "A", "S", "D", "SPACE", "CTRL"]);
        let defaults = options(&["--no-config", "--no-cfg"])?;
        assert_eq!(defaults.binds.labels(), o.binds.labels());
        assert_eq!(defaults.profile.data.hud, o.profile.data.hud);
        assert_eq!(defaults.profile.data.audio, o.profile.data.audio);
        assert_eq!(o.profile.data.mouse.sensitivity, 3.);
        assert_eq!(defaults.binds.sensitivity, o.profile.data.mouse.sensitivity);
        assert_eq!(o.name, "trial");
        assert_eq!(o.profile.data.name, "runner");
        assert_eq!(o.binds.sensitivity, 2.5);
        assert!(o.shaded);
        assert_eq!(o.fps, 240);
        assert_eq!(o.profile.data.video.fps, 360);
        assert_eq!(o.profile.data.favorites.len(), 2);
        Ok(())
    }
}
