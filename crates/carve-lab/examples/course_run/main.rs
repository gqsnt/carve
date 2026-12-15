//! Closed-loop offline drive followed by command playback, read-only
//! comparisons with persisted WR/PR bots and an independent camera check.
mod pilot;

use anyhow::{Context, Result, ensure};
use carve_bsp::Bsp;
use carve_db::{Sqlite, ZoneKind};
use carve_plugins::{Host, Phase, Runner, ghost::Ghost};
use carve_sim::{Physics, UserCmd, game::Map};
use std::path::Path;

fn session(map: &Map, db: &Path) -> Result<(Host, Runner)> {
    let mut host = Host::new(
        map,
        Physics::BHOP,
        Box::new(Sqlite::open(db)?),
        "bhop_eazy_v2",
        0xec36e9ce,
        0,
    )?;
    let runner = host.join(map, "course drive", false)?;
    Ok((host, runner))
}

fn verify(map: &Map, db: &Path, original: &Runner, commands: &[UserCmd]) -> Result<()> {
    // All handles of the first session have already closed. Reopen WAL.
    let (mut host, mut runner) = session(map, db)?;
    let board = runner.board();
    let best = host.storage().best(board, None)?.context("missing WR")?;
    let splits = host.storage().splits(best.id)?;
    ensure!(
        splits.len() == 4
            && best.run.elapsed_ns == original.readout().elapsed_ns
            && runner.wr_ns == Some(best.run.elapsed_ns)
            && runner.pr_ns == runner.wr_ns,
        "lost run"
    );
    let mut total = 0;
    for stage in 1..=5 {
        let rec = host
            .storage()
            .best(carve_db::Board { stage, ..board }, None)?
            .context("missing stage")?;
        total += rec.run.elapsed_ns;
        let tape = Ghost::open(host.storage().replay(rec.id)?)?;
        ensure!(tape.frames() == rec.run.ticks + 1, "section recording");
        if stage < 5 {
            let at = splits[usize::from(stage) - 1];
            ensure!(
                at.number == stage + 1
                    && at.kind == ZoneKind::Stage
                    && at.elapsed_ns == total
                    && at.speed.is_some(),
                "stage {stage} split"
            );
        }
        println!(
            "stage {stage} {} ns cumulative {total} ns",
            rec.run.elapsed_ns
        );
    }
    ensure!(total == best.run.elapsed_ns, "lost time across portals");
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
    for &cmd in commands {
        let movement = host.step(map, &mut runner, cmd)?;
        ensure!(!movement.overflow && !movement.died && !movement.block_reset);
        if runner.phase() == Phase::Running
            || (runner.phase() == Phase::Finished && frames <= best.run.ticks)
        {
            let tick = runner.clock();
            let index = (tick - *at.get_or_insert(tick)) as u32;
            ensure!(index == frames, "lost frame at {index}");
            let f = ghost.frame(index).context("missing frame")?;
            for bot in &runner.ghosts {
                ensure!(
                    bot.as_ref().is_some_and(|b| b.pose == f),
                    "bot mismatch at {index}"
                );
            }
            if index == 0 || index == best.run.ticks {
                // Both edges are interpolated to the exact hull crossing.
                let x = if index == 0 { 272. } else { 4752. };
                ensure!(f.position.x == x, "edge {index} at {}", f.position);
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
    ensure!(frames == ghost.frames() && cuts == 4, "incomplete replay");
    ensure!(
        runner.player == original.player
            && runner.io == original.io
            && runner.phase() == Phase::Finished
            && runner.readout().elapsed_ns == total,
        "playback diverged"
    );
    ensure!(
        host.storage().best(board, None)? == Some(best),
        "equal time replaced WR"
    );
    println!(
        "both bots {frames}/{frames}, {cuts} portal cuts, maximum interior axis error {largest} u"
    );
    host.command(map, &mut runner, "!spec")?;
    let frozen = runner.player;
    for i in 1..frames {
        host.step(map, &mut runner, UserCmd::default())?;
        let f = ghost.frame(i).context("missing watch frame")?;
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
    host.command(map, &mut runner, "!spec off")?;
    ensure!(!runner.watching() && runner.phase() == Phase::Ready);
    println!("first-person WR playback and restart PASS");
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let path = args
        .next()
        .context("course_run <bhop_eazy_v2.bsp> <new.sqlite>")?;
    let out = args.next().context("provide a fresh test database")?;
    let db = Path::new(&out);
    let mut f = Bsp::open(path)?;
    ensure!(
        f.header().directory_id() == 0xec36e9ce,
        "unexpected map revision"
    );
    let map = Map::compile(f.level()?)?;
    std::fs::File::create_new(db).context("provide an unused output path")?;
    let (host, runner) = session(&map, db)?;
    let (original, commands) = pilot::Drive::complete(&map, host, runner)?;
    verify(&map, db, &original, &commands)
}
