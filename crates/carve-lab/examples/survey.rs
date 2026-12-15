use anyhow::{Context, Result};
use carve_bsp::{Bsp, Vec3, collision::PLAYER_SOLID};
use carve_sim::Body;
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut file = Bsp::open(args.next().context("survey <map> [x y z]...")?)?;
    println!(
        "revision {} id {:08x}",
        file.header().revision,
        file.header().directory_id()
    );
    let level = file.level()?;
    let args = args
        .map(|v| v.parse::<f32>())
        .collect::<Result<Vec<_>, _>>()?;
    let (points, tail) = args.as_chunks::<3>();
    anyhow::ensure!(tail.is_empty(), "need triples");
    for p in points {
        let start = Vec3::from_array(*p);
        let hit = level.collision.trace(
            start,
            start - Vec3::Z * 2048.,
            Body::Standard.hull(false),
            PLAYER_SOLID,
        );
        print!(
            "{start} hits {} {}",
            hit.end,
            if hit.start_solid {
                "inside"
            } else if hit.fraction == 1. {
                "void"
            } else {
                "ground"
            }
        );
        level
            .collision
            .contacts(start, hit.end, Body::Standard.hull(false), |h| {
                print!(" {:?}", h.entity)
            });
        println!();
    }
    Ok(())
}
