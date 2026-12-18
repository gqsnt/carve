use anyhow::Result;
use carve_bsp::{
    Entities,
    collision::{CollisionBuilder, Level, SOLID, TRIGGER},
};
use carve_sim::{Bounds, Vec3, game::Map};

pub fn world(outputs: usize) -> Result<Map> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-20000.), Vec3::new(20000., 20000., 0.)),
        SOLID,
        0,
    )?;
    b.cuboid(
        Bounds::new(Vec3::new(-100., -100., 0.), Vec3::new(100., 100., 18.)),
        TRIGGER,
        1,
    )?;
    let actions =
        r#""OnStartTouch" "!activator,AddOutput,targetname fast,0.20,-1" "#.repeat(outputs);
    let source = format!(
        r#"{{"classname" "worldspawn"}}
        {{"classname" "trigger_multiple" "spawnflags" "1" {actions}
          "OnStartTouch" "!activator,AddOutput,gravity 0.8,0.05,1"
          "OnEndTouch" "!activator,AddOutput,gravity 1,0.04,-1"}}"#
    );
    Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(source.into_bytes())?,
        models: vec![],
    })
}
