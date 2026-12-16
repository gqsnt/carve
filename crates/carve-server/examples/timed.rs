//! Exercise the real 90/100 ms delayed AddOutput pair on the first lego2 block.
//! No position or server state edits. Every player uses only movement inputs.
use anyhow::{Context, Result, ensure};
use carve_db::Sqlite;
use carve_net::{Input, TickInput};
use carve_server::DEFAULT_CAPACITY;
use carve_server::{Arena, Server};
use carve_sim::{Physics, Player, UserCmd, Vec3, buttons, game::Phase};
use std::path::Path;

const CONTACT: u32 = 171;
const TICKS: u32 = 10_000;
const CENTER: Vec3 = Vec3::new(3680., -10000., 64.);
const START: Vec3 = Vec3::new(3920., -9936., 160.);

#[derive(Default, Debug)]
struct Hops {
    dwell: u32,
    jumps: u32,
    resets: u32,
    marked: u32,
    cleared: u32,
}

// Alternate the policies by slot so a leaked mark or a shared enabled flag
// would affect a different kind of player on the very next movement.
fn pilot(tick: u32, kind: usize, h: &mut Hops, p: &Player) -> UserCmd {
    let mut cmd = UserCmd::look(0., 195.);
    match tick {
        57..=167 => {
            cmd.forward = 400.;
            if tick >= 98 && p.grounded() {
                cmd.buttons |= buttons::JUMP;
            }
        }
        168 => cmd.forward = -400.,
        172.. if kind != 3 => {
            h.dwell = if p.grounded() { h.dwell + 1 } else { 0 };
            if kind == 0 || h.dwell == 3 * kind as u32 {
                cmd.buttons |= buttons::JUMP;
            }
            if !p.grounded() {
                cmd.forward = if p.position.x >= CENTER.x {
                    400.
                } else {
                    -400.
                };
            }
        }
        _ => {}
    }
    if cmd.forward > 0. {
        cmd.buttons |= buttons::FORWARD;
    }
    if cmd.forward < 0. {
        cmd.buttons |= buttons::BACK;
    }
    cmd
}

fn play(server: &mut Server) -> Result<[Hops; DEFAULT_CAPACITY]> {
    let mut hops: [_; DEFAULT_CAPACITY] = std::array::from_fn(|_| Hops::default());
    let mut contacts = [0_u16; DEFAULT_CAPACITY];
    let mut previous_z = [0.; DEFAULT_CAPACITY];
    let mut batch = [None; DEFAULT_CAPACITY];
    for tick in 1..=TICKS {
        for (i, slot) in batch.iter_mut().enumerate() {
            let r = &server.session(i).context("lost runner")?.runner;
            previous_z[i] = r.player.position.z;
            let cmd = pilot(tick, i % 4, &mut hops[i], &r.player);
            *slot = Some(TickInput {
                tick,
                input: Input {
                    view_epoch: r.view_epoch,
                    cmd,
                },
                line: None,
                missing: false,
            });
        }
        let stats = server.tick(&batch);
        ensure!(
            stats.players as usize == DEFAULT_CAPACITY
                && stats.gaps + stats.errors + stats.overflows == 0,
            "tick {tick}: {stats:?}"
        );
        for (i, h) in hops.iter_mut().enumerate() {
            let s = server.session(i).context("lost runner")?;
            let r = &s.runner;
            let pos = r.player.position;
            let name = r.io.targetname(&server.arena.map);
            let linger = i % 4 == 3;
            ensure!(!s.last.died && !s.last.block_reset);
            ensure!(
                s.last.teleported == (linger && tick == CONTACT + 9),
                "slot {i} tick {tick}: {pos} {name:?} {h:?}"
            );
            if tick == CONTACT {
                ensure!(
                    r.player.grounded() && pos.distance(CENTER) < 2.2 && r.io.pending() >= 2,
                    "{pos} pending {}",
                    r.io.pending()
                );
            }
            if tick < CONTACT {
                continue;
            }
            if s.last.teleported {
                ensure!(pos == START && r.phase() == Phase::Ready);
                h.resets += 1;
            } else if !linger || tick < CONTACT + 9 {
                ensure!(
                    pos.truncate().distance(CENTER.truncate()) < 2. && r.phase() == Phase::Running,
                    "slot {i} tick {tick}: {pos} {:?}",
                    r.phase()
                );
                h.jumps += u32::from(s.last.movement.jumped);
            }
            if !linger {
                // Both feet stay over brush 1719. Hammer 717675 extends
                // to z=68. Each swept contact issues TWO actions. At tick
                // +10 a new +9 action wins over the previous clear.
                let touches = pos.z.min(previous_z[i]) <= 68.;
                contacts[i] = contacts[i] << 1 | u16::from(touches);
                let mark = contacts[i] & (1 << 9) != 0;
                let clear = contacts[i] & (1 << 10) != 0;
                ensure!(
                    s.last.fired == u16::from(mark) + u16::from(clear),
                    "slot {i} tick {tick}: fired={}, {mark} {clear}, {pos}",
                    s.last.fired
                );
                if mark {
                    h.marked += u32::from(!clear);
                    ensure!(name == "activator", "slot {i} tick {tick}: {name:?}");
                } else if h.marked > 0 {
                    h.cleared += u32::from(clear);
                    ensure!(name == "default", "slot {i} tick {tick}: {name:?}");
                }
            }
        }
    }
    Ok(hops)
}

fn main() -> Result<()> {
    let path = std::env::args_os()
        .nth(1)
        .context("expected bhop_lego2.bsp")?;
    let arena = Arena::open(Path::new(&path), None)?;
    ensure!(
        arena.identity.directory == 0xa5caf7be,
        "unknown bhop_lego2 revision"
    );
    let mut server = Server::new(arena, Physics::BHOP, Box::new(Sqlite::memory()?))?;
    for i in 0..DEFAULT_CAPACITY {
        ensure!(server.join(&format!("runner-{i}"), false)? == i);
    }
    let mut result = None;
    let alloc = allocation_counter::measure(|| result = Some(play(&mut server)));
    let hops = result.context("no result")??;
    println!(
        "bhop_lego2 100 Hz {DEFAULT_CAPACITY} players {TICKS} ticks, allocations={} bytes={}",
        alloc.count_total, alloc.bytes_total
    );
    for (sample, label) in hops.iter().zip(["held", "3 ticks", "6 ticks", "linger"]) {
        println!("{label} x{} {sample:?}", DEFAULT_CAPACITY / 4);
    }
    for (i, h) in hops.iter().enumerate() {
        if i % 4 == 3 {
            ensure!(h.resets == 1 && h.jumps == 0);
        } else {
            ensure!(
                h.resets == 0
                    && h.jumps == [132, 130, 125][i % 4]
                    && h.marked == h.jumps
                    && h.cleared == h.jumps
            );
        }
    }
    ensure!(alloc.count_total == 0);
    Ok(())
}
