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
            supplement: 0,
        },
        map: Map::compile(Level {
            collision: b.finish(),
            entities: Entities::parse(source.to_vec())?,
            models: vec![],
        })?,
        reads: Default::default(),
        extra_hulls: 0,
    }))
}
pub fn server() -> Result<Server> {
    Server::new(arena()?, Physics::BHOP, Box::new(Sqlite::memory()?))
}
