use anyhow::Result;
use carve_bsp::collision::{Collision, CollisionBuilder, EPSILON, SOLID, Trace};
use carve_sim::{buttons::*, *};

fn floor() -> Result<Collision> {
    let mut b = CollisionBuilder::default();
    b.cuboid(
        Bounds::new(Vec3::splat(-30000.), Vec3::new(30000., 30000., 0.)),
        SOLID,
        0,
    )?;
    Ok(b.finish())
}

fn grounded() -> Player {
    Player {
        position: Vec3::Z * EPSILON,
        ground: Some(0),
        ..Player::default()
    }
}

#[test]
fn jump_arc_and_button_latch_at_all_rates() -> Result<()> {
    let arena = floor()?;
    for rate in TickRate::ALL {
        let cfg = Physics {
            rate,
            jump_align: false,
            ..Physics::BHOP
        };
        let jump = UserCmd {
            buttons: JUMP,
            ..UserCmd::default()
        };
        for style in [Style::Normal, Style::Scroll] {
            let mut p = Player {
                style,
                ..grounded()
            };
            let first = move_player(&arena, &cfg, &mut p, jump);
            assert!(first.jumped && !p.grounded());
            let vz = cfg.jump_impulse - 800. * rate.dt();
            assert!((p.position.z - (EPSILON + vz * rate.dt())).abs() < 0.0001);
            let mut peak = 0.0_f32;
            let mut jumps = 1;
            for _ in 1..rate.ticks(1.) {
                jumps += u32::from(move_player(&arena, &cfg, &mut p, jump).jumped);
                peak = peak.max(p.position.z);
            }
            assert!((52.0..58.0).contains(&peak));
            assert_eq!(jumps, if style == Style::Scroll { 1 } else { 2 });
        }
    }
    Ok(())
}

#[test]
fn sdk_crouch_jump_preserves_eye_across_air_transition() -> Result<()> {
    let arena = floor()?;
    let cfg = Physics {
        body: Body::Standard,
        jump_align: false,
        ..Physics::BHOP
    };
    let mut a = grounded();
    let mut b = grounded();
    for p in [&mut a, &mut b] {
        move_player(
            &arena,
            &cfg,
            p,
            UserCmd {
                buttons: JUMP,
                ..UserCmd::default()
            },
        );
    }
    move_player(
        &arena,
        &cfg,
        &mut a,
        UserCmd {
            buttons: DUCK,
            ..UserCmd::default()
        },
    );
    move_player(&arena, &cfg, &mut b, UserCmd::default());
    assert!(a.ducked);
    assert!((a.position.z - b.position.z - 18.).abs() < 0.00001);
    assert!((a.eye() - b.eye()).length() < 0.00001);
    Ok(())
}

#[test]
fn air_cap_and_rate_dependent_acceleration() {
    let air = Collision::default();
    for rate in TickRate::ALL {
        let cfg = Physics {
            rate,
            air_accel: 5.,
            ..Physics::SURF
        };
        let mut p = Player {
            velocity: Vec3::X * 700.,
            ..Player::default()
        };
        let cmd = UserCmd {
            side: 400.,
            ..UserCmd::default()
        };
        move_player(&air, &cfg, &mut p, cmd);
        assert!((p.velocity.y + rate.dt() * 5. * cfg.run_speed).abs() < 0.0001);
        for _ in 0..10 {
            move_player(&air, &cfg, &mut p, cmd);
        }
        assert!((p.velocity.y + 30.).abs() < 0.0001);
        assert_eq!(p.velocity.x, 700.);
    }
}

// Exercise a bevel report and the independent smaller-hull probe. A normal
// wall must keep its normal when both hulls see an axis-aligned face.
struct Joint(bool);
impl TraceWorld for Joint {
    fn trace(&self, from: Vec3, to: Vec3, hull: Bounds, _: u32) -> Trace {
        let mut t = Trace::clear(to);
        let reduced = hull.min.x > -16.;
        let wall = if reduced { 5.2 } else { 5. };
        if from.x < wall && to.x >= wall {
            t.fraction = (wall - from.x) / (to.x - from.x);
            t.end = from + (to - from) * t.fraction;
            t.normal = if reduced && self.0 {
                Vec3::new(-0.2, 0.96, 0.2).normalize()
            } else {
                Vec3::NEG_X
            };
        }
        t
    }
    fn contents(&self, _: Vec3, _: u32) -> u32 {
        0
    }
}

#[test]
fn optional_bevel_retrace_preserves_a_ramp_but_not_a_wall() {
    for (body, wall_velocity) in [(Body::Standard, 0.), (Body::Css, -EPSILON)] {
        for fix in [false, true] {
            for sloped in [false, true] {
                let mut p = Player {
                    velocity: Vec3::X * 1000.,
                    ..Player::default()
                };
                let cfg = Physics {
                    ramp_fix: fix,
                    body,
                    ..Physics::SURF
                };
                let result = move_player(&Joint(sloped), &cfg, &mut p, UserCmd::default());
                if sloped && fix {
                    assert!(result.ramp_retries > 0 && p.velocity.x > 900.);
                } else {
                    assert_eq!(p.velocity.x, wall_velocity);
                }
            }
        }
    }
}

#[test]
fn identical_command_histories_without_allocations() -> Result<()> {
    let arena = floor()?;
    for rate in TickRate::ALL {
        let cfg = Physics {
            rate,
            ..Physics::BHOP
        };
        let mut a = grounded();
        let mut b = a;
        let info = allocation_counter::measure(|| {
            for i in 0..4096 {
                let cmd = UserCmd {
                    yaw: (i % 360) as f32,
                    forward: 400.,
                    buttons: JUMP | if i % 70 < 15 { DUCK } else { 0 },
                    ..UserCmd::default()
                };
                let ma = move_player(&arena, &cfg, &mut a, cmd);
                let mb = move_player(&arena, &cfg, &mut b, cmd);
                assert_eq!(ma, mb);
                assert_eq!(a, b);
            }
        });
        assert_eq!(info.count_total, 0);
    }
    Ok(())
}

#[test]
fn css_hulls_crouch_and_takeoff_band() -> Result<()> {
    for (body, stand, duck, eye, offset) in [
        (Body::Standard, 72., 54., 46., 18.),
        (Body::Css, 62., 45., 47., 8.5),
    ] {
        assert_eq!(body.hull(false).max.z, stand);
        assert_eq!(body.hull(true).max.z, duck);
        let mut p = Player {
            position: Vec3::Z * 64.,
            ..Player::default()
        };
        move_player(
            &Collision::default(),
            &Physics {
                body,
                ..Physics::BHOP
            },
            &mut p,
            UserCmd {
                buttons: DUCK,
                ..UserCmd::default()
            },
        );
        assert_eq!(p.eye_height, eye);
        assert_eq!(p.position.z, 64. + offset - 0.04);
    }
    let world = floor()?;
    let cfg = Physics {
        jump_align: true,
        ..Physics::BHOP
    };
    for (gap, takeoff) in [(0., 0.49), (0.85, 0.85), (1.975, 1.5)] {
        let mut p = grounded();
        p.position.z += gap;
        let jumped = move_player(
            &world,
            &cfg,
            &mut p,
            UserCmd {
                buttons: JUMP,
                ..UserCmd::default()
            },
        );
        assert!(jumped.jumped);
        assert!((p.position.z - (EPSILON + takeoff + 2.9399338)).abs() < 0.00001);
    }
    Ok(())
}

#[test]
fn downhill_probe_retains_lateral_impulse_only_with_ramp_fix() -> Result<()> {
    use carve_bsp::collision::Plane;
    let mut b = CollisionBuilder::default();
    let normal = Vec3::new(0.6, 0., 0.8);
    let bounds = Bounds::point(Vec3::ZERO).expand(Vec3::splat(100.));
    let mut planes = [Plane {
        normal,
        distance: 0.,
    }; 6];
    for (p, n) in planes
        .iter_mut()
        .zip([Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, -Vec3::Z])
    {
        *p = Plane {
            normal: n,
            distance: 100.,
        };
    }
    b.convex(bounds, &planes, SOLID, 0)?;
    let c = b.finish();
    for ramp_fix in [false, true] {
        let cfg = Physics {
            ramp_fix,
            ..Physics::SURF
        };
        let mut p = Player {
            position: Vec3::Z * 14.5,
            velocity: -Vec3::Z * 94.,
            ..Player::default()
        };
        let step = move_player(&c, &cfg, &mut p, UserCmd::default());
        assert!(step.landed && !step.blocked);
        assert_eq!(p.velocity.z, 0.);
        let expected = if ramp_fix { 48. } else { 0. };
        assert!((p.velocity.x - expected).abs() < 0.00001);
    }
    Ok(())
}

#[test]
fn no_alignment_while_holding_duck() -> Result<()> {
    let c = floor()?;
    let cfg = Physics {
        jump_align: true,
        ..Physics::BHOP
    };
    let mut p = Player {
        ducked: true,
        old_buttons: DUCK,
        ..grounded()
    };
    let cmd = UserCmd {
        buttons: DUCK | JUMP,
        ..UserCmd::default()
    };
    assert!(move_player(&c, &cfg, &mut p, cmd).jumped);
    assert!((p.position.z - EPSILON - 2.9799337).abs() < 0.00001);
    Ok(())
}
