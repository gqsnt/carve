//! Regression of shipped movement, independent of the options-off SDK oracle.
use anyhow::Result;
use carve_bsp::collision::{CollisionBuilder, EPSILON, LADDER, Plane, SOLID, WATER};
use carve_sim::{Bounds, MoveMode, Physics, Player, TickRate, UserCmd, Vec3, buttons, move_player};
use sha2::{Digest, Sha256};

#[test]
fn shipped_surf() -> Result<()> {
    let cfg = Physics::SURF;
    assert_eq!(cfg.rate, TickRate::Source);
    assert_eq!(cfg.bunnyhop_cap, Some(1.2));
    assert!(!cfg.autobhop && !cfg.jump_align && cfg.ramp_fix);
    assert_eq!(
        trace(cfg)?,
        "9d531918fc770bbf934d7c725b4150a0f63eff819fb7bce5c0bca187139aa8d9"
    );
    Ok(())
}

#[test]
fn shipped_bhop() -> Result<()> {
    let cfg = Physics::BHOP;
    assert_eq!(cfg.rate, TickRate::Hundred);
    assert_eq!(cfg.bunnyhop_cap, None);
    assert!(cfg.autobhop && cfg.jump_align && cfg.ramp_fix);
    assert_eq!(
        trace(cfg)?,
        "f5ac36543dccd815481e4686d06bf133367e18149476fa01b95295d0be7e7733"
    );
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum Scene {
    Flat,
    Surf,
    Ramp,
    Step,
    Air,
    Corner,
    Ladder,
    Water,
}

fn trace(cfg: Physics) -> Result<String> {
    use Scene::*;
    let mut hash = Sha256::new();
    hash.update(cfg.bytes());
    for scene in [Flat, Surf, Ramp, Step, Air, Corner, Ladder, Water] {
        let mut b = CollisionBuilder::default();
        let max = Vec3::splat(4096.);
        let min = -max;
        let mut player = Player::default();
        let mut cmd = UserCmd::default();
        match scene {
            Flat | Step => {
                b.cuboid(Bounds::new(min, max.with_z(0.)), SOLID, 0)?;
                player.ground = Some(0);
                player.position.z = EPSILON;
                player.velocity.x = 700.;
                if matches!(scene, Step) {
                    b.cuboid(Bounds::new(min.with_x(20.), max.with_z(16.)), SOLID, 0)?;
                    cmd.forward = 400.;
                } else {
                    cmd.buttons = buttons::JUMP;
                }
            }
            Surf | Ramp => {
                let normal = if matches!(scene, Surf) {
                    player.position.z = 22.;
                    player.velocity = Vec3::new(600., 0., -400.);
                    Vec3::new(0., 0.8, 0.6)
                } else {
                    // The two-unit ground probe reaches the slope before the hull does.
                    player.position.z = 14.5;
                    player.velocity.z = -94.;
                    Vec3::new(0.6, 0., 0.8)
                };
                let planes =
                    [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, -Vec3::Z, normal].map(|n| Plane {
                        normal: n,
                        distance: if n == normal { 0. } else { max.x },
                    });
                b.convex(Bounds::new(min, max), &planes, SOLID, 0)?;
            }
            Air => {
                player.velocity.x = 700.;
                cmd.side = 400.;
            }
            Corner => {
                b.cuboid(Bounds::new(min.with_x(20.), max), SOLID, 0)?;
                b.cuboid(Bounds::new(min.with_y(21.), max), SOLID, 0)?;
                player.velocity = Vec3::new(800., 800., -300.);
            }
            Ladder => {
                b.cuboid(Bounds::new(min.with_x(32.), max), SOLID | LADDER, 0)?;
                player.position.x = 15.96;
                cmd.forward = 400.;
                cmd.buttons = buttons::FORWARD;
            }
            Water => {
                b.cuboid(Bounds::new(min, max.with_z(128.)), WATER, 0)?;
                cmd.buttons = buttons::JUMP;
            }
        }
        let world = b.finish();
        let mut jumps = 0;
        let allocations = allocation_counter::measure(|| {
            for tick in 0..100 {
                if matches!(scene, Air) {
                    cmd.yaw = tick as f32 * 2.25;
                    cmd.buttons = if (20..40).contains(&tick) {
                        buttons::DUCK
                    } else {
                        0
                    };
                }
                let m = move_player(&world, &cfg, &mut player, cmd);
                jumps += u32::from(m.jumped);
                // Witness the interaction before freezing its entire trajectory.
                if tick == 0 {
                    let p = player;
                    match scene {
                        Flat => {
                            assert!(m.jumped);
                            assert_eq!(p.speed() < 313., cfg.bunnyhop_cap.is_some());
                            let rise =
                                (cfg.jump_impulse - cfg.gravity * cfg.rate.dt()) * cfg.rate.dt();
                            assert_eq!(p.position.z > rise + 0.4, cfg.jump_align);
                        }
                        Surf => assert!(m.ramp_touch && !p.grounded()),
                        Ramp => assert!(m.landed && !m.blocked && p.velocity.x > 40.),
                        Step => assert!(m.step_height > 15.),
                        Air => assert!(!m.blocked && p.velocity.y < 0. && p.velocity.z < 0.),
                        Corner => assert!(m.blocked && p.speed() < 1.),
                        Ladder => assert!(p.mode == MoveMode::Ladder && p.position.z > 0.),
                        Water => assert!(p.water_level == 3 && p.velocity.z > 0.),
                    }
                }
                for word in player.words() {
                    hash.update(word.to_le_bytes());
                }
                hash.update([
                    u8::from(m.jumped),
                    u8::from(m.landed),
                    u8::from(m.ramp_touch),
                    m.ramp_retries,
                ]);
                hash.update(m.step_height.to_le_bytes());
            }
        });
        assert_eq!(allocations.count_total, 0, "{scene:?}");
        if matches!(scene, Flat) {
            assert_eq!(jumps, if cfg.autobhop { 2 } else { 1 });
        }
    }
    let digest = format!("{:x}", hash.finalize());
    println!(
        "{} shipped SHA-256={digest} allocations=0",
        cfg.sim_version().name()
    );
    Ok(digest)
}
