//! Map-specific collision and timing checks. Only the approaches under
//! test are driven. Mid-course placements do not prove a full traversal.
mod support;
use anyhow::{Context, Result, ensure};
use carve_db::Sqlite;
use carve_plugins::{Host, Phase, Runner};
use carve_sim::{
    Physics, TickRate, UserCmd, Vec3, buttons,
    game::{Map, MapState, Pose},
};

fn drive(h: &mut Host, map: &Map, r: &mut Runner, yaw: f32, n: u32) -> Result<u32> {
    let mut teleports = 0;
    for _ in 0..n {
        let input = UserCmd {
            forward: 400.,
            buttons: buttons::FORWARD,
            ..UserCmd::look(0., yaw)
        };
        let step = h.step(map, r, input)?;
        ensure!(
            !step.died && !step.overflow && !step.block_reset,
            "unexpected reset or overflow"
        );
        teleports += u32::from(step.teleported);
        if r.phase() == Phase::Finished || r.phase() == Phase::Invalid {
            break;
        }
    }
    Ok(teleports)
}

fn main() -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::args_os().nth(1).context("portals MAPS")?);
    nextgen(&dir)?;
    let name = "bhop_bihopfun2";
    let (map, id) = support::level(&dir.join(format!("{name}.bsp")), name)?;
    for rate in TickRate::ALL {
        let cfg = Physics {
            rate,
            ..Physics::BHOP
        };
        let mut h = Host::new(&map, cfg, Box::new(Sqlite::memory()?), name, id, 0)?;
        let mut r = h.join(&map, "runner", false)?;
        // The red and green rectangles look adjacent. The invisible
        // player clip at x=-1304 must stop the standing hull at -1288.
        ensure!(drive(&mut h, &map, &mut r, 180., rate.ticks(2.))? == 0);
        let x = r.player.position.x;
        ensure!(
            (x + 1288.).abs() < 0.05 && r.phase() == Phase::Running,
            "backwards {x} {:?}",
            r.phase()
        );
        // Negative control. Starting just inside that wall, approaching
        // the finish without the last portal cannot set a record.
        r.player = Pose {
            position: Vec3::new(-1339., 1920., -351.),
            yaw: 180.,
            pitch: 0.,
        }
        .spawn();
        ensure!(drive(&mut h, &map, &mut r, 180., rate.ticks(0.5))? == 0);
        ensure!(
            r.phase() == Phase::Invalid && h.storage().best(r.board(), None)?.is_none(),
            "finish without the portal"
        );
        h.command(&map, &mut r, "!r")?;
        ensure!(
            drive(&mut h, &map, &mut r, 180., rate.ticks(1.))? == 0 && r.phase() == Phase::Running
        );
        // Place outside the last portal, then run into it. The physical
        // checkpoint and the arrival must both count on this command.
        r.player = Pose {
            position: Vec3::new(4708., 6890., 7542.),
            yaw: -90.,
            pitch: 0.,
        }
        .spawn();
        let warps = drive(&mut h, &map, &mut r, -90., rate.ticks(1.))?;
        ensure!(
            warps == 1 && r.phase() == Phase::Finished,
            "{warps} portals, {:?} {:?}",
            r.phase(),
            r.player.position
        );
        let record = h
            .storage()
            .best(r.board(), None)?
            .context("missing result")?;
        let splits = h.storage().splits(record.id)?;
        ensure!(splits.len() == 1 && splits[0].elapsed_ns <= record.run.elapsed_ns);
        println!(
            "{name} {} Hz clip={x:.4} missed_portal=invalid return={:?} splits={}",
            rate.label(),
            r.phase(),
            splits.len()
        );
    }
    Ok(())
}

fn nextgen(dir: &std::path::Path) -> Result<()> {
    let name = "bhop_nextgen";
    let (map, _) = support::level(&dir.join(format!("{name}.bsp")), name)?;
    ensure!(map.stats.contact_panels == 3);
    for rate in TickRate::ALL {
        let cfg = Physics {
            rate,
            ..Physics::BHOP
        };
        let mut io = MapState::default();
        let mut p = Pose {
            position: Vec3::new(-5347., -3830., 369.),
            ..Pose::default()
        }
        .spawn();
        let run = UserCmd {
            forward: 400.,
            buttons: buttons::FORWARD,
            ..Default::default()
        };
        let mut side = 0;
        for i in 1..=rate.ticks(2.) {
            let step = map.step(&cfg, &mut p, &mut io, run);
            ensure!(
                !step.teleported && !step.overflow && !step.died,
                "side approach failed at {i}"
            );
            if map.brush_changes(&io).any(|x| x == (14, false)) {
                side = i;
                break;
            }
        }
        ensure!(side != 0, "side panel at {:?}", p.position);
        // A runner who walks across the timed block is reset. The broken
        // panel must stay gone for this runner on their second approach.
        let mut reset = 0;
        for i in 1..=rate.ticks(0.3) {
            let step = map.step(&cfg, &mut p, &mut io, run);
            ensure!(!step.overflow && !step.died);
            if step.teleported {
                reset = i;
                break;
            }
        }
        ensure!(
            reset > 0 && p.position.distance(Vec3::new(-5346.78, -3929.85, 369.)) < 0.1,
            "timed block reset {reset} {:?}",
            p.position
        );
        let mut jumped = false;
        for _ in 0..rate.ticks(2.) {
            let mut input = run;
            if p.position.x >= -5228. {
                input.buttons |= buttons::JUMP;
            }
            let step = map.step(&cfg, &mut p, &mut io, input);
            ensure!(
                !step.teleported && !step.overflow && !step.died,
                "second approach {step:?}"
            );
            jumped |= step.movement.jumped;
            if p.position.x > -5130. {
                break;
            }
        }
        ensure!(
            jumped && p.position.x > -5130.,
            "could not pass first panel, {:?}",
            p.position
        );
        // Place at the smoke column just above the two-panel drop shaft.
        // Fall through both panels into the actual level-three portal.
        p = Pose {
            position: Vec3::new(-1390., -3935., 3264.),
            ..Pose::default()
        }
        .spawn();
        let mut fall = 0;
        for i in 1..=rate.ticks(2.) {
            let step = map.step(&cfg, &mut p, &mut io, UserCmd::default());
            ensure!(!step.died && !step.overflow);
            if step.teleported {
                fall = i;
                break;
            }
        }
        let changes = map.brush_changes(&io).collect::<Vec<_>>();
        ensure!(
            changes == [(14, false), (280, false), (279, false)]
                && fall > 0
                && p.position == Vec3::new(4683., -7309., 2760.),
            "shaft {fall} position {:?} changes {changes:?}",
            p.position
        );
        let mut data = vec![];
        io.write_checkpoint(&mut data)?;
        ensure!(map.read_checkpoint(&mut data.as_slice()) == Some(io));
        ensure!(map.brush_changes(&MapState::default()).next().is_none());
        println!(
            "{name} {} Hz side={side} reset=+{reset} shaft={fall} panels={} arrival={:?}",
            rate.label(),
            changes.len(),
            p.position
        );
    }
    Ok(())
}
