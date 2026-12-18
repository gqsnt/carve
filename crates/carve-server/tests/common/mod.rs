use anyhow::Result;
use carve_bsp::{
    Entities,
    collision::{CollisionBuilder, Level, SOLID},
};
use carve_db::Sqlite;
use carve_server::{Arena, Server};
use carve_sim::{Bounds, Physics, Vec3, game::Map};
use std::sync::Arc;

pub fn arena() -> Result<Arc<Arena>> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-30000.), Vec3::new(30000., 30000., 0.)),
        SOLID,
        0,
    )?;
    let source = br#"
        { "classname" "worldspawn" }
        { "classname" "info_player_terrorist" "origin" "0 0 1" "angles" "0 45 0" }
    "#;
    Ok(Arc::new(Arena {
        name: "test".into(),
        identity: carve_net::Identity {
            directory: 42,
            gameplay: 99,
            ..Default::default()
        },
        map: Map::compile(Level {
            collision: b.finish(),
            entities: Entities::parse(source.to_vec())?,
            models: vec![carve_bsp::Model {
                bounds: Bounds::new(Vec3::splat(-30000.), Vec3::splat(30000.)),
                entity: Some(0),
                origin: Vec3::ZERO,
                rotation: carve_bsp::Mat3::IDENTITY,
                head: 0,
                faces: 0..0,
            }],
        })?,
        reads: Default::default(),
        extra_hulls: 0,
    }))
}
pub fn server() -> Result<Server> {
    Server::new(arena()?, Physics::BHOP, Box::new(Sqlite::memory()?))
}

pub fn add_course(db: &mut dyn carve_db::AdminPort) -> Result<()> {
    let map = db.map("test", 42)?;
    add_course_on(db, map)
}
pub fn add_course_on(db: &mut dyn carve_db::AdminPort, map: carve_db::MapId) -> Result<()> {
    use carve_db::{Zone, ZoneKind};
    use carve_sim::{Bounds, Vec3, game::Pose};
    let zone = |x, kind| {
        let start = kind == ZoneKind::Start;
        Zone {
            meta: Default::default(),
            brush: 0,
            branch: 0,
            kind,
            number: u16::from(!start),
            track: 0,
            speed_limit: 350.,
            spawn: start.then_some(Pose {
                position: Vec3::Z,
                ..Pose::default()
            }),
            bounds: Bounds::point(Vec3::new(x, 0., 32.)).expand(Vec3::new(1., 60., 50.)),
        }
    };
    db.replace_zones(
        map,
        &[
            zone(0., ZoneKind::Start),
            zone(140., ZoneKind::Checkpoint),
            zone(380., ZoneKind::Finish),
        ],
    )?;
    Ok(())
}
