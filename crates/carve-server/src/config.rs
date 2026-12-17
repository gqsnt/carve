//! Configuration is resolved before binding the socket. Only the server core
//! handles paths and creates arenas, database connections and plugin instances.
use super::{
    Arena, Catalog, Rules, Server, events,
    hub::{Ledger, Listing, PrivateWr, Target},
};
mod arenas;
use anyhow::{Context, Result, ensure};
use arenas::ArenaCache;
use carve_db::{Sqlite, Storage};
use carve_net::MAX_RUNNERS;
use carve_plugins::{Features, Setup};
use carve_sim::{Mode, TickRate};
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs::File,
    io::Read,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub chat: crate::chat::Policy,
    pub hub: crate::hub::Config,
    pub name: String,
    pub bind: SocketAddr,
    pub max_players: usize,
    pub maps_dir: PathBuf,
    pub mapcycle: Vec<String>,
    pub mode: String,
    pub tickrate: Option<f64>,
    pub plugins: Vec<String>,
    pub database: PathBuf,
    pub postgres_env: Option<String>,
    pub discord_wr: bool,
    pub blob_dir: Option<PathBuf>,
    pub props_dir: Option<PathBuf>,
    pub cooked_dir: Option<PathBuf>,
    pub cache: PathBuf,
    pub cache_enabled: bool,
    pub physics: Rules,
    pub maps: super::MapRules,
    pub auth: carve_net::auth::Policy,
    pub owners: Vec<i64>,
    pub fastdl: Vec<Asset>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: "Carve".into(),
            chat: Default::default(),
            hub: Default::default(),
            bind: (Ipv4Addr::LOCALHOST, 27025).into(),
            max_players: crate::DEFAULT_CAPACITY,
            maps_dir: "maps".into(),
            mapcycle: vec![],
            mode: "auto".into(),
            tickrate: None,
            plugins: [
                "practice",
                "zones",
                "replays",
                "mapvote",
                "ssj",
                "strafetrainer",
                "admin",
                "anticheat",
                "race",
                "knockout",
                "wrpace",
            ]
            .map(str::to_owned)
            .into(),
            database: "carve-server.sqlite".into(),
            discord_wr: false,
            postgres_env: None,
            blob_dir: None,
            props_dir: None,
            cooked_dir: None,
            cache: "carve-cache".into(),
            cache_enabled: true,
            physics: Rules::default(),
            maps: Default::default(),
            auth: Default::default(),
            owners: vec![],
            fastdl: vec![],
        }
    }
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub map: String,
    pub format: carve_net::Format,
    pub bytes: u64,
    pub sha256: String,
    pub rights: String,
    pub url: String,
}
impl Asset {
    fn download(&self) -> Result<carve_net::Download> {
        ensure!(carve_net::valid_stem(&self.map), "invalid artifact map");
        let asset = carve_net::Download {
            format: self.format,
            bytes: self.bytes,
            sha256: carve_db::blob::parse_hash(&self.sha256)?,
            rights: self.rights.clone(),
            url: self.url.clone(),
        };
        asset.validate()?;
        Ok(asset)
    }
}
impl ServerConfig {
    pub fn read(path: &Path) -> Result<Self> {
        let mut text = String::new();
        File::open(path)?
            .take(1024 * 1024 + 1)
            .read_to_string(&mut text)?;
        ensure!(text.len() <= 1024 * 1024, "server config exceeds 1 MiB");
        let mut config: Self = toml::from_str(&text)?;
        let dir = path.parent().unwrap_or(Path::new("."));
        for field in [
            &mut config.database,
            &mut config.hub.key_file,
            &mut config.maps_dir,
            &mut config.cache,
        ]
        .into_iter()
        .chain(config.blob_dir.iter_mut())
        .chain(config.props_dir.iter_mut())
        .chain(config.cooked_dir.iter_mut())
        {
            ensure!(!field.as_os_str().is_empty(), "configuration path is empty");
            *field = dir.join(&*field);
        }
        Ok(config)
    }

    fn validate(&mut self) -> Result<Features> {
        self.auth.validate()?;
        self.chat.validate()?;
        ensure!(
            self.postgres_env.is_some() == self.blob_dir.is_some(),
            "configure postgres_env and blob_dir together"
        );
        if let Some(key) = &self.postgres_env {
            ensure!(
                !key.is_empty()
                    && key.len() <= 96
                    && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                "invalid PostgreSQL variable name"
            );
        }
        let mut files = HashSet::new();
        for f in &self.fastdl {
            f.download()?;
            ensure!(
                files.insert((f.map.as_str(), f.format.extension())),
                "duplicate artifact"
            );
        }
        ensure!(
            self.name.trim() == self.name
                && !self.name.is_empty()
                && self.name.len() <= 80
                && !self.name.chars().any(char::is_control),
            "invalid server name"
        );
        ensure!(
            (1..=MAX_RUNNERS).contains(&self.max_players),
            "max_players must be between 1 and {MAX_RUNNERS}"
        );
        self.physics.preset = Some(self.mode.clone());
        if self.physics.rate.is_none()
            && let Some(n) = self.tickrate
        {
            self.physics.rate = Some(
                TickRate::parse(&n.to_string()).context("tickrate must be 66.666, 100 or 128")?,
            );
        }
        self.physics.resolve("test")?;
        self.maps.validate()?;
        ensure!(
            self.owners.len() <= 256 && self.owners.iter().all(|i| *i > 0),
            "invalid owner accounts"
        );
        let mut seen = HashSet::new();
        ensure!(
            self.plugins.iter().all(|s| seen.insert(s)),
            "duplicate plugin"
        );
        Features::from_names(
            self.plugins
                .iter()
                .map(String::as_str)
                .filter(|s| *s != "admin" && !events::known(s)),
        )
    }

    /// The CLI may pick a starting level outside the voting cycle. All names
    /// still resolve through the same local catalog. A single --props file is
    /// scoped to that starting level, never carried over to a different BSP.
    pub fn prepare(mut self, start: Option<&str>, props: Option<PathBuf>) -> Result<Rotation> {
        let features = self.validate()?;
        let library = Catalog::scan_server(&self.maps_dir)?;
        let mut cycle = vec![];
        if self.mapcycle.is_empty() {
            ensure!(
                self.hub.channels.is_empty() && self.hub.templates.is_empty(),
                "explicit Hub destinations require a certified mapcycle"
            );
            let automatic = matches!(self.mode.as_str(), "auto" | "sdk");
            for file in library.files() {
                if automatic || Mode::for_map(&file.name) == self.physics.mode(&file.name)? {
                    cycle.push(file.name.clone());
                }
            }
        } else {
            let mut seen = HashSet::new();
            for entry in &self.mapcycle {
                let name = &library.get(entry)?.name;
                ensure!(seen.insert(name), "duplicate mapcycle entry {entry}");
                cycle.push(name.clone());
            }
        }
        let first = if let Some(start) = start {
            library.get(start)?.name.clone()
        } else {
            cycle
                .first()
                .with_context(|| format!("no {} maps in {}", self.mode, self.maps_dir.display()))?
                .clone()
        };
        if cycle.is_empty() {
            cycle.push(first.clone());
        }
        self.mapcycle.clear();
        Ok(Rotation {
            config: self,
            storage: None,
            arenas: ArenaCache::default(),
            #[cfg(all(feature = "postgres", test))]
            probe: None,
            library,
            features,
            first,
            props,
            cycle: cycle.into(),
        })
    }
}

pub struct Rotation {
    pub config: ServerConfig,
    pub first: String,
    pub(crate) storage: Option<carve_db::StorageService>,
    #[cfg(all(feature = "postgres", test))]
    pub(crate) probe: Option<Arc<carve_db::blob::Probe>>,
    library: Catalog,
    arenas: ArenaCache,
    features: Features,
    props: Option<PathBuf>,
    pub(crate) cycle: Arc<[String]>,
}

impl Rotation {
    pub(crate) fn share_storage(&mut self) -> Result<()> {
        let c = &self.config;
        self.storage = Some(match (&c.postgres_env, &c.blob_dir) {
            #[cfg(feature = "postgres")]
            (Some(key), Some(dir)) => {
                let dsn = std::env::var(key)
                    .with_context(|| format!("missing PostgreSQL environment variable {key}"))?;
                let blobs = carve_db::FileBlobStore::new(dir);
                #[cfg(test)]
                let blobs = {
                    let mut store = blobs;
                    store.probe = self.probe.clone();
                    store
                };
                carve_db::StorageService::postgres(&dsn, blobs, &self.cycle)?
            }
            (None, None) => carve_db::StorageService::sqlite(&c.database, &self.cycle)?,
            _ => anyhow::bail!(
                "enable carve-server/postgres and configure postgres_env with blob_dir"
            ),
        });
        Ok(())
    }
    pub fn resolve(&self, name: &str) -> Result<&str> {
        Ok(&self.library.get(name)?.name)
    }

    pub fn load(&self, name: &str) -> Result<Server> {
        let start = Instant::now();
        let arena = self.read_arena(name)?;
        self.instantiate_world(arena, None, start.elapsed())
    }

    pub(crate) fn load_world(
        &self,
        name: &str,
        target: &Target,
        warm: Option<Arc<Arena>>,
    ) -> Result<Server> {
        ensure!(target.index(name).is_some(), "uncertified map");
        let start = Instant::now();
        let arena = self.acquire_arena(name, warm)?;
        self.instantiate_world(arena, Some(target), start.elapsed())
    }

    fn read_arena(&self, name: &str) -> Result<Arc<Arena>> {
        let file = self.library.get(name)?;
        let name = &file.name;
        let c = &self.config;
        let mut props = self.props.as_ref().filter(|_| *name == self.first).cloned();
        if props.is_none()
            && let Some(dir) = &c.props_dir
        {
            let path = dir.join(format!("{name}.cvp"));
            if path.try_exists()? {
                props = Some(path);
            }
        }
        let cache = c.cache_enabled.then_some(c.cache.as_path());
        let cooked = c
            .cooked_dir
            .as_ref()
            .map(|dir| dir.join(format!("{name}.cvmap-sim")));
        if let Some(source) = cooked.filter(|p| p.is_file())
            && file
                .path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("bsp"))
        {
            Arena::load_cooked(&source, Some(&file.path), props.as_deref(), cache)
        } else {
            Arena::load(&file.path, props.as_deref(), cache)
        }
    }

    pub(crate) fn require_ranked_features(&self) -> Result<()> {
        ensure!(
            self.features.anticheat && self.features.zones && self.features.replays,
            "ranked worlds require anticheat, zones and replays"
        );
        Ok(())
    }

    fn instantiate_world(
        &self,
        arena: Arc<Arena>,
        target: Option<&Target>,
        elapsed: std::time::Duration,
    ) -> Result<Server> {
        let name = &arena.name;
        let c = &self.config;
        let capacity = target.map_or(c.max_players, |t| usize::from(t.capacity));
        let physics = c.maps.resolve(name, &c.physics)?;
        let setup = Setup {
            mode: c.physics.mode(name)?,
            features: self.features,
            rotation: target.map_or(&self.cycle, |t| t.maps()).clone(),
        };
        let db: Box<dyn Storage> = if let Some(service) = &self.storage {
            use carve_db::WorldRecords;
            let dir = arena.identity.directory;
            match target {
                None => service.world(name, dir)?,
                Some(t) if t.ledger == Ledger::Scratch => service.world_scratch(name, dir)?,
                Some(t) => {
                    let mode = setup.mode;
                    self.require_ranked_features()?;
                    ensure!(
                        c.hub
                            .ruleset
                            .is_none_or(|r| r.mode == mode && r.tickrate == physics.rate),
                        "ranked Hub ruleset mismatch"
                    );
                    let wr = match t.ledger {
                        _ if t.listing == Listing::Listed => WorldRecords::Auto,
                        Ledger::Ranked {
                            private_wr: PrivateWr::Verify,
                        } => {
                            let shared = arena.clone();
                            WorldRecords::Verify(Arc::new(move |attempt| {
                                carve_plugins::cin::verify_submission(
                                    &shared.map,
                                    physics,
                                    mode,
                                    attempt,
                                )
                            }))
                        }
                        Ledger::Ranked {
                            private_wr: PrivateWr::Review,
                        } => WorldRecords::Review,
                        _ => WorldRecords::Auto,
                    };
                    service.world_ranked(name, dir, wr)?
                }
            }
        } else if let (Some(key), Some(dir)) = (&c.postgres_env, &c.blob_dir) {
            let dsn = std::env::var(key)
                .with_context(|| format!("missing PostgreSQL environment variable {key}"))?;
            carve_db::serve_postgres(
                &dsn,
                carve_db::FileBlobStore::new(dir),
                name,
                arena.identity.directory,
                &self.cycle,
            )?
        } else {
            let mut db = Sqlite::open(&c.database).context("open SQLite")?;
            db.catalog(&self.cycle).context("load map catalog")?;
            Box::new(db)
        };
        println!("storage {}", db.backend());
        let mut server = Server::configured_capacity(arena.clone(), physics, db, setup, capacity)?;
        if let Some(target) = target {
            ensure!(
                target.pool.permits(server.host.map_tier()),
                "map outside configured tiers"
            );
            server.host.set_control(target.control);
        }
        server.auth = c.auth.clone();
        for name in c.plugins.iter().filter(|p| events::known(p)) {
            server.enable_event(name)?;
        }
        if c.discord_wr && !server.host.scratch() {
            server.start_wr_webhook()?;
        }
        server.set_chat_policy(c.chat)?;
        ensure!(
            c.owners
                .iter()
                .all(|&id| server.host.storage().provisioned(carve_db::AccountId(id))),
            "owners require existing local IDs from --manage reserve"
        );
        server.set_owners(&c.owners)?;
        server.admin.enabled = c.plugins.iter().any(|s| s == "admin");
        server.downloads = c
            .fastdl
            .iter()
            .filter(|f| f.map == *name)
            .map(Asset::download)
            .collect::<Result<_>>()?;
        let arena = &server.arena;
        let courses = server.host.courses();
        let main = courses.track(0).context("missing main track")?;
        println!(
            "Carve  {}  {}  {} Hz  {:?} {:?}  dt {:?}  air {}  auto {}  ramp {}",
            name,
            server.host.setup().mode.label(),
            physics.rate.label(),
            arena.identity,
            physics.body,
            physics.rate.interval(),
            physics.air_accel,
            physics.autobhop,
            physics.ramp_fix
        );
        println!(
            "gameplay {:.3} ms  BSP reads {} B  extra hulls {}  courses {}  main timed {}  zones {:?}",
            elapsed.as_secs_f64() * 1000.,
            arena.reads.bytes,
            arena.extra_hulls,
            courses.tracks.len(),
            main.complete,
            courses.source
        );
        println!("reads {:?}", arena.reads);
        println!(
            "collision {:?}\nentities {:?}",
            arena.map.collision.stats, arena.map.stats
        );
        println!(
            "{}  {} slots  {} maps in rotation  plugins {:?}",
            c.name,
            capacity,
            server.host.setup().rotation.len(),
            c.plugins
        );
        Ok(server)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_sim::{Body, Physics};
    #[test]
    fn toml_config_loads_typed_modules_and_preserves_css_defaults() -> Result<()> {
        let mut c: ServerConfig = toml::from_str(
            r#"
name = "Practice"
bind = "[::1]:27025"
maps_dir = "/my/maps"
mapcycle = ["surf_a", "surf_b"]
max_players = 12
mode = "surf"
tickrate = 66.666
plugins = ["practice","zones"]
[physics]
air_accel = 150
ramp_fix = true
run_speed = 260.0
"#,
        )?;
        let f = c.validate()?;
        assert!(f.practice && f.zones && !f.replays && !f.mapvote);
        assert_eq!(c.physics.resolve("bhop_x")?, Physics::SURF);
        for (rate, tick) in [
            ("100", TickRate::Hundred),
            ("128", TickRate::OneTwentyEight),
        ] {
            let mut c: ServerConfig = toml::from_str(&format!(
                "mode='bhop'\ntickrate={rate}\n[physics]\nautobhop=false\ngravity=750"
            ))?;
            c.validate()?;
            let p = c.physics.resolve("surf_x")?;
            assert_eq!(p.rate, tick);
            assert_eq!(p.body, Body::Css);
            assert_eq!(p.gravity, 750.);
            assert!(!p.autobhop);
        }
        Ok(())
    }
    #[test]
    fn large_servers_are_independent_of_the_visible_window() -> Result<()> {
        for n in [33, 150, 500, 512] {
            let mut cfg: ServerConfig = toml::from_str(&format!("max_players={n}"))?;
            cfg.validate()?;
            assert_eq!(cfg.max_players, n);
        }
        Ok(())
    }
    #[test]
    fn named_overrides_are_bounded_and_do_not_leak_on_rotation() -> Result<()> {
        let mut c: ServerConfig = toml::from_str(
            r#"
            [physics]
            equalize_weapon_speed = true
            [maps."surf_fast"]
            max_velocity = 10000
            equalize_weapon_speed = false
            contact_offset = true
        "#,
        )?;
        c.validate()?;
        let fast = c.maps.resolve("Surf_FAST", &c.physics)?;
        assert_eq!(fast.max_velocity, 10000.);
        assert!(!fast.equalize_weapon_speed && fast.contact_offset);
        let plain = c.maps.resolve("surf_other", &c.physics)?;
        assert_eq!(plain.max_velocity, 3500.);
        assert!(plain.equalize_weapon_speed && !plain.contact_offset);
        assert_eq!(c.maps.resolve("bhop_x", &c.physics)?.max_velocity, 999999.);
        assert_eq!(c.maps.resolve("surf_fast", &c.physics)?, fast);
        for bad in [
            "[maps.a]\nmax_velocity=inf",
            "[maps.a]\nmax_velocity=0",
            "[maps.a]\n[maps.A]",
            "[maps.'../file']",
        ] {
            let mut cfg: ServerConfig = toml::from_str(bad)?;
            assert!(cfg.validate().is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn bad_settings_fail_before_opening_a_map() {
        for text in [
            "tickrate=90",
            "max_players=0",
            "max_players=513",
            "plugins=['bad']",
            "plugins=['zones','zones']",
            "[physics]\nrun_speed=nan",
            "[physics]\nstep_size=-10",
            "mode='unknown'",
            "[physics]\nrun_speeed=300",
            "bind='wrong'",
        ] {
            let config = toml::from_str::<ServerConfig>(text);
            assert!(
                config.is_err() || config.unwrap().validate().is_err(),
                "{text}"
            );
        }
    }
}
