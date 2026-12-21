//! Configuration is resolved before binding the socket. Only the server core
//! handles paths and creates arenas, database connections and plugin instances.
use super::{Arena, Catalog, Rules, Server, runtime::Target};
mod arenas;
use anyhow::{Context, Result, ensure};
use arenas::ArenaCache;
use carve_db::{Sqlite, Store};
use carve_net::MAX_RUNNERS;
use carve_plugins::{Features, NetworkCompetition, Setup};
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

pub(crate) fn resolve_competition(
    auth: &carve_net::auth::Policy,
    requested: Option<NetworkCompetition>,
) -> Result<NetworkCompetition> {
    let trusted = auth.has_trusted_issuer();
    ensure!(
        trusted || requested != Some(NetworkCompetition::Ranked),
        "competition = ranked requires a trusted Ed25519 issuer in auth.issuer or auth.keys"
    );
    auth.validate()?;
    Ok(requested.unwrap_or(if trusted {
        NetworkCompetition::Ranked
    } else {
        NetworkCompetition::Practice
    }))
}

/// Operator-only settings live alongside the wire policy in TOML. Only
/// the public issuer policy reaches the network endpoint.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerAuth {
    pub sanction_hmac_key_file: Option<PathBuf>,
    #[serde(flatten)]
    pub policy: carve_net::auth::Policy,
}
impl std::ops::Deref for ServerAuth {
    type Target = carve_net::auth::Policy;
    fn deref(&self) -> &Self::Target {
        &self.policy
    }
}
impl std::ops::DerefMut for ServerAuth {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.policy
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub competition: Option<NetworkCompetition>,
    #[serde(deserialize_with = "limits")]
    pub verifier: carve_db::VerifierLimits,
    pub chat: crate::chat::Policy,
    pub hub: crate::runtime::Config,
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
    pub extensions: carve_plugins::Extensions,
    pub blob_dir: Option<PathBuf>,
    pub props_dir: Option<PathBuf>,
    pub cooked_dir: Option<PathBuf>,
    pub cache: PathBuf,
    pub cache_enabled: bool,
    pub physics: Rules,
    pub maps: super::MapRules,
    pub auth: ServerAuth,
    pub owners: Vec<i64>,
    pub fastdl: Vec<Asset>,
}

fn limits<'de, D: serde::Deserializer<'de>>(d: D) -> Result<carve_db::VerifierLimits, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Raw {
        scope: Option<String>,
        top_n: Option<u16>,
        max_depth: Option<usize>,
        max_bytes_mb: Option<usize>,
        max_per_principal: Option<usize>,
        max_per_world: Option<usize>,
        max_ranked_ticks: Option<u32>,
    }
    let raw = Raw::deserialize(d)?;
    let v = carve_db::VerifierLimits::default();
    use carve_db::VerifyScope;
    let scope = match raw.scope.as_deref() {
        None | Some("wr") => VerifyScope::Wr,
        Some("top10") => VerifyScope::TopN(raw.top_n.unwrap_or(10)),
        Some("all_pbs") => VerifyScope::AllPbs,
        _ => return Err(serde::de::Error::custom("expected wr, top10 or all_pbs")),
    };
    if raw.top_n.is_some() && !matches!(scope, VerifyScope::TopN(_)) {
        return Err(serde::de::Error::custom("top_n requires top10 scope"));
    }
    let v = carve_db::VerifierLimits {
        scope,
        max_depth: raw.max_depth.unwrap_or(v.max_depth),
        max_bytes_mb: raw.max_bytes_mb.unwrap_or(v.max_bytes_mb),
        max_per_principal: raw.max_per_principal.unwrap_or(v.max_per_principal),
        max_per_world: raw.max_per_world.unwrap_or(v.max_per_world),
        max_ranked_ticks: raw.max_ranked_ticks.unwrap_or(v.max_ranked_ticks),
    };
    v.validate().map_err(serde::de::Error::custom)?;
    Ok(v)
}
impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            competition: None,
            verifier: Default::default(),
            name: "Carve".into(),
            chat: Default::default(),
            hub: Default::default(),
            bind: (Ipv4Addr::LOCALHOST, 27025).into(),
            max_players: crate::DEFAULT_CAPACITY,
            maps_dir: "maps".into(),
            mapcycle: vec![],
            mode: "auto".into(),
            tickrate: None,
            plugins: ["practice", "zones", "replays", "mapvote", "admin"]
                .map(str::to_owned)
                .into(),
            database: "carve-server.sqlite".into(),
            extensions: Default::default(),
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
        let mut config: Self = toml::from_str(&text).context("check server settings against config/server.toml and remove legacy webhook and rally options")?;
        let dir = path.parent().unwrap_or(Path::new("."));
        for field in [
            &mut config.database,
            &mut config.hub.key_file,
            &mut config.maps_dir,
            &mut config.cache,
        ]
        .into_iter()
        .chain(config.auth.sanction_hmac_key_file.iter_mut())
        .chain(config.hub.metrics_file.iter_mut())
        .chain(config.blob_dir.iter_mut())
        .chain(config.props_dir.iter_mut())
        .chain(config.cooked_dir.iter_mut())
        {
            ensure!(!field.as_os_str().is_empty(), "configuration path is empty");
            *field = dir.join(&*field);
        }
        Ok(config)
    }

    pub fn sanction_key(&self) -> Result<Option<carve_db::authority::SanctionKey>> {
        self.auth
            .sanction_hmac_key_file
            .as_deref()
            .map(carve_db::authority::SanctionKey::load)
            .transpose()
    }
    /// Production ranked servers must use the shared authority. In-process
    /// loopback fixtures can still exercise the local WAL implementation.
    pub fn require_ranked_authority(&self) -> Result<()> {
        if self.network_competition()? == NetworkCompetition::Ranked {
            if !self.bind.ip().is_loopback() {
                ensure!(
                    self.competition == Some(NetworkCompetition::Ranked)
                        && self.hub.ruleset.is_some(),
                    "public ranked servers require explicit competition and hub.ruleset"
                );
                ensure!(
                    self.hub.allow_dynamic_channels
                        || self
                            .hub
                            .channels
                            .iter()
                            .all(|s| s.presence == crate::runtime::Presence::AlwaysHot),
                    "ranked dynamic channels require allow_dynamic_channels"
                );
            }
            ensure!(
                self.postgres_env.is_some() && self.blob_dir.is_some(),
                "ranked multiplayer requires PostgreSQL and a shared blob_dir"
            );
            ensure!(
                self.auth.sanction_hmac_key_file.is_some(),
                "ranked multiplayer requires [auth] sanction_hmac_key_file"
            );
        }
        Ok(())
    }

    pub fn network_competition(&self) -> Result<NetworkCompetition> {
        resolve_competition(&self.auth, self.competition)
    }

    pub(crate) fn ranked_policy(&self, features: Features) -> Result<carve_plugins::RankedPolicy> {
        self.verifier.validate()?;
        let mut policy = carve_plugins::RankedPolicy::standard(features.replays);
        if let Some(rule) = self.hub.ruleset.as_ref() {
            policy.styles = rule.styles.as_slice().into();
            policy.proof = rule.proof;
        }
        policy.max_ticks = self.verifier.max_ranked_ticks;
        policy.validate(features.replays)?;
        Ok(policy)
    }

    fn validate(&mut self) -> Result<Features> {
        let competition = self.network_competition()?;
        self.verifier.validate()?;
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
        self.extensions.validate()?;
        let features = Features::from_names(
            self.plugins
                .iter()
                .map(String::as_str)
                .filter(|s| *s != "admin"),
        ).with_context(|| format!("use only practice, zones, replays, mapvote and admin in plugins, remove legacy modules from {:?}",self.plugins))?;
        ensure!(
            competition == NetworkCompetition::Practice || features.zones,
            "ranked play requires zones"
        );
        if competition == NetworkCompetition::Ranked {
            self.ranked_policy(features)?;
        }
        Ok(features)
    }

    /// The CLI may pick a starting level outside the voting cycle. All names
    /// still resolve through the same local catalog. A single --props file is
    /// scoped to that starting level, never carried over to a different BSP.
    pub fn prepare(mut self, start: Option<&str>, props: Option<PathBuf>) -> Result<Rotation> {
        let features = self.validate()?;
        if !self.bind.ip().is_loopback() {
            self.require_ranked_authority()?;
        }
        let library = Catalog::scan_server(&self.maps_dir)?;
        let mut cycle = vec![];
        if self.mapcycle.is_empty() {
            ensure!(
                self.hub.channels.is_empty(),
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
            #[cfg(all(feature = "postgres", feature = "test-support"))]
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
    #[cfg(all(feature = "postgres", feature = "test-support"))]
    pub(crate) probe: Option<Arc<carve_db::blob::Probe>>,
    library: Catalog,
    arenas: ArenaCache,
    features: Features,
    props: Option<PathBuf>,
    pub(crate) cycle: Arc<[String]>,
}

impl Rotation {
    pub(crate) fn resident(server: &Server, name: &str) -> Self {
        let first = server.arena.name.clone();
        let config = ServerConfig {
            name: name.into(),
            max_players: server.capacity(),
            hub: crate::runtime::Config {
                capacity: server.capacity(),
                max_worlds: 2,
                tail_reserve: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        Self {
            config,
            cycle: Arc::from([first.clone()]),
            first,
            storage: None,
            arenas: ArenaCache::default(),
            #[cfg(all(feature = "postgres", feature = "test-support"))]
            probe: None,
            library: Catalog::default(),
            features: server.host.setup().features,
            props: None,
        }
    }

    pub(crate) fn share_storage(&mut self) -> Result<()> {
        self.storage = Some(self.open_storage()?);
        Ok(())
    }

    fn open_storage(&self) -> Result<carve_db::StorageService> {
        let c = &self.config;
        match (&c.postgres_env, &c.blob_dir) {
            #[cfg(feature = "postgres")]
            (Some(key), Some(dir)) => {
                let dsn = std::env::var(key)
                    .with_context(|| format!("missing PostgreSQL environment variable {key}"))?;
                let blobs = carve_db::FileBlobStore::new(dir)?;
                #[cfg(feature = "test-support")]
                let blobs = {
                    let mut store = blobs;
                    store.probe = self.probe.clone();
                    store
                };
                carve_db::StorageService::postgres_configured(
                    &dsn,
                    blobs,
                    &self.cycle,
                    c.sanction_key()?,
                    c.verifier,
                    Some(carve_plugins::cin::verify_pending),
                )
            }
            (None, None) => carve_db::StorageService::sqlite_configured(
                &c.database,
                &self.cycle,
                c.sanction_key()?,
                c.verifier,
                Some(carve_plugins::cin::verify_pending),
            ),
            _ => anyhow::bail!(
                "enable carve-server/postgres and configure postgres_env with blob_dir"
            ),
        }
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

    fn instantiate_world(
        &self,
        arena: Arc<Arena>,
        target: Option<&Target>,
        elapsed: std::time::Duration,
    ) -> Result<Server> {
        let name = &arena.name;
        let c = &self.config;
        let capacity = target.map_or(c.max_players, |t| usize::from(t.capacity));
        let physics = c
            .maps
            .resolve_map(name, &c.physics, arena.map.max_velocity)?;
        let setup = Setup {
            mode: c.physics.mode(name)?,
            features: self.features,
            extensions: c.extensions.clone(),
            rotation: target.map_or(&self.cycle, |t| t.maps()).clone(),
        };
        let db: Box<dyn Store> = if let Some(service) = &self.storage {
            service.world_gameplay(
                name,
                arena.identity.directory,
                arena.map.collision.content.map_sha256,
            )?
        } else if c.postgres_env.is_some() {
            self.open_storage()?.world_gameplay(
                name,
                arena.identity.directory,
                arena.map.collision.content.map_sha256,
            )?
        } else {
            let mut db = Sqlite::open(&c.database)
                .context("open SQLite")?
                .with_sanction_key(c.sanction_key()?);
            db.install_catalog(&self.cycle)
                .context("load map catalog")?;
            Box::new(db)
        };
        let durability = db.durability();
        let mut server = Server::configured_capacity(arena.clone(), physics, db, setup, capacity)?;
        server.prepare_network(Some(c))?;
        println!(
            "storage {durability} competition={}",
            if server.host.competition().ranked() {
                "ranked"
            } else {
                "unranked"
            }
        );
        if let Some(target) = target {
            ensure!(
                target.pool.permits(server.host.map_tier()),
                "map outside configured tiers"
            );
            server.host.set_control(target.control);
        }
        server.set_chat_policy(c.chat)?;
        ensure!(
            c.owners
                .iter()
                .all(|&id| server.host.admin().provisioned(carve_db::AccountId(id))),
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
    fn deployed_hubs_share_authority_blobs_and_sanctions() -> Result<()> {
        let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/deploy");
        let mut surf = ServerConfig::read(&config.join("surf-eu.toml"))?;
        let mut bhop = ServerConfig::read(&config.join("bhop-eu.toml"))?;
        let issuer = carve_net::auth::Issuer::generate()?;
        for (c, offsets) in [(&mut surf, &[0, 300, 600][..]), (&mut bhop, &[0, 450][..])] {
            assert_eq!(
                (
                    c.hub.rotation_seconds,
                    c.hub.overtime_seconds,
                    c.hub.countdown_seconds
                ),
                (900, 360, 15)
            );
            assert_eq!(c.hub.min_version, 20);
            assert!(
                c.hub
                    .channels
                    .iter()
                    .map(|s| s.lease_offset)
                    .eq(offsets.iter().copied())
            );
            assert!(!c.auth.allow_guest);
            assert!(c.network_competition().is_err());
            c.auth.issuer = issuer.public_key();
            c.validate()?;
            c.require_ranked_authority()?;
            assert_eq!(c.postgres_env.as_deref(), Some("CARVE_EU_DATABASE_URL"));
            assert_eq!(c.blob_dir, Some(config.join("shared/blobs")));
            assert_eq!(
                c.auth.sanction_hmac_key_file,
                Some(config.join("shared/sanction.key"))
            );
            assert_eq!(c.network_competition()?, NetworkCompetition::Ranked);
            for name in &c.mapcycle {
                assert_eq!(
                    c.maps.resolve(name, &c.physics)?.bytes(),
                    Mode::for_map(name).physics().bytes()
                );
            }
        }
        assert_ne!(surf.hub.key_file, bhop.hub.key_file);
        surf.auth.sanction_hmac_key_file = None;
        assert!(surf.require_ranked_authority().is_err());
        bhop.postgres_env = None;
        assert!(bhop.require_ranked_authority().is_err());
        assert!(toml::from_str::<ServerConfig>("[auth]\nsanction_key='typo'").is_err());
        Ok(())
    }
    #[test]
    fn verifier_scopes_keep_old_configs_and_ranked_templates_explicit() -> Result<()> {
        use carve_db::VerifyScope::*;
        for (fields, scope) in [
            ("", Wr),
            ("scope='wr'", Wr),
            ("scope='top10'", TopN(10)),
            ("scope='top10'\ntop_n=3", TopN(3)),
            ("scope='all_pbs'", AllPbs),
        ] {
            let c: ServerConfig = toml::from_str(&format!("[verifier]\n{fields}"))?;
            assert_eq!(c.verifier.scope, scope);
        }
        for fields in [
            "scope='off'",
            "scope='top10'\ntop_n=0",
            "scope='top10'\ntop_n=1025",
        ] {
            assert!(toml::from_str::<ServerConfig>(&format!("[verifier]\n{fields}")).is_err());
        }
        for config in [
            include_str!("../../../config/deploy/bhop-eu.toml"),
            include_str!("../../../config/deploy/surf-eu.toml"),
        ] {
            assert_eq!(
                toml::from_str::<ServerConfig>(config)?.verifier.scope,
                TopN(10)
            );
        }
        Ok(())
    }

    #[test]
    fn public_ranked_requires_authority_and_explicit_safe_rules() -> Result<()> {
        let text = include_str!("../../../config/deploy/surf-eu.toml");
        let mut c: ServerConfig = toml::from_str(text)?;
        c.auth.issuer = carve_net::auth::Issuer::generate()?.public_key();
        c.require_ranked_authority()?;
        c.competition = None;
        assert!(c.require_ranked_authority().is_err());
        c.competition = Some(NetworkCompetition::Ranked);
        let rule = c.hub.ruleset.take().unwrap();
        assert_eq!(rule.styles, carve_plugins::NETWORK_STYLES);
        assert!(c.require_ranked_authority().is_err());
        c.hub.ruleset = Some(rule);
        c.hub.channels[1].presence = crate::runtime::Presence::Lazy;
        assert!(c.require_ranked_authority().is_err());
        c.hub.allow_dynamic_channels = true;
        c.require_ranked_authority()?;
        for field in ["require_cin", "verify_wr"] {
            let weak = text.replace(&format!("{field} = true"), &format!("{field} = false"));
            let mut cfg: ServerConfig = toml::from_str(&weak)?;
            cfg.auth.issuer = c.auth.issuer.clone();
            assert!(cfg.validate().is_err());
        }
        for styles in ["[]", "['normal','normal']", "['sideways']"] {
            assert!(
                toml::from_str::<ServerConfig>(&format!(
                    "[hub.ruleset]\nmode='surf'\ntickrate=100\nstyles={styles}"
                ))
                .is_err()
            );
        }
        for value in [
            "max_depth=0",
            "max_bytes_mb=257",
            "max_per_world=0",
            "max_per_principal=0",
            "max_ranked_ticks=4000001",
        ] {
            assert!(toml::from_str::<ServerConfig>(&format!("[verifier]\n{value}")).is_err());
        }
        for seconds in [0, 3601] {
            c.hub.metrics_interval_seconds = seconds;
            assert!(c.hub.validate().is_err());
        }
        Ok(())
    }
    #[test]
    fn shipped_ranked_templates_resolve_to_the_guarded_presets() -> Result<()> {
        // The plugin board guard covers these two byte-exact profiles. Check
        // all five templates after applying each map's overrides and enabling ranking.
        let issuer = carve_net::auth::Issuer::generate()?;
        for text in [
            include_str!("../../../config/server.toml"),
            include_str!("../../../config/surf.toml"),
            include_str!("../../../config/bhop.toml"),
            include_str!("../../../config/surf-eu.toml"),
            include_str!("../../../config/bhop-eu.toml"),
        ] {
            let mut cfg: ServerConfig = toml::from_str(text)?;
            cfg.auth.issuer = issuer.public_key();
            cfg.validate()?;
            assert_eq!(cfg.network_competition()?, NetworkCompetition::Ranked);
            assert!(!cfg.mapcycle.is_empty());
            for name in &cfg.mapcycle {
                let mode = cfg.physics.mode(name)?;
                assert_eq!(mode, Mode::for_map(name));
                let physics = cfg.maps.resolve(name, &cfg.physics)?;
                assert_eq!(physics.bytes(), mode.physics().bytes(), "{name}");
                if let Some(hub) = &cfg.hub.ruleset {
                    assert_eq!((hub.mode, hub.tickrate), (mode, physics.rate));
                }
            }
        }
        Ok(())
    }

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
