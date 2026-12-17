//! One original instrumented arena. Fixed entry poses in parallel lanes
//! exercise contact regimes independently, with one continuous map clock.
use super::*;
use anyhow::Result;
use carve_bsp::{
    Entities,
    collision::{CollisionBuilder, EPSILON, LADDER, Level, Plane, SOLID, TRIGGER, WATER},
};
use game::{Map, MapState};
use sha2::{Digest, Sha256};
use std::cell::Cell;

thread_local! { static PLANT: Cell<bool> = const {Cell::new(false)}; }
pub(crate) fn allocation_control() {
    if PLANT.replace(false) {
        drop(std::hint::black_box(Box::new(1u64)));
    }
}

fn arena() -> Result<Map> {
    let source=br#"
    {"classname" "worldspawn"}
    {"classname" "func_door_rotating" "origin" "0 964 0" "spawnflags" "1024" "speed" "500" "distance" "90" "wait" "0.12"}
    {"classname" "trigger_multiple" "spawnflags" "1" "OnStartTouch" "lift,Open,,0.04,1" "OnStartTouch" "lift,Close,,0.4,1"}
    {"classname" "func_movelinear" "targetname" "lift" "movedir" "-90 0 0" "movedistance" "20" "speed" "128"}
    {"classname" "func_conveyor" "speed" "400" "movedir" "0 0 0"}
    {"classname" "trigger_teleport" "spawnflags" "1" "target" "pad"}
    {"classname" "info_teleport_destination" "targetname" "pad" "origin" "0 1792 24"}
    {"classname" "func_button" "origin" "0 1792 -4" "spawnflags" "1024" "movedir" "90 0 0"}
    {"classname" "trigger_teleport" "spawnflags" "1" "target" "end"}
    {"classname" "info_teleport_destination" "targetname" "end" "origin" "0 2048 16"}
    "#;
    let mut b = CollisionBuilder::default();
    // Two 53 degree banks meet at y=0. The hull bottom corners meet
    // both surfaces on the same step, leaving the x axis as a crease.
    for sign in [-1., 1.] {
        let volume = Bounds::new(Vec3::new(-512., -128., -64.), Vec3::new(512., 128., 192.));
        let planes = [
            (Vec3::X, 512.),
            (-Vec3::X, 512.),
            (Vec3::Y, 128.),
            (-Vec3::Y, 128.),
            (-Vec3::Z, 64.),
            (Vec3::new(0., sign * 0.8, 0.6), 0.),
        ]
        .map(|(normal, distance)| Plane { normal, distance });
        b.convex(volume, &planes, SOLID, 0)?;
    }
    let mut block = |entity, mask, y: f32, x0, x1, z0, z1| {
        b.cuboid(
            Bounds::new(Vec3::new(x0, y - 60., z0), Vec3::new(x1, y + 60., z1)),
            mask,
            entity,
        )
    };
    block(0, SOLID, 256., -128., 192., -8., 0.)?;
    block(0, SOLID, 256., 0., 192., 0., 14.)?;
    block(0, WATER, 512., -128., 128., -64., 90.)?;
    block(0, LADDER | SOLID, 768., 0., 8., -10., 224.)?;
    block(0, SOLID, 1024., -100., 100., -8., 0.)?;
    block(1, SOLID, 1024., -1., 1., 0., 80.)?;
    block(2, TRIGGER, 1280., -80., 80., 1., 3.)?;
    block(3, SOLID, 1280., -100., 100., -8., 0.)?;
    block(4, SOLID, 1536., -128., 128., -8., 0.)?;
    block(5, TRIGGER, 1536., 80., 84., 1., 70.)?;
    block(7, SOLID, 1792., -128., 128., -8., 0.)?;
    block(8, TRIGGER, 1792., -128., 128., -64., -10.)?;
    block(0, SOLID, 2048., -128., 128., -8., 0.)?;
    Map::compile(Level {
        collision: b.finish(),
        entities: Entities::parse(source.to_vec())?,
        models: vec![],
    })
}

#[test]
fn planted_step_allocation_invalidates_gate() -> Result<()> {
    let m = arena()?;
    for plant in [false, true] {
        let mut io = MapState::default();
        let mut player = Player::default();
        PLANT.set(plant);
        let a = allocation_counter::measure(|| {
            std::hint::black_box(m.step(&Physics::BHOP, &mut player, &mut io, UserCmd::default()));
        });
        assert_eq!(a.count_total, u64::from(plant));
        if plant {
            println!("NEGATIVE allocation INVALID step_allocs={}", a.count_total);
        }
    }
    Ok(())
}

#[test]
fn torture_three_rates() -> Result<()> {
    let hashes = run_lanes(SimRevision::V2)?;
    assert_eq!(
        hashes,
        [
            "2c5e36ce3016f92afc149fb25f6eb6c071c1c2cc698bd45e5d43aaaecd336f17",
            "478f7c26996eefedb9e4f27252d826a1c706d0f7084fa58142440defb6f2b2c8",
            "d533fa9d8e3ff1a05d7c2228a877bbc85a14f8378049e02d7b8c624b700fd263"
        ]
    );
    Ok(())
}

#[test]
fn archived_lanes() -> Result<()> {
    let actual = run_lanes(SimRevision::V1)?;
    assert_eq!(
        actual,
        [
            "1b8db2229ea0613033f824dcb5947f64ce609c5052882a937d8295cb20cc8927",
            "f078ee6d0206d92372793df27d2c33dfa683f5e2f4e07767c86e0cede5b3083f",
            "7ea489d5ffacf65bcb5414015dc8f0bf99b7ed4891cd36802861a01f981a1db3"
        ]
    );
    Ok(())
}

fn run_lanes(revision: SimRevision) -> Result<Vec<String>> {
    check_environment()?;
    let map = arena()?;
    let program = map.replay_program(revision)?;
    let map = program.as_ref().unwrap_or(&map);
    assert!(map.block(7));
    let mut actual = vec![];
    for rate in TickRate::ALL {
        let cfg = Physics {
            revision,
            rate,
            ramp_fix: false,
            ..Physics::BHOP
        };
        let mut state = MapState::default();
        let mut bytes = Vec::with_capacity(MapState::MAX_CHECKPOINT);
        let mut hash = Sha256::new();
        hash.update(cfg.bytes());
        let mut hit = [false; 10];
        for (lane, (x, z, v, ground, seconds)) in [
            (-125., 45., Vec3::new(540., 0., -175.), None, 0.65),
            (-48., EPSILON, Vec3::X * 230., Some(0), 0.40),
            (0., 4., Vec3::X * 100., None, 0.40),
            (-17., 10., Vec3::ZERO, None, 0.35),
            (-17.125, EPSILON, Vec3::X * 200., Some(0), 0.85),
            (0., EPSILON, Vec3::ZERO, Some(3), 0.85),
            (0., EPSILON, Vec3::ZERO, Some(4), 1.25),
        ]
        .into_iter()
        .enumerate()
        {
            let mut p = Player {
                position: Vec3::new(x, lane as f32 * 256., z),
                velocity: v,
                ground,
                ..Default::default()
            };
            let ticks = (seconds / rate.dt()).ceil() as usize;
            let info = allocation_counter::measure(|| {
                for tick in 0..ticks {
                    let mut cmd = UserCmd::default();
                    if (1..=3).contains(&lane) {
                        cmd.forward = 400.;
                        cmd.buttons = buttons::FORWARD;
                        if lane == 2 {
                            cmd.pitch = -25.;
                            cmd.yaw = tick as f32 * 2.35;
                        }
                    }
                    let out = map.step(&cfg, &mut p, &mut state, cmd);
                    assert!(!out.overflow);
                    hit[0] |= out.movement.ramp_touch;
                    hit[1] |= out.movement.crease;
                    hit[2] |= out.movement.step_height >= 13.;
                    hit[3] |= p.water_level == 3;
                    hit[4] |= p.mode == MoveMode::Ladder && p.position.z > 48.;
                    hit[5] |= map
                        .moved_brushes(&state)
                        .any(|(id, angle)| id == 1 && angle.abs() >= 80.);
                    hit[6] |= p.ground == Some(3) && p.position.z > 19.;
                    hit[7] |= p.ground == Some(4) && p.position.x > 48.;
                    hit[8] |= out.teleported && p.position.y == 1792.;
                    hit[9] |= out.block_reset && p.position.y == 2048.;
                    for word in p.words() {
                        hash.update(word.to_le_bytes());
                    }
                    bytes.clear();
                    state.write_checkpoint(&mut bytes).unwrap();
                    hash.update((bytes.len() as u32).to_le_bytes());
                    hash.update(&bytes);
                }
            });
            assert_eq!(info.count_total, 0);
        }
        let digest = format!("{:x}", hash.finalize());
        println!("torture {rate:?} {digest} features={hit:?} allocations=0");
        assert_eq!(hit, [true; 10], "{rate:?}");
        actual.push(digest);
    }
    Ok(actual)
}
