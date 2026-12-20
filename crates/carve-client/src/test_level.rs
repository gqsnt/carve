//! Synthetic levels shared by content and session tests.
use anyhow::Result;
pub(crate) use carve_assets::test_support::floor;
use std::{fs, path::PathBuf};

pub(crate) fn directory() -> Result<PathBuf> {
    let base = std::env::temp_dir();
    let path = base.join(format!(
        "carve-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    fs::create_dir(&path)?;
    fs::create_dir(path.join("empty"))?;
    Ok(path)
}

pub(crate) fn cinema(db: carve_db::Sqlite) -> Result<carve_server::Local> {
    instrumented_level(db, carve_sim::Mode::Bhop)
}

pub(crate) fn instrumented_level(
    mut db: carve_db::Sqlite,
    mode: carve_sim::Mode,
) -> Result<carve_server::Local> {
    use carve_bsp::{
        Entities,
        collision::{CollisionBuilder, EPSILON, Level, SOLID},
    };
    use carve_db::Storage;
    use carve_server::{Arena, Local, Server};
    use carve_sim::game::{Zone, ZoneKind};
    use carve_sim::{
        Bounds, Physics, Vec3,
        game::{Map, Pose},
    };
    use std::sync::Arc;

    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-2000.), Vec3::new(2000., 2000., 0.)),
        SOLID,
        0,
    )?;
    let entities = Entities::parse(
        br#"{ "classname" "worldspawn" }
            { "classname" "info_player_terrorist" "origin" "0 0 1" }"#
            .to_vec(),
    )?;
    let (name, physics) = match mode {
        carve_sim::Mode::Surf => ("surf_cinema", Physics::SURF),
        carve_sim::Mode::Bhop => ("bhop_cinema", Physics::BHOP),
    };
    let arena = Arc::new(Arena {
        name: name.into(),
        identity: carve_net::Identity {
            directory: 42,
            gameplay: 91,
            ..Default::default()
        },
        map: Map::compile(Level {
            collision: b.finish(),
            entities,
            models: vec![carve_bsp::Model {
                bounds: Bounds::new(Vec3::splat(-2000.), Vec3::splat(2000.)),
                entity: Some(0),
                origin: Vec3::ZERO,
                rotation: carve_bsp::Mat3::IDENTITY,
                head: 0,
                faces: 0..0,
            }],
        })?,
        reads: Default::default(),
        extra_hulls: 0,
    });

    let map = db.map(&arena.name, arena.identity.directory)?;
    let zone = |kind, x| {
        let position = Vec3::new(x, 0., EPSILON);
        Zone {
            track: 0,
            branch: 0,
            brush: 0,
            kind,
            number: 0,
            meta: Default::default(),
            speed_limit: 350.,
            spawn: (kind == ZoneKind::Start).then_some(Pose {
                position,
                ..Default::default()
            }),
            bounds: Bounds::point(position + Vec3::Z * 48.).expand(Vec3::new(32., 96., 60.)),
        }
    };
    db.replace_zones(
        map,
        &[zone(ZoneKind::Start, 0.), zone(ZoneKind::Finish, 550.)],
    )?;
    let server = Server::new(arena, physics, Box::new(db))?;
    Local::new(server, "Runner")
}
