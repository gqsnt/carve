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

/// Parallel sight lines through each inspected content type. The initially
/// disabled clip is in front of Hurt. The lift moves away from a fixed eye.
pub(crate) fn inspection(extra_clips: usize) -> Result<crate::game::Game> {
    use carve_bsp::{
        Bounds, Entities, Mat3, Model, Vec3,
        collision::{CollisionBuilder, Hull, LADDER, Level, PLAYERCLIP, Plane, SOLID, TRIGGER},
    };
    use carve_server::{Arena, Local, Server};
    let mut b = CollisionBuilder::default();
    let world = Bounds::new(Vec3::splat(-2000.), Vec3::splat(2000.));
    b.cuboid(Bounds::new(world.min, world.max.with_z(0.)), SOLID, 0)?;
    let block = |x, y| Bounds::point(Vec3::new(x, y, 48.)).expand(Vec3::splat(24.));
    for (id, x, y, mask) in [
        (1, 210., -160., TRIGGER),
        (2, 210., -80., TRIGGER),
        (3, 210., 0., TRIGGER),
        (4, 100., 0., PLAYERCLIP),
        (0, 210., 80., PLAYERCLIP),
        (6, 210., 160., SOLID),
        (0, 210., 240., LADDER),
    ] {
        b.cuboid(block(x, y), mask, id)?;
    }
    b.cuboid(
        Bounds::point(Vec3::ZERO).expand(Vec3::splat(4.)),
        TRIGGER,
        5,
    )?;
    for i in 0..extra_clips {
        b.cuboid(
            block(400. + (i % 20) as f32 * 40., (i / 20) as f32 * 40.),
            PLAYERCLIP,
            0,
        )?;
    }
    let bounds = block(210., 320.);
    let planes = Vec3::AXES
        .into_iter()
        .flat_map(|axis| [axis, -axis])
        .map(|normal| Plane {
            normal,
            distance: bounds.center().dot(normal) + 24.,
        })
        .collect();
    let level = Level {
        collision: b.finish_with_props(vec![Hull { bounds, planes }])?,
        models: vec![Model {
            bounds: world,
            entity: Some(0),
            origin: Vec3::ZERO,
            rotation: Mat3::IDENTITY,
            head: 0,
            faces: 0..0,
        }],
        entities: Entities::parse(
            br#"
            { "classname" "worldspawn" }
            { "classname" "trigger_teleport" "spawnflags" "1" "target" "dest" }
            { "classname" "trigger_push" "speed" "-450" "pushdir" "0 90 0" "spawnflags" "1" }
            { "classname" "trigger_hurt" "damage" "15" "spawnflags" "1" }
            { "classname" "func_brush" "StartDisabled" "1" }
            { "classname" "trigger_multiple" "spawnflags" "1" "OnStartTouch" "lift,Open,,0,1" }
            { "classname" "func_movelinear" "targetname" "lift"
              "movedir" "0 0 0" "movedistance" "64" "speed" "100" }
            { "classname" "info_player_terrorist" "origin" "0 0 1" }
            { "classname" "info_teleport_destination" "targetname" "dest" "origin" "0 0 1" }
        "#
            .to_vec(),
        )?,
    };
    let arena = Arena::from_level(
        "surf_inspect.bsp".as_ref(),
        level,
        Default::default(),
        Default::default(),
    )?;
    let server = Server::new(
        arena,
        carve_sim::Physics::SURF,
        Box::new(carve_db::Sqlite::memory()?),
    )?;
    crate::game::Game::local(Local::new(server, "Inspector")?, Default::default())
}
