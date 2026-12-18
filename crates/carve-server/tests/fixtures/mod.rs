//! Private, disposable collision maps and zone layouts for runtime tests.
use anyhow::Result;
use carve_bsp::{
    Entities, Mat3, Model,
    collision::{
        CollisionBuilder, Level, SOLID,
        cooked::{self, Provenance, Source},
    },
};
use carve_db::{AdminPort, Sqlite};
use carve_server::{ServerConfig, runtime::Config};
use carve_sim::{Bounds, Vec3, game::Pose};
use std::{fs, path::PathBuf};
pub struct Fixture(pub PathBuf);
pub const MAPS: [&str; 4] = ["bhop_alpha", "bhop_beta", "surf_delta", "bhop_epsilon"];
impl Fixture {
    pub fn new() -> Result<Self> {
        Self::with_maps(&MAPS)
    }
    pub fn with_maps(maps: &[&str]) -> Result<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../scratch")
            .join(format!(
                "hub-{}-{seq}-{}",
                std::process::id(),
                std::time::UNIX_EPOCH.elapsed()?.as_nanos()
            ));
        fs::create_dir_all(&dir)?;
        let mut db = Sqlite::open(dir.join("hub.sqlite"))?;
        for (i, name) in maps.iter().enumerate() {
            let directory = i as u32 + 42;
            let mut b = CollisionBuilder::default();
            let bounds = Bounds::new(Vec3::splat(-30000.), Vec3::new(30000., 30000., 0.));
            b.cuboid(bounds, SOLID, 0)?;
            let mut collision = b.finish();
            collision.content.map_sha256 = [directory as u8; 32];
            let level = Level {
                collision,
                entities: Entities::parse(
                    br#"{ "classname" "worldspawn" }
                { "classname" "info_player_terrorist" "origin" "0 0 1" }"#
                        .to_vec(),
                )?,
                models: vec![Model {
                    bounds,
                    origin: Vec3::ZERO,
                    rotation: Mat3::IDENTITY,
                    head: -1,
                    faces: 0..0,
                    entity: Some(0),
                }],
            };
            fs::write(
                dir.join(format!("{name}.cvmap-sim")),
                cooked::cook(
                    &level,
                    Source {
                        directory,
                        gameplay: 99,
                        supplement: 0,
                    },
                    Provenance::LocalCache,
                )?,
            )?;
            let map = db.map(name, directory)?;
            use carve_db::{Zone, ZoneKind};
            let zone = |x, kind| Zone {
                kind,
                number: u16::from(kind != ZoneKind::Start),
                branch: 0,
                track: 0,
                brush: 0,
                meta: Default::default(),
                spawn: (kind == ZoneKind::Start).then_some(Pose {
                    position: Vec3::Z,
                    ..Pose::default()
                }),
                bounds: Bounds::point(Vec3::new(x, 0., 32.)).expand(Vec3::new(1., 60., 50.)),
                speed_limit: 350.,
            };
            db.replace_zones(
                map,
                &[
                    zone(0., ZoneKind::Start),
                    zone(140., ZoneKind::Checkpoint),
                    zone(1800., ZoneKind::Finish),
                ],
            )?;
        }
        Ok(Self(dir))
    }
    pub fn config(&self) -> ServerConfig {
        ServerConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            database: self.0.join("hub.sqlite"),
            maps_dir: self.0.clone(),
            cache_enabled: false,
            mapcycle: MAPS.map(str::to_owned).into(),
            hub: Config {
                enabled: true,
                capacity: 128,
                key_file: self.0.join("id.seed"),
                rotation_seconds: 3600,
                countdown_seconds: 1,
                ..Default::default()
            },
            ..Default::default()
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
