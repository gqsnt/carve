use anyhow::{Context, Result};
use carve_bsp::{Bsp, collision::*};
use carve_lab::demo::Demo;
use carve_sim::*;
struct DebugWorld(Collision);
impl TraceWorld for DebugWorld {
    fn trace(&self, a: Vec3, b: Vec3, h: Bounds, m: u32) -> Trace {
        let tr = self.0.trace(a, b, h, m);
        if m == PLAYER_SOLID && a != b && (b.z - a.z + 2.).abs() > 0.0001 && h.min.x == -16. {
            println!(
                "  {a} -> {b} f={} hit={} n={} ss={}",
                tr.fraction, tr.end, tr.normal, tr.start_solid
            );
        }
        tr
    }
    fn contents(&self, p: Vec3, m: u32) -> u32 {
        self.0.point_contents(p, m)
    }
}
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let path = args.next().context("step maps demo ack ...")?;
    let demo = Demo::open(args.next().context("demo")?)?;
    let world = DebugWorld(
        Bsp::open(std::path::Path::new(&path).join(format!("{}.bsp", demo.map)))?
            .level()?
            .collision,
    );
    let cfg = Physics::for_map(&demo.map).css();
    for a in args {
        let n = a.parse::<u32>()?;
        let state = |i| {
            demo.packets
                .iter()
                .find(|p| p.outgoing == i)
                .and_then(|p| p.player)
                .context("missing state")
        };
        let s = state(n.checked_sub(1).context("zero ack")?)?;
        let next = state(n)?;
        let cmd = demo
            .commands
            .iter()
            .find(|c| c.number == n)
            .context("missing command")?
            .input;
        let mut p = Player {
            position: s.origin,
            velocity: s.velocity,
            surface_friction: if s.flags & 1 == 0
                && (0.0..140.).contains(&(s.velocity.z + cfg.gravity * cfg.rate.dt() * 0.5))
            {
                0.25
            } else {
                1.
            },
            ducked: s.ducked,
            ducking: s.ducking,
            old_buttons: if s.ducked { buttons::DUCK } else { 0 },
            ground: (s.flags & 1 != 0).then_some(0),
            ..Player::default()
        };
        println!("{n} {} v={} cmd={cmd:?}", p.position, p.velocity);
        let r = move_player(&world, &cfg, &mut p, cmd);
        println!(
            "got {} v={} retries={} error={} dv={}",
            p.position,
            p.velocity,
            r.ramp_retries,
            p.position - next.origin,
            p.velocity - next.velocity
        );
    }
    Ok(())
}
