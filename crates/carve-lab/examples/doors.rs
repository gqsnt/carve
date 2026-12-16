//! Replay deterministic movement and use inputs from local fixtures near
//! two touch doors and a linked bank of nine button-driven gates.
use anyhow::{Context, Result, ensure};
use carve_bsp::{
    Bsp,
    collision::{EPSILON, PLAYER_SOLID},
};
use carve_sim::{
    Bounds, Physics, Player, TickRate, TraceWorld, UserCmd, Vec3, buttons,
    game::{Map, MapState},
};
use std::path::PathBuf;

fn main() -> Result<()> {
    let maps = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .context("expected maps directory")?,
    );
    let load = |name: &str| Map::compile(Bsp::open(maps.join(format!("{name}.bsp")))?.level()?);
    let star = load("bhop_starlight")?;
    let subway = load("surf_subway")?;
    ensure!(star.stats.rotating_doors == 2 && subway.stats.rotating_doors == 9);
    for rate in TickRate::ALL {
        let physics = Physics {
            rate,
            ..Physics::BHOP
        };
        for (door, feet, yaw, dir, sign) in [
            (30, [-1840., 35., -160.], 180., -Vec3::X, -1.),
            (166, [-3142., 4534., 85.], 90., Vec3::Y, -1.),
        ] {
            let start = Vec3::from_array(feet) + Vec3::Z * EPSILON;
            let mut p = Player {
                position: start,
                ground: Some(0),
                ..Player::default()
            };
            let mut io = MapState::default();
            let at = start + Vec3::Z * 48.;
            let probe = |io: &MapState| {
                star.world(io)
                    .trace(at, at + dir * 148., Bounds::point(Vec3::ZERO), PLAYER_SOLID)
            };
            ensure!(probe(&io).entity == door, "{door} closed {:?}", probe(&io));
            let mut hit = 0;
            let mut peak = 0.;
            let mut bytes = Vec::with_capacity(MapState::MAX_CHECKPOINT);
            let mut farthest = 0.0f32;
            for t in 1..=rate.ticks(8.) {
                let cmd = UserCmd {
                    yaw,
                    forward: if (p.position - start).dot(dir) < 137. {
                        400.
                    } else {
                        0.
                    },
                    ..UserCmd::default()
                };
                let step = star.step(&physics, &mut p, &mut io, cmd);
                ensure!(
                    !step.overflow && !step.died && !step.teleported,
                    "{door} tick {t} {:?}",
                    p.position
                );
                if hit == 0
                    && [step.movement.impact.entity, step.movement.step_contact].contains(&door)
                {
                    hit = t;
                }
                if let Some((id, v)) = star.moved_brushes(&io).next() {
                    ensure!(
                        id == door && hit != 0 && sign * v > 0.,
                        "{door} tick {t} hit={hit} angle={v}"
                    );
                    if v * sign > peak {
                        peak = v * sign;
                    }
                    if peak == 90. && v * sign == 90. {
                        ensure!(probe(&io).entity != door, "{door} still in the way");
                    }
                }
                farthest = farthest.max((p.position - start).dot(dir));
                bytes.clear();
                io.write_checkpoint(&mut bytes)?;
                let saved = star
                    .read_checkpoint(&mut bytes.as_slice())
                    .context("invalid door checkpoint")?;
                ensure!(saved == io);
                io = saved;
            }
            println!(
                "bhop_starlight {rate:?} door={door} impact={hit} peak={} progress={farthest:.4} end={:?} pose={:?}",
                peak * sign,
                p.position,
                star.moved_brushes(&io).next()
            );
            ensure!(
                hit > 0
                    && peak == 90.
                    && farthest >= 137.
                    && probe(&io).entity == door
                    && star.moved_brushes(&io).next().is_none()
            );
        }
        let physics = Physics {
            rate,
            ..Physics::SURF
        };
        let start = Vec3::new(-11745., -474., -3284. + EPSILON);
        let mut p = Player {
            position: start,
            ground: Some(0),
            ..Player::default()
        };
        let mut io = MapState::default();
        let at = Vec3::new(-11787., -446., -3200.);
        let probe = |io: &MapState| {
            subway.world(io).trace(
                at,
                at - Vec3::X * 73.,
                Bounds::point(Vec3::ZERO),
                PLAYER_SOLID,
            )
        };
        ensure!(probe(&io).entity == 10, "closed turnstile {:?}", probe(&io));
        let mut opened = 0;
        for t in 1..=rate.ticks(6.5) {
            let cmd = UserCmd {
                yaw: 180.,
                pitch: 19.,
                buttons: if t == 2 { buttons::USE } else { 0 },
                ..UserCmd::default()
            };
            let step = subway.step(&physics, &mut p, &mut io, cmd);
            ensure!(!step.overflow && !step.teleported && !step.died);
            if t == 2 {
                ensure!(
                    step.fired == 9,
                    "button fired {} at {:?}",
                    step.fired,
                    p.eye()
                );
            }
            let actual = subway.moved_brushes(&io);
            if t > 2 && t <= rate.ticks(4.5) {
                ensure!(
                    actual.clone().count() == 9,
                    "t={t} expected all turnstiles, got {:?}",
                    actual.clone().collect::<Vec<_>>()
                );
                let angle = (((t - 2) as f32) * (100. * rate.dt())).min(90.);
                for (id, v) in actual {
                    ensure!(
                        (10..=34).contains(&id) && (id - 10) % 3 == 0 && v == angle,
                        "{id} at {v} instead of {angle}"
                    );
                }
                if angle == 90. && opened == 0 {
                    opened = t;
                    ensure!(probe(&io).entity != 10);
                }
            }
        }
        ensure!(
            opened != 0 && probe(&io).entity == 10 && subway.moved_brushes(&io).next().is_none()
        );
        println!("surf_subway {rate:?} button=9 opened=9 full_tick={opened} reclosed=9");
    }
    Ok(())
}
