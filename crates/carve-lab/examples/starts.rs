//! Exercise the real plugin commands at every discovered timing start.
//! A forward path is a smoke test, never a claim that the map is completable.
use anyhow::{Context, Result, ensure};
use carve_bsp::Bsp;
use carve_db::Sqlite;
use carve_plugins::{Host, Phase};
use carve_sim::{Mode, Physics, UserCmd, buttons, game::Map};

fn main() -> Result<()> {
    let game = std::env::var_os("CARVE_GAME").map(std::path::PathBuf::from);
    let cvps = std::env::var_os("CARVE_PROPS").map(std::path::PathBuf::from);
    ensure!(
        game.is_none() || cvps.is_none(),
        "choose either CARVE_GAME for import or CARVE_PROPS for saved hulls"
    );
    let (mut maps, mut total, mut ready, mut stable) = (0, 0, 0, 0);
    println!("map,track,stage,ready,x,y,z,yaw,settled,started,teleports,max_speed,branch");
    for path in std::env::args_os().skip(1) {
        let path = std::path::Path::new(&path);
        let name = path
            .file_stem()
            .and_then(|n| n.to_str())
            .context("invalid map name")?;
        let mut file = Bsp::open(path)?;
        let hulls = if let Some(dir) = &cvps {
            let path = dir.join(format!("{name}.cvp"));
            if path.try_exists()? {
                carve_bsp::collision::read_hulls(file.header(), std::fs::File::open(path)?)?
            } else {
                vec![]
            }
        } else if let Some(dir) = &game {
            let props = file.static_props()?;
            if props.props.iter().any(|p| p.solid != 0) {
                let mut assets = carve_assets::Assets::default();
                if let Err(e) = assets.mount_bsp(path) {
                    eprintln!("{name} pakfile unavailable: {e:#}");
                }
                assets.mount_game(dir)?;
                let (hulls, stats) = carve_assets::import_props(&mut assets, &props)?;
                eprintln!("{name} {stats:?}");
                hulls
            } else {
                vec![]
            }
        } else {
            vec![]
        };
        let map = Map::compile(file.level_with_props(hulls)?)?;
        let cfg = Physics::for_map(name);
        let mut h = Host::new(
            &map,
            cfg,
            Box::new(Sqlite::memory()?),
            name,
            file.header().directory_id(),
            0,
        )?;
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
                    println!("{name},{track},{stage},false,,,,,,,,,{branch}");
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
                let (x, y, z) = (p.position.x, p.position.y, p.position.z);
                println!(
                    "{name},{track},{stage},{armed},{x},{y},{z},{},{settled},{started},{teleports},{speed:.1},{branch}",
                    p.yaw
                );
            }
        }
        maps += 1;
    }
    eprintln!(
        "checked {maps} maps, {ready}/{total} commands armed the requested course, {stable}/{total} still ready and grounded at 2 s"
    );
    ensure!(
        ready == total && maps > 0 && total > 0,
        "timing start coverage"
    );
    Ok(())
}
