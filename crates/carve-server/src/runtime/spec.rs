//! Configuration is resolved to immutable, bounded map pools at boot. Neither
//! navigation nor the rotation scheduler needs filesystem or database access.
use super::*;
use carve_db::admin::{Role, valid_tag};
use carve_sim::{Mode, TickRate};
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "Rules")]
pub struct Ruleset {
    pub mode: Mode,
    pub tickrate: TickRate,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rules {
    mode: String,
    tickrate: f64,
}
impl TryFrom<Rules> for Ruleset {
    type Error = anyhow::Error;
    fn try_from(raw: Rules) -> Result<Self> {
        Ok(Self {
            mode: match raw.mode.as_str() {
                "surf" => Mode::Surf,
                "bhop" => Mode::Bhop,
                _ => anyhow::bail!("Hub mode must be surf or bhop"),
            },
            tickrate: TickRate::parse(&raw.tickrate.to_string()).context("invalid Hub tickrate")?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gravity {
    #[default]
    Landing,
    MostPopulated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Presence {
    AlwaysHot,
    Above(u16),
    Lazy,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Listing {
    #[default]
    Listed,
    Hidden,
}
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Access {
    pub play: AccessGate,
    pub watch: AccessGate,
}
fn role<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Role, D::Error> {
    String::deserialize(d)?
        .parse()
        .map_err(serde::de::Error::custom)
}
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessGate {
    #[default]
    Public,
    Staff(#[serde(deserialize_with = "role")] Role),
}
impl AccessGate {
    pub fn public(&self) -> bool {
        matches!(self, Self::Public)
    }
    fn valid(&self) -> bool {
        !matches!(self, Self::Staff(Role::Player))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pool {
    #[default]
    CertifiedCatalog,
    NamedCycle(Vec<String>),
    Fixed(String),
    Tiers([u8; 2]),
}
impl Pool {
    pub fn permits(&self, tier: Option<u8>) -> bool {
        match *self {
            Self::Tiers([lo, hi]) => tier.is_some_and(|t| (lo..=hi).contains(&t)),
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub id: u16,
    #[serde(default)]
    pub slug: String,
    pub label: String,
    pub capacity: u16,
    pub presence: Presence,
    #[serde(default)]
    pub listing: Listing,
    #[serde(default)]
    pub access: Access,
    #[serde(default)]
    pub pool: Pool,
    pub control: Control,
    #[serde(default)]
    pub lease_offset: u32,
}
impl Spec {
    pub(super) fn single(cfg: &Config) -> Self {
        Self {
            id: 1,
            slug: "main".into(),
            label: "Main".into(),
            capacity: cfg.capacity as u16,
            presence: Presence::AlwaysHot,
            listing: Listing::Listed,
            access: Access::default(),
            pool: Pool::CertifiedCatalog,
            control: Control::Vote,
            lease_offset: 0,
        }
    }
    pub(super) fn public(&self) -> bool {
        self.listing == Listing::Listed && self.access.play.public()
    }
    fn validate(&self, cfg: &Config) -> Result<()> {
        ensure!(
            self.id != 0 && valid_tag(&self.slug),
            "invalid destination ID or slug"
        );
        ensure!(
            !self.label.trim().is_empty()
                && self.label.len() <= 32
                && !self.label.chars().any(char::is_control),
            "invalid label"
        );
        ensure!(
            (1..=cfg.capacity).contains(&usize::from(self.capacity)),
            "invalid destination capacity"
        );
        ensure!(
            self.access.play.valid() && self.access.watch.valid(),
            "invalid access gate"
        );
        ensure!(
            self.lease_offset < cfg.rotation_seconds,
            "lease_offset must be shorter than a rotation"
        );
        if let Presence::Above(n) = self.presence {
            ensure!(
                (1..=cfg.capacity).contains(&usize::from(n)),
                "invalid population threshold"
            );
        }
        if self.listing == Listing::Hidden {
            ensure!(
                !self.access.play.public() && !self.access.watch.public(),
                "hidden destinations must be gated"
            );
        }
        if let Pool::Tiers([lo, hi]) = self.pool {
            ensure!(lo > 0 && lo <= hi && hi <= 8, "invalid tiers");
        }
        Ok(())
    }
}

impl Config {
    pub(super) fn specs(&self) -> Result<Vec<Spec>> {
        let specs = if self.channels.is_empty() {
            vec![Spec::single(self)]
        } else {
            self.channels.clone()
        };
        let heads = specs.len();
        ensure!(
            heads <= world::WORLDS
                && (1..=self.max_worlds).contains(&self.tail_reserve)
                && heads + self.tail_reserve <= self.max_worlds,
            "reserve one head per channel and at least one rotation slot"
        );
        ensure!(
            self.ruleset.is_some() || self.channels.is_empty(),
            "configure hub.ruleset for explicit destinations"
        );
        let landing = specs
            .iter()
            .find(|s| {
                self.landing
                    .as_ref()
                    .map_or(s.id == specs[0].id, |slug| slug == &s.slug)
            })
            .context("unknown landing channel")?;
        ensure!(
            landing.public()
                && landing.presence == Presence::AlwaysHot
                && landing.access.watch.public(),
            "landing must be public and always hot"
        );
        for (i, s) in specs.iter().enumerate() {
            s.validate(self)
                .with_context(|| format!("invalid destination {}", s.slug))?;
            ensure!(
                !specs[..i]
                    .iter()
                    .any(|other| s.id == other.id || s.slug == other.slug),
                "duplicate destination id or slug"
            );
        }
        Ok(specs)
    }
}

/// Resolved once. A realm and its outstanding load share this small handle.
#[derive(Clone)]
pub(crate) struct Target(pub Arc<Spec>, pub Arc<[String]>);
impl std::ops::Deref for Target {
    type Target = Spec;
    fn deref(&self) -> &Spec {
        &self.0
    }
}
impl Target {
    pub fn maps(&self) -> &Arc<[String]> {
        &self.1
    }
    pub fn index(&self, map: &str) -> Option<usize> {
        self.1
            .iter()
            .position(|name| name.eq_ignore_ascii_case(map))
    }
    pub fn resolve(spec: Spec, r: &Rotation) -> Result<Self> {
        let c = &r.config;
        let catalog = &r.cycle;
        let storage = r.storage.as_ref().context("missing storage")?;
        let pool = match &spec.pool {
            Pool::CertifiedCatalog => catalog.clone(),
            Pool::Fixed(s) => vec![r.resolve(s)?.to_owned()].into(),
            Pool::NamedCycle(names) => names
                .iter()
                .map(|s| r.resolve(s).map(str::to_owned))
                .collect::<Result<Vec<_>>>()?
                .into(),
            Pool::Tiers(_) => catalog
                .iter()
                .filter(|name| spec.pool.permits(storage.catalog_tier(name)))
                .cloned()
                .collect::<Vec<_>>()
                .into(),
        };
        ensure!(!pool.is_empty(), "empty map pool for {}", spec.slug);
        let allowed: HashSet<_> = catalog.iter().collect();
        let mut seen = HashSet::new();
        for name in pool.iter() {
            ensure!(
                seen.insert(name) && allowed.contains(name),
                "duplicate or uncertified map {name}"
            );
            if let Some(rule) = c.hub.ruleset
                && c.network_competition()? == carve_plugins::NetworkCompetition::Ranked
            {
                ensure!(
                    rule.mode == c.physics.mode(name)?
                        && rule.tickrate == c.maps.resolve(name, &c.physics)?.rate,
                    "map {name} does not match the ranked Hub ruleset"
                );
            }
        }
        Ok(Self(Arc::new(spec), pool))
    }
}
