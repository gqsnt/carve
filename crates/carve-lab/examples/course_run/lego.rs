//! Exercise the full linear route at 100 Hz with movement inputs only.
//! Read the current player to choose the next command. No restarts, saved
//! locations or direct state changes, even when the route misses a landing.
mod route;

use super::pilot::{input, steer};
use anyhow::{Context, Result, ensure};
use carve_plugins::{Host, Phase, Runner};
use carve_sim::{MoveMode, Physics, Player, UserCmd, Vec3, buttons, game::Map};

const START: usize = 131;
const END: usize = 59_817;
const NS: u64 = 10_000_000;

#[derive(Clone, Copy, Debug)]
enum Leg {
    Wait(u16),
    Forward(u16, i16),
    Run(i16, i16),
    Approach(i16, i16, u16),
    Aim(i16, i16, u16),
    Bend(i16, i16, u16),
    Hop(i16, i16, i16),
    Drop(i16, i16, i16),
    Duck(i16, i16, i16),
}

impl Leg {
    fn ticks(self) -> u16 {
        match self {
            Self::Forward(n, _) | Self::Wait(n) | Self::Bend(_, _, n) | Self::Aim(_, _, n) => n,
            Self::Run(..) | Self::Approach(..) => 600,
            _ => 450,
        }
    }

    fn destination(self) -> Vec3 {
        let (x, y, z) = match self {
            Self::Run(x, y)
            | Self::Approach(x, y, _)
            | Self::Aim(x, y, _)
            | Self::Bend(x, y, _) => (x, y, 0),
            Self::Hop(x, y, z) | Self::Drop(x, y, z) | Self::Duck(x, y, z) => (x, y, z),
            _ => (0, 0, 0),
        };
        Vec3::new(x.into(), y.into(), z.into())
    }

    fn complete(self, player: Player, landed: bool, ticks: u16) -> bool {
        let near = |threshold: f32| {
            player.grounded()
                && (self.destination() - player.position).with_z(0.).length() < threshold
        };
        match self {
            Self::Run(..) => near(10.),
            Self::Approach(_, _, threshold) => near(threshold.into()),
            Self::Hop(..) | Self::Drop(..) | Self::Duck(..) => landed,
            _ => ticks == self.ticks(),
        }
    }

    fn sample(self, player: Player, tick: u16) -> UserCmd {
        let delta = self.destination() - player.position;
        let horizontal = delta.with_z(0.);
        let v = player.velocity.with_z(0.);
        match self {
            Self::Wait(_) => return UserCmd::look(0., player.yaw),
            Self::Forward(_, yaw) => {
                return UserCmd {
                    forward: 400.,
                    buttons: buttons::FORWARD,
                    ..UserCmd::look(0., yaw.into())
                };
            }
            Self::Run(..) | Self::Approach(..) | Self::Aim(..) => {
                return input(horizontal - v * 0.02, false);
            }
            _ => {}
        }
        let jump = !matches!(self, Self::Drop(..));
        let duration = if let Self::Bend(_, _, count) = self {
            f32::from(count - tick) * 0.01
        } else {
            // Recompute the descending root every tick. Impulses from the
            // map and changes to per-player gravity alter the flight time.
            let vz = if jump && tick == 0 && player.grounded() {
                Physics::BHOP.jump_impulse - 4.
            } else {
                player.velocity.z
            };
            let g = 800.
                * if player.gravity == 0. {
                    1.
                } else {
                    player.gravity
                };
            let seconds = (vz + (vz * vz - 2. * g * (delta.z + 2.)).max(0.).sqrt()) / g;
            (seconds * 100.).ceil().max(1.) * 0.01
        };
        let direction = if duration <= 0.075 && horizontal.length() < 27. {
            Vec3::ZERO
        } else if !jump && player.grounded() {
            horizontal
        } else {
            steer(v, horizontal / duration)
        };
        let mut cmd = input(direction, jump);
        if matches!(self, Self::Duck(..)) {
            cmd.buttons |= buttons::DUCK;
        }
        cmd
    }
}

// Independently intersect the two specific hull planes. The first is
// the west side of the start slab and the second is the north side of
// the goal. The timer must stop on entry, before the final landing.
fn stamp(tick: usize, from: f32, to: f32, plane: f32) -> Result<u64> {
    ensure!(
        from > plane && to <= plane,
        "missed plane at {tick}: {from} -> {to}"
    );
    let f = (from - plane) / (from - to);
    Ok((tick as u64 - 1) * NS + (f64::from(f) * NS as f64).round() as u64)
}

pub(super) fn complete(
    map: &Map,
    mut host: Host,
    mut runner: Runner,
) -> Result<(Runner, Vec<UserCmd>, u64)> {
    ensure!(host.physics() == Physics::BHOP);
    let course = host.courses().track(0).context("no main track")?;
    ensure!(course.complete && course.stages == 0 && course.gates.is_empty());
    let mut commands = Vec::with_capacity(END);
    let mut start = 0;
    let mut jumps = 0;
    let mut ladder = 0;
    let mut actions = 0;
    let mut peak = 0_f32;
    for (i, &leg) in route::LINE.iter().enumerate() {
        for t in 0..leg.ticks() {
            let before = runner.player;
            let tick = commands.len() + 1;
            let cmd = leg.sample(before, t);
            ensure!(cmd.valid());
            let m = host.step(map, &mut runner, cmd)?;
            commands.push(cmd);
            let player = runner.player;
            ensure!(
                !m.overflow
                    && !m.died
                    && !m.block_reset
                    && !m.teleported
                    && player.mode != MoveMode::Noclip,
                "reset or invalid movement on leg {i} {leg:?} at tick {tick}, from {}",
                before.position
            );
            jumps += u32::from(m.movement.jumped);
            ladder += u32::from(player.mode == MoveMode::Ladder);
            actions += u32::from(m.fired);
            peak = peak.max(player.velocity.truncate().length());
            let expected = match tick {
                START..END => Phase::Running,
                END => Phase::Finished,
                _ => Phase::Ready,
            };
            ensure!(
                runner.phase() == expected,
                "phase {:?} on leg {i} at {tick}",
                runner.phase()
            );
            if tick == START {
                start = stamp(tick, before.position.x, player.position.x, 3792.)?;
            }
            if tick == END {
                ensure!(i + 1 == route::LINE.len() && !player.grounded() && ladder > 0);
                let elapsed = stamp(tick, before.position.y, player.position.y, -8448.)? - start;
                ensure!(runner.readout().elapsed_ns == elapsed, "linear clock");
                println!(
                    "{tick} commands, {jumps} jumps, {ladder} ladder ticks, {actions} actions, peak {peak:.3} u/s"
                );
                println!("start {START} finish {END}, independent clock {elapsed} ns");
                return Ok((runner, commands, elapsed));
            }
            if leg.complete(player, m.movement.landed, t + 1) {
                break;
            }
            ensure!(
                t + 1 < leg.ticks(),
                "timeout on leg {i} {leg:?} at tick {tick}"
            );
        }
    }
    anyhow::bail!("route ended before finish")
}
