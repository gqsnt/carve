use crate::{input::Bindings, interface::Panel};
use anyhow::{Context, Result, bail, ensure};
use carve_server::Rules;
use std::{
    ffi::OsString,
    net::SocketAddr,
    path::{Path, PathBuf},
};

pub const USAGE: &str = "carve-client <map.bsp> [options]
  --game DIR         installation root containing cstrike and hl2, or CARVE_GAME
  --cfg FILE         import movement, look and timer bindings from bhop.cfg
  --no-cfg           keep built-in ESDF, Space, Ctrl, Shift and mouse bindings
  --name NAME        local record name or LAN display name
  --db PATH          SQLite WAL file for singleplayer, default carve.sqlite
  --connect IP:PORT  join a Carve server with matching map and collision
  --cache DIR        cache expanded gameplay lumps, default carve-cache
  --no-cache         skip the expansion cache
  --props FILE       load a matching collision-only .cvp supplement
  --no-props         no automatic model collision import for local play
  --preset NAME      auto, surf, bhop, ksf, sj or sdk (SDK reference body)
  --tick RATE        66.666, 100 or 128 Hz
  --auto on|off      automatic jump on landing
  --ramp-fix on|off  surf contact recovery
  --speed NUMBER     ground run speed
  --air-accel NUM    air acceleration
  --max-velocity NUM per-axis velocity cap
  --shaded           BSP geometry, reflectivity and lightmaps only
  --textured         mount embedded models, materials and installed packs (default)
  --texture-limit N  prefer a mip no larger than N, default 1024
  --rgba             decode block textures on the CPU
  --no-pvs           disable cluster visibility culling
  --size WxH         initial window or offscreen image, default 1600x900
  --fullscreen       borderless on the current monitor
  --fps RATE         frame cap, default 360, 0 uncapped
  --vsync            request FIFO presentation
  --frames N         exit after presenting N native window frames
  --fov DEGREES      horizontal at 4:3, default 90
  --sensitivity N    override cfg sensitivity
  --exposure N       lightmap exposure, default 2
  --stats            show frame and tick information
  --zones            show local timing zones
  --no-hud           hide the movement overlay
  --command LINE     enqueue a console command at join, repeatable
  --render FILE.png  render one offscreen view, no window
  --camera 'X Y Z PITCH YAW'  override the offscreen eye
  --settle SECONDS   advance the local simulation before capture, default 0.75
  --panel NAME       capture play, chat, menu or console
  --benchmark N      time N offscreen frames after a warmup
  --drive            hold forward and jump during an offscreen run";

#[derive(Debug)]
pub struct Options {
    pub path: PathBuf,
    pub game: Option<PathBuf>,
    pub binds: Bindings,
    pub name: String,
    pub db: Option<PathBuf>,
    pub connect: Option<SocketAddr>,
    pub cache: Option<PathBuf>,
    pub props: Option<PathBuf>,
    pub auto_props: bool,
    pub rules: Rules,
    pub shaded: bool,
    pub texture_limit: u32,
    pub native_bc: bool,
    pub cull: bool,
    pub size: [u32; 2],
    pub fullscreen: bool,
    pub fps: u32,
    pub vsync: bool,
    pub frames: usize,
    pub fov: f32,
    pub exposure: f32,
    pub stats: bool,
    pub zones: bool,
    pub hud: bool,
    pub commands: Vec<String>,
    pub render: Option<PathBuf>,
    pub camera: Option<[f32; 5]>,
    pub settle: f32,
    pub panel: Panel,
    pub benchmark: usize,
    pub drive: bool,
}

fn install(path: &Path) -> Option<PathBuf> {
    let dir = path.ancestors().skip(1).find(|p| {
        p.file_name()
            .and_then(|v| v.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("cstrike"))
    })?;
    dir.parent().map(Path::to_owned)
}

impl Options {
    pub fn from_env() -> Result<Option<Self>> {
        let mut args = std::env::args_os().skip(1);
        let Some(map) = args.next() else {
            println!("{USAGE}");
            return Ok(None);
        };
        if map == "--help" || map == "-h" {
            println!("{USAGE}");
            return Ok(None);
        }
        Ok(Some(Self::parse(map, args)?))
    }
    pub fn offscreen(&self) -> bool {
        self.render.is_some() || self.benchmark > 0
    }
    fn parse(map: OsString, mut args: impl Iterator<Item = OsString>) -> Result<Self> {
        let mut cfg = None;
        let mut auto_cfg = true;
        let mut sens = None;
        let mut options = Self {
            path: PathBuf::from(map),
            game: std::env::var_os("CARVE_GAME").map(PathBuf::from),
            binds: Bindings::default(),
            name: "runner".into(),
            db: None,
            connect: None,
            cache: Some("carve-cache".into()),
            props: None,
            auto_props: true,
            rules: Rules::default(),
            shaded: false,
            texture_limit: 1024,
            native_bc: true,
            cull: true,
            size: [1600, 900],
            fullscreen: false,
            fps: 360,
            vsync: false,
            frames: 0,
            fov: 90.,
            exposure: 2.,
            stats: false,
            zones: false,
            hud: true,
            commands: vec![],
            render: None,
            camera: None,
            settle: 0.75,
            panel: Panel::Play,
            benchmark: 0,
            drive: false,
        };
        let o = &mut options;
        while let Some(flag) = args.next() {
            let flag = flag.to_str().context("invalid option")?;
            match flag {
                "--no-cfg" => {
                    auto_cfg = false;
                    cfg = None;
                }
                "--no-cache" => o.cache = None,
                "--no-props" => o.auto_props = false,
                "--shaded" => o.shaded = true,
                "--textured" => o.shaded = false,
                "--rgba" => o.native_bc = false,
                "--no-pvs" => o.cull = false,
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
                        "--game" => o.game = Some(value.into()),
                        "--cfg" => cfg = Some(PathBuf::from(value)),
                        "--name" => o.name = text()?.to_owned(),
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
                            o.commands.push(text()?.into());
                        }
                        "--render" => o.render = Some(value.into()),
                        "--settle" => o.settle = text()?.parse()?,
                        "--benchmark" => {
                            o.benchmark = text()?.parse()?;
                            ensure!((1..=1_000_000).contains(&o.benchmark), "frame count");
                        }
                        "--panel" => {
                            o.panel = match text()? {
                                "play" => Panel::Play,
                                "menu" => Panel::Menu,
                                "chat" => Panel::Chat,
                                "console" => Panel::Console,
                                _ => bail!("panel is play, menu, chat or console"),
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
        ensure!(
            o.render
                .as_ref()
                .is_none_or(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("png"))),
            "use a .png output file"
        );
        ensure!(
            o.offscreen() || (!o.drive && o.camera.is_none() && o.panel == Panel::Play),
            "camera, drive and panel require --render or --benchmark"
        );
        if !o.path.is_file()
            && let Some(game) = &o.game
            && o.path.components().count() == 1
        {
            let name = o.path.with_extension("bsp");
            for dir in ["cstrike/download/maps", "cstrike/maps"] {
                let map = game.join(dir).join(&name);
                if map.is_file() {
                    o.path = map;
                    break;
                }
            }
        }
        ensure!(o.path.is_file(), "map file not found  {}", o.path.display());
        o.game = o.game.take().or_else(|| install(&o.path));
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
            println!("cfg {}  {imported:?}", file.display());
        }
        if let Some(v) = sens {
            ensure!((0.001..=100.).contains(&v), "invalid sensitivity");
            o.binds.sensitivity = v;
        }
        Ok(options)
    }
}
