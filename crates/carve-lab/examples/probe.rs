use carve_bsp::{Bsp, Vec3, collision::PLAYER_SOLID};
use carve_sim::Body;
fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        anyhow::bail!("probe path [x y z]...")
    };
    let level = Bsp::open(path)?.level()?;
    let c = &level.collision;
    let args = args
        .map(|v| v.parse::<f32>())
        .collect::<Result<Vec<_>, _>>()?;
    let (points, tail) = args.as_chunks::<3>();
    anyhow::ensure!(
        !points.is_empty() && tail.is_empty(),
        "expected x y z triples"
    );
    let hull = Body::Css.hull(false);
    for p in points {
        let p = Vec3::from_slice(p);
        let mut skip = vec![];
        println!("PROBE {p}");
        c.contacts(p + Vec3::Z, p - Vec3::Z, hull, |hit| {
            if let Some(e) = level.entities.get(hit.entity) {
                println!("contact {hit:?} {:?}", e.pairs().collect::<Vec<_>>())
            }
        });
        for _ in 0..4 {
            let tr = c.trace_if(
                p + Vec3::Z * 10.,
                p - Vec3::Z * 5.,
                hull,
                PLAYER_SOLID,
                |id| !skip.contains(&id),
            );
            if !tr.hit() {
                break;
            }
            if let Some(e) = level.entities.get(tr.entity) {
                println!("floor {tr:?} {}", e.class());
                if e.id != 0 {
                    println!(
                        "{:?} {:?}",
                        e.pairs().collect::<Vec<_>>(),
                        e.model().and_then(|i| level.models.get(i))
                    );
                }
            }
            skip.push(tr.entity)
        }
        println!(
            "down {:?}",
            c.trace(p, p - Vec3::Z * 2., hull, PLAYER_SOLID)
        );
        println!("at {:?}", c.trace(p, p, hull, PLAYER_SOLID));
    }
    Ok(())
}
