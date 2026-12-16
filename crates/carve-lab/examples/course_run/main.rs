//! Closed-loop offline drive followed by command playback, read-only
//! comparisons with persisted WR/PR bots and an independent camera check.
mod linear;
mod pilot;
mod surf;

use anyhow::{Context, Result, ensure};
use carve_db::{Sqlite, ZoneKind};
use carve_plugins::{Host, Phase, Runner, ghost::Ghost};
use carve_server::Arena;
use carve_sim::{Physics, UserCmd};
use std::{io::Write, path::Path};

// The v0.1 timings are frozen to the arithmetic of the original SDK.
fn fixture(cfg: Physics) -> Physics {
    #[cfg(all(feature = "sdk-fixtures", target_arch = "x86_64"))]
    let cfg = cfg.intel_fixture();
    cfg
}

fn session(arena: &Arena, db: &Path) -> Result<(Host, Runner)> {
    let mut host = Host::new(
        &arena.map,
        fixture(Physics::for_map(&arena.name)),
        Box::new(Sqlite::open(db)?),
        &arena.name,
        arena.identity.directory,
        arena.identity.supplement,
    )?;
    println!("drive arithmetic {:?}", host.physics().arithmetic);
    let runner = host.join(&arena.map, "course drive", false)?;
    Ok((host, runner))
}

enum Reference {
    Easy,
    Linear(&'static linear::Route, u64),
    Surf(surf::Reference),
}

fn verify(
    arena: &Arena,
    db: &Path,
    original: &Runner,
    commands: &[UserCmd],
    reference: Reference,
) -> Result<()> {
    let map = &arena.map;
    // All handles of the first session have already closed. Reopen WAL.
    let (mut host, mut runner) = session(arena, db)?;
    let board = runner.board();
    let best = host.storage().best(board, None)?.context("missing WR")?;
    let splits = host.storage().splits(best.id)?;
    let stages = match &reference {
        Reference::Linear(..) => 0,
        Reference::Easy => 5,
        Reference::Surf(clock) => u16::try_from(clock.sections.len())?,
    };
    ensure!(
        splits.len() == usize::from(stages.saturating_sub(1))
            && best.run.elapsed_ns == original.readout().elapsed_ns
            && runner.wr_ns == Some(best.run.elapsed_ns)
            && runner.pr_ns == runner.wr_ns,
        "lost run"
    );
    let mut total = match reference {
        Reference::Linear(_, elapsed) => elapsed,
        _ => 0,
    };
    let mut launch_time = 0;
    for stage in 1..=stages {
        let section = if matches!(reference, Reference::Surf(_)) {
            let mut select = host.join(map, "stage selector", false)?;
            host.command(map, &mut select, &format!("!s{stage}"))?;
            ensure!(select.board().stage == stage && select.phase() == Phase::Ready);
            select.board()
        } else {
            carve_db::Board { stage, ..board }
        };

        let rec = host
            .storage()
            .best(section, None)?
            .context("missing stage")?;
        if let Reference::Surf(clock) = &reference {
            let i = usize::from(stage) - 1;
            ensure!(
                rec.run.elapsed_ns == clock.sections[i].1 - clock.sections[i].0,
                "stage {stage} duration {} expected {}",
                rec.run.elapsed_ns,
                clock.sections[i].1 - clock.sections[i].0
            );
            if i > 0 {
                let delay = clock.sections[i].0 - clock.sections[i - 1].1;
                ensure!(delay > 0, "expected to spend time in the launch zone");
                total += delay;
                launch_time += delay;
            }
        }
        total += rec.run.elapsed_ns;
        let tape = Ghost::open(host.storage().replay(rec.id)?)?;
        ensure!(tape.frames() == rec.run.ticks + 1, "section recording");
        if stage < stages {
            let at = splits[usize::from(stage) - 1];
            ensure!(
                at.number == stage + 1
                    && at.kind == ZoneKind::Stage
                    && at.elapsed_ns == total
                    && at.speed.is_some(),
                "stage {stage} split {} expected {total}",
                at.elapsed_ns
            );
        }
        println!(
            "stage {stage} {} ns cumulative {total} ns",
            rec.run.elapsed_ns
        );
    }
    ensure!(total == best.run.elapsed_ns, "lost time across portals");
    if matches!(reference, Reference::Surf(_)) {
        println!("time in stages 2–{stages} launch zones {launch_time} ns");
    }
    let data = host.storage().replay(best.id)?;
    println!(
        "full run {total} ns, {} B, {} frames",
        data.len(),
        best.run.ticks + 1
    );
    let mut ghost = Ghost::open(data)?;
    ensure!(ghost.frames() == best.run.ticks + 1, "frame count");
    host.command(map, &mut runner, "!ghost both")?;
    let mut at = None;
    let mut frames = 0;
    let mut largest = 0.0_f32;
    let mut cuts = 0;
    let mut heights = Vec::with_capacity(best.run.ticks as usize + 1);
    let mut edits = vec![(0u32, Vec::new())];
    // Optional diagnostic input stream. This includes the view epoch
    // observed just before each step so a benchmark may also use the wire path.
    let mut trace = std::env::var_os("CARVE_INPUTS")
        .map(std::fs::File::create_new)
        .transpose()?
        .map(std::io::BufWriter::new);
    if let Some(out) = &mut trace {
        writeln!(
            out,
            "{} {} {} {} {}",
            arena.name,
            arena.identity.directory,
            arena.identity.supplement,
            commands.len(),
            total
        )?;
    }
    for &cmd in commands {
        if let Some(out) = &mut trace {
            writeln!(
                out,
                "{} {} {} {} {} {} {}",
                runner.view_epoch, cmd.pitch, cmd.yaw, cmd.forward, cmd.side, cmd.up, cmd.buttons
            )?;
        }
        let movement = host.step(map, &mut runner, cmd)?;
        ensure!(!movement.overflow && !movement.died && !movement.block_reset);
        if runner.phase() == Phase::Running
            || (runner.phase() == Phase::Finished && frames <= best.run.ticks)
        {
            let tick = runner.clock();
            let index = (tick - *at.get_or_insert(tick)) as u32;
            ensure!(index == frames, "lost frame at {index}");
            let f = ghost.frame(index).context("missing frame")?;
            heights.push(runner.player.eye_height);
            if let Some((_, previous)) = edits.last()
                && !map.brush_changes(&runner.io).eq(previous.iter().copied())
            {
                let current = map.brush_changes(&runner.io).collect::<Vec<_>>();
                println!("frame {index} brush edits {current:?}");
                edits.push((index, current));
            }
            for bot in &runner.ghosts {
                ensure!(
                    bot.as_ref().is_some_and(|b| b.pose == f),
                    "bot mismatch at {index}"
                );
            }
            if index == 0 || index == best.run.ticks {
                // Both edges are interpolated to the exact hull crossing.
                let expected = match (&reference, index == 0) {
                    (Reference::Surf(clock), first) => {
                        if first {
                            clock.start
                        } else {
                            clock.end
                        }
                    }
                    (Reference::Easy, first) => f.position.with_x(if first { 272. } else { 4752. }),
                    (Reference::Linear(route, _), first) => {
                        let (axis, plane) = if first { route.start } else { route.end };
                        let mut p = f.position;
                        p[axis] = plane;
                        p
                    }
                };
                ensure!(
                    f.position == expected,
                    "edge {index} at {}, expected {expected}",
                    f.position
                );
            } else {
                let p = runner.player;
                let err = (f.position - p.position).abs().max_element();
                ensure!(
                    err <= 1. / 128.
                        && p.ducked == f.ducked
                        && f.buttons == p.old_buttons
                        && f.teleport == movement.teleported,
                    "frame {index} state mismatch"
                );
                cuts += u32::from(f.teleport);
                largest = largest.max(err);
            }
            frames += 1;
        }
    }
    ensure!(
        frames == ghost.frames() && cuts == u32::from(stages.saturating_sub(1)),
        "incomplete replay"
    );
    ensure!(
        runner.player == original.player
            && runner.io == original.io
            && runner.phase() == Phase::Finished
            && runner.readout().elapsed_ns == total,
        "playback diverged"
    );
    ensure!(
        host.storage().best(board, None)?.as_ref() == Some(&best),
        "equal time replaced WR"
    );
    println!(
        "both bots {frames}/{frames}, {cuts} portal cuts, maximum interior axis error {largest} u"
    );
    host.command(map, &mut runner, "!spec")?;
    let frozen = runner.player;
    let frozen_io = runner.io.clone();
    let mut eye_error = 0.0_f32;
    let check_brushes = |r: &Runner, frame| -> Result<()> {
        let n = edits.partition_point(|(tick, _)| *tick <= frame);
        let expected = &edits[n - 1].1;
        ensure!(
            map.brush_changes(r.view_io()).eq(expected.iter().copied()) && r.io == frozen_io,
            "brushes at {frame}"
        );
        Ok(())
    };
    for i in 0..frames {
        if i > 0 {
            host.step(map, &mut runner, UserCmd::default())?;
        }
        check_brushes(&runner, i)?;
        let f = ghost.frame(i).context("missing watch frame")?;
        let completed = splits.iter().filter(|s| s.tick <= i).count();
        let latest = completed.checked_sub(1).map_or(0, |j| splits[j].elapsed_ns);
        let hud = runner.readout();
        let eye = f32::from(hud.watching.context("lost spectator")?.eye) / 64.;
        eye_error = eye_error.max((eye - heights[i as usize]).abs());
        ensure!(eye_error <= 1. / 128., "replay view height at {i}");
        ensure!(
            hud.stage == completed as u16 + 1 && hud.split_ns == latest,
            "watch stage at {i}"
        );
        ensure!(
            runner.player == frozen
                && runner
                    .readout()
                    .watching
                    .is_some_and(|w| w.world && w.buttons == f.buttons)
                && runner.ghosts[0].as_ref().is_some_and(|b| b.pose == f),
            "watch at {i}"
        );
    }
    ensure!(runner.readout().elapsed_ns == total, "watch final time");
    for &(tick, _) in edits.iter().rev() {
        for seek in [tick, tick.saturating_sub(1)] {
            let at = seek as f64 * f64::from(best.run.rate.dt());
            host.command(map, &mut runner, &format!("!seek {at}"))?;
            check_brushes(&runner, seek)?;
        }
    }
    println!(
        "{} brush changes, max eye offset error {eye_error} u",
        edits.len() - 1
    );
    host.command(map, &mut runner, "!spec off")?;
    ensure!(!runner.watching() && runner.phase() == Phase::Ready);
    if let Some(mut out) = trace {
        out.flush()?;
    }
    println!("first-person WR playback and restart PASS");
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().context(
        "course_run <bhop_eazy_v2.bsp|bhop_lego2.bsp|bhop_octagon.bsp|surf_me.bsp|surf_santorini_ksf.bsp> <new.sqlite> [map.cvp]",
    )?;
    let out = args.next().context("provide a fresh test database")?;
    let props = args.next();
    let db = Path::new(&out);
    let arena = Arena::open(Path::new(&path), props.as_deref().map(Path::new))?;
    type Drive =
        fn(&carve_sim::game::Map, Host, Runner) -> Result<(Runner, Vec<UserCmd>, Reference)>;
    let drive: Drive = match (
        arena.name.as_str(),
        arena.identity.directory,
        props.is_some(),
    ) {
        ("bhop_eazy_v2", 0xec36e9ce, false) => |map: &_, host, runner| {
            let (r, c) = pilot::Drive::complete(map, host, runner)?;
            Ok((r, c, Reference::Easy))
        },
        ("bhop_lego2", 0xa5caf7be, false) => |map: &_, host, runner| {
            let (r, c, t) = linear::complete(&linear::LEGO, map, host, runner)?;
            Ok((r, c, Reference::Linear(&linear::LEGO, t)))
        },
        ("bhop_octagon", 0xcac91f69, false) => |map: &_, host, runner| {
            let (r, c, t) = linear::complete(&linear::OCTAGON, map, host, runner)?;
            Ok((r, c, Reference::Linear(&linear::OCTAGON, t)))
        },
        ("surf_me", 0xac9640bd, true) => |map: &_, host, runner| {
            let (r, c, t) = surf::complete(&surf::ME, map, host, runner)?;
            Ok((r, c, Reference::Surf(t)))
        },
        ("surf_santorini_ksf", 0x0811edd6, true) => |map: &_, host, runner| {
            let (r, c, t) = surf::complete(&surf::SANTORINI, map, host, runner)?;
            Ok((r, c, Reference::Surf(t)))
        },
        ("surf_me", 0xac9640bd, false) | ("surf_santorini_ksf", 0x0811edd6, false) => {
            anyhow::bail!("supply {}.cvp from carve-lab import-props", arena.name)
        }
        _ => anyhow::bail!("unexpected map, revision or supplement"),
    };
    ensure!(args.next().is_none(), "unexpected extra argument");
    std::fs::File::create_new(db).context("provide an unused output path")?;
    let (host, runner) = session(&arena, db)?;
    let (original, commands, reference) = drive(&arena.map, host, runner)?;
    verify(&arena, db, &original, &commands, reference)
}
