//! Exercise the real per-runner trigger chains in surf_nebula and
//! surf_the_gloaming. The starting poses are local test fixtures.
use anyhow::{Context, Result, ensure};
use carve_bsp::{Bsp, collision::EPSILON};
use carve_sim::{
    Physics, Player, TickRate, UserCmd, Vec3,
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
    let map = load("surf_nebula")?;
    let hub = [-12078., -3894., -10080.];
    for rate in TickRate::ALL {
        let physics = Physics {
            rate,
            ..Physics::SURF
        };
        for (entity, origin, rise, delay, arrival) in [
            (510, [-9504., 104., -3008.], 248., 5., hub),
            (620, [-1406., -13110., -11896.], 344., 5., hub),
            (614, [12306., -6134., -8632.], 416., 6., hub),
            (596, [978., 7434., -10384.], 544., 8., hub),
            (
                591,
                [-13262., -5014., -10896.],
                544.,
                8.,
                [7858., 7452.84, -8672.],
            ),
            (
                631,
                [-10894., -5014., -10896.],
                544.,
                8.,
                [-2350., 746., -7232.],
            ),
            (
                659,
                [-12078., -6198., -10896.],
                544.,
                8.,
                [5722., -6134., -5488.],
            ),
            (
                630,
                [-12078., -2550., -10672.],
                544.,
                8.,
                [6399.99, 93.21, 8688.],
            ),
        ] {
            let mut io = MapState::default();
            // BSP brush entities are inset by half a unit.
            let start = Vec3::from_array(origin) + Vec3::Z * (EPSILON - 0.5);
            let mut p = Player {
                position: start,
                ground: Some(entity),
                ..Default::default()
            };
            let open = rate.ticks(1.) + 1;
            let final_tick = rate.ticks(delay) + 1;
            let mut bytes = Vec::with_capacity(MapState::MAX_CHECKPOINT);
            for t in 1..=final_tick {
                let out = map.step(&physics, &mut p, &mut io, UserCmd::default());
                ensure!(!out.overflow && !out.died, "platform {entity} tick {t}");
                let offset = (t.saturating_sub(open - 1) as f32 * (100. * rate.dt())).min(rise);
                let actual = map.brush_offsets(&io).next();
                ensure!(
                    actual == (offset > 0.).then_some((entity, Vec3::Z * offset)),
                    "brush {entity} at tick {t}, want {offset}, found {actual:?}"
                );
                if t < final_tick {
                    ensure!(
                        p.ground == Some(entity)
                            && !out.teleported
                            && p.position == start + Vec3::Z * offset
                            && p.velocity == Vec3::ZERO,
                        "{entity} tick {t} expected z {}, observed {:?} ground {:?}, v {:?}",
                        start.z + offset,
                        p.position,
                        p.ground,
                        p.velocity
                    );
                } else {
                    ensure!(
                        out.teleported && p.position == Vec3::from_array(arrival),
                        "{entity} portal: {:?}",
                        p.position
                    );
                }
                bytes.clear();
                io.write_checkpoint(&mut bytes)?;
                let saved = map
                    .read_checkpoint(&mut bytes.as_slice())
                    .context("bad lift state")?;
                ensure!(saved == io);
                io = saved;
            }
            println!(
                "surf_nebula  {} Hz  {entity}  lift={rise}  exit={final_tick}  {:?}",
                rate.label(),
                p.position
            );
        }
    }
    let map = load("surf_the_gloaming")?;
    for rate in TickRate::ALL {
        let physics = Physics {
            rate,
            ..Physics::SURF
        };
        let mut pos = Player {
            position: Vec3::new(-14766., 14528., -14304. + EPSILON),
            ..Default::default()
        };
        let mut io = MapState::default();
        #[derive(Copy, Clone, PartialEq)]
        enum Leg {
            Board,
            Leave,
            Return,
            Rest,
        }
        use Leg::*;
        let mut phase = Board;
        let mut last_z = 0.;
        let mut up = 0;
        let mut down = 0;
        let mut off = 0;
        let mut bottom = 0;
        let mut held = 0;
        for t in 1..=rate.ticks(20.) {
            let fwd = match phase {
                Board if pos.position.x < -14596. => 400.,
                Leave => 400.,
                Return if pos.position.x > -14472. => -400.,
                _ => 0.,
            };
            let cmd = UserCmd {
                forward: fwd,
                buttons: match fwd {
                    400. => carve_sim::buttons::FORWARD,
                    -400. => carve_sim::buttons::BACK,
                    _ => 0,
                },
                ..Default::default()
            };
            let r = map.step(&physics, &mut pos, &mut io, cmd);
            ensure!(!r.died && !r.teleported && !r.overflow);
            let lift = map
                .brush_offsets(&io)
                .find(|(e, _)| *e == 346)
                .map_or(0., |(_, x)| x.z);
            if lift != last_z {
                ensure!(
                    pos.ground == Some(346) && pos.position.z == -14304.5 + EPSILON + lift,
                    "t={t} {:?} z={lift} ground={:?}",
                    pos.position,
                    pos.ground
                );
                if lift > last_z {
                    up += 1;
                } else {
                    down += 1;
                }
                let delta = 100. * rate.dt();
                if phase == Board {
                    ensure!(lift == (last_z + delta).min(448.), "rise")
                } else {
                    ensure!(lift == (last_z - delta).max(0.), "fall")
                }
            }
            last_z = lift;
            match phase {
                Board if lift == 448. => phase = Leave,
                Leave if pos.position.x > -14300. => {
                    off = t;
                    phase = Return;
                }
                Return if lift == 0. => {
                    bottom = t;
                    phase = Rest;
                }
                Rest => {
                    held += 1;
                    if held >= rate.ticks(0.5) {
                        break;
                    }
                }
                _ => {}
            }
        }
        let distance_ticks = (448. / (100. * rate.dt())).ceil() as u32;
        ensure!(
            up == distance_ticks
                && down == distance_ticks
                && bottom > off
                && off > 0
                && held >= rate.ticks(0.5)
                && pos.ground == Some(346),
            "lift up={up}, down={down} final {:?} {:?}",
            pos.position,
            pos.ground
        );
        println!(
            "surf_the_gloaming  {} Hz  346  up={up}  top_relay={off}  down={down}  returned={bottom}",
            rate.label()
        );
    }
    Ok(())
}
