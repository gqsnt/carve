//! Exercise the real plugin commands at every discovered timing start.
//! A forward path is a smoke test, never a claim that the map is completable.
use anyhow::{Context, Result, ensure};
mod support;
use carve_db::Sqlite;
use carve_plugins::{Host, Phase, Runner, courses::Source};
use carve_sim::{Mode, Physics, UserCmd, buttons, game::Map};

fn main() -> Result<()> {
    let (mut maps, mut total, mut ready, mut stable) = (0, 0, 0, 0);
    let (mut straight, mut departed, mut missing_local) = (0, 0, 0);
    println!(
        "map,track,stage,ready,x,y,z,yaw,settled,started,teleports,max_speed,branch,departure,turn,jump_tick"
    );
    for path in std::env::args_os().skip(1) {
        let path = std::path::Path::new(&path);
        let name = path
            .file_stem()
            .and_then(|n| n.to_str())
            .context("invalid map name")?;
        let (map, directory) = support::level(path, name)?;
        let cfg = Physics::for_map(name);
        let mut h = Host::new(&map, cfg, Box::new(Sqlite::memory()?), name, directory, 0)?;
        let mut r = h.join(&map, "test", false)?;
        let tracks: Vec<_> = h
            .courses()
            .tracks
            .iter()
            .filter(|c| c.complete)
            .map(|c| (c.track, c.stages))
            .collect();
        for (track, stages) in tracks {
            let last = if stages > 0 && Mode::for_map(name) == Mode::Surf {
                stages + 1
            } else {
                0
            };
            let course = h.courses().track(track).context("track disappeared")?;
            let mut cases = vec![(0, 0)];
            for stage in 1..=last {
                cases.push((stage, 0));
                for branch in 1..=carve_db::MAX_ZONES as u16 {
                    if course.stage_spawn(stage, branch).is_err() {
                        break;
                    }
                    cases.push((stage, branch));
                }
            }
            for (stage, branch) in cases {
                total += 1;
                let command = if branch == 1 {
                    format!("!s{stage}b")
                } else if branch != 0 {
                    format!("!s {stage}.{branch}")
                } else if stage > 0 {
                    format!("!s {stage}")
                } else if track > 0 {
                    format!("!b {track}")
                } else {
                    "!m".to_owned()
                };
                if let Err(err) = h.command(&map, &mut r, &command) {
                    eprintln!("{name} track {track} {command} rejected: {err:#}");
                    println!("{name},{track},{stage},false,,,,,,,,,{branch},false,,");
                    continue;
                }
                let p = r.player;
                let armed = r.phase() == Phase::Ready
                    && r.board().track == track
                    && r.board().stage == stage
                    && p.position
                        == h.courses()
                            .track(track)
                            .context("course")?
                            .stage_spawn(stage, branch)?
                            .position;
                if armed {
                    ready += 1
                } else {
                    eprintln!("{name} track {track} {command} failed to arm");
                }
                for _ in 0..cfg.rate.ticks(2.0) {
                    let cmd = r.player.look();
                    ensure!(
                        !h.step(&map, &mut r, cmd)?.overflow,
                        "{name} trigger overflow"
                    );
                }
                let settled = r.phase() == Phase::Ready && r.player.grounded();
                stable += usize::from(settled);
                let mut started = false;
                let mut teleports = 0;
                let mut speed = 0.0_f32;
                for _ in 0..cfg.rate.ticks(5.) {
                    let cmd = UserCmd {
                        forward: 400.,
                        buttons: buttons::FORWARD,
                        ..r.player.look()
                    };
                    let t = h.step(&map, &mut r, cmd)?;
                    ensure!(!t.overflow, "{name} trigger overflow");
                    started |= r.phase() == Phase::Running;
                    teleports += usize::from(t.teleported);
                    speed = speed.max(r.player.speed());
                }
                straight += usize::from(started);
                let witness = if started {
                    Some((0, 0))
                } else if settled {
                    try_departures(&map, cfg, &mut h, &mut r, &command)?
                } else {
                    None
                };
                departed += usize::from(witness.is_some());
                if witness.is_none() && h.courses().source == Source::Local {
                    missing_local += 1;
                }
                let (turn, jump) = witness.unwrap_or_default();
                let (x, y, z) = (p.position.x, p.position.y, p.position.z);
                println!(
                    "{name},{track},{stage},{armed},{x},{y},{z},{},{settled},{started},{teleports},{speed:.1},{branch},{},{turn},{jump}",
                    p.yaw,
                    witness.is_some()
                );
            }
        }
        maps += 1;
    }
    eprintln!(
        "checked {maps} maps, {ready}/{total} commands armed the requested course, {stable}/{total} still ready and grounded at 2 s"
    );
    eprintln!(
        "{straight} started with straight walking, {departed} with walking or a bounded turn/jump, {missing_local} missing local departures"
    );
    ensure!(missing_local == 0, "could not start a local course");
    ensure!(
        ready == total && maps > 0 && total > 0,
        "timing start coverage"
    );
    Ok(())
}

/// Keep the straight-walk statistic intact. For a pad bordered by resets,
/// also test fresh ten-second starts with one turn and at most one jump. A teleport
/// cannot be used to pass this supplementary check.
fn try_departures(
    map: &Map,
    cfg: Physics,
    h: &mut Host,
    r: &mut Runner,
    command: &str,
) -> Result<Option<(i16, u32)>> {
    for turn in [0, -30, 30, -60, 60, -90, 90, -135, 135, 180] {
        for delay in [0., 0.28, 0.12, 0.6, 1.2] {
            h.command(map, r, command)?;
            for _ in 0..cfg.rate.ticks(2.) {
                let input = r.player.look();
                ensure!(
                    !h.step(map, r, input)?.overflow,
                    "settling trigger overflow"
                );
            }
            if r.phase() != Phase::Ready || !r.player.grounded() {
                continue;
            }
            let yaw = (r.player.yaw + f32::from(turn) + 180.).rem_euclid(360.) - 180.;
            let hop = if delay == 0. {
                0
            } else {
                cfg.rate.ticks(delay)
            };
            let mut used = 0;
            for step in 1..=cfg.rate.ticks(10.) {
                let requested = step == hop;
                let input = UserCmd {
                    yaw,
                    forward: 400.,
                    buttons: buttons::FORWARD | if requested { buttons::JUMP } else { 0 },
                    ..r.player.look()
                };
                let result = h.step(map, r, input)?;
                ensure!(!result.overflow, "departure trigger overflow");
                if result.died || result.teleported || result.block_reset {
                    break;
                }
                if result.movement.jumped {
                    used = step;
                }
                match r.phase() {
                    Phase::Running => return Ok(Some((turn, used))),
                    Phase::Ready => {}
                    _ => break,
                }
            }
        }
    }
    Ok(None)
}
