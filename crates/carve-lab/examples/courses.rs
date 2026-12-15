use anyhow::{Context, Result, ensure};
use carve_bsp::Bsp;
use carve_plugins::courses::Courses;
use carve_sim::{
    Body, PLAYER_SOLID, Physics, TraceWorld, Vec3,
    game::{Map, MapState},
};

fn main() -> Result<()> {
    let mut count = 0;
    for path in std::env::args_os().skip(1) {
        let path = std::path::Path::new(&path);
        let name = path
            .file_stem()
            .and_then(|n| n.to_str())
            .context("invalid map name")?;
        let mut file = Bsp::open(path)?;
        let map = Map::compile(file.level()?)?;
        let id = file.header().directory_id();
        for body in [Body::Standard, Body::Css] {
            let cfg = Physics {
                body,
                ..Physics::for_map(name)
            };
            let courses = Courses::discover(&map, cfg, name, id, 0, vec![])?;
            for course in &courses.tracks {
                let io = MapState::default();
                let p = course.spawn.position;
                let hull = cfg.body.hull(false);
                let floor = map
                    .world(&io)
                    .trace(p, p - Vec3::Z * 512., hull, PLAYER_SOLID);
                ensure!(!floor.start_solid, "{name} blocked course {}", course.track);
                println!(
                    "{name},{body:?},{:?},{},{},{},{},{},{},{},{},{},{}",
                    courses.source,
                    course.track,
                    course.complete,
                    course.zones.len(),
                    course.stages,
                    course.starting(p, hull),
                    p.x,
                    p.y,
                    p.z,
                    course.spawn.yaw,
                    floor.end.z
                );
            }
        }
        count += 1;
    }
    eprintln!("checked {count} maps");
    Ok(())
}
