//! Exercise the full linear route at 100 Hz with movement inputs only.
//! Read the current player to choose the next command. No restarts, saved
//! locations or direct state changes, even when the route misses a landing.
mod lego;
mod octagon;

use super::pilot::{input, steer};
use anyhow::{Context, Result, ensure};
use carve_plugins::{Host, Phase, Runner};
use carve_sim::{MoveMode, Physics, Player, UserCmd, Vec3, buttons, game::Map};

pub(super) struct Route {
    line: &'static [Leg],
    pub start: (usize, f32),
    pub end: (usize, f32),
    first: usize,
    last: usize,
    positive_start: bool,
    elapsed_ns: u64,
    // Number of jumps, ladder ticks and dispatched outputs.
    counts: (u32, u32, u32),
}

// Player origin at the outer edge of the start box and entry to the
// goal, accounting for the 16-unit hull extent on each horizontal axis.
pub(super) const LEGO: Route = Route {
    line: lego::LINE,
    start: (0, 3792.),
    end: (1, -8448.),
    first: 131,
    last: 59_817,
    positive_start: false,
    elapsed_ns: 596_854_649_850,
    counts: (630, 132, 3080),
};
pub(super) const OCTAGON: Route = Route {
    line: octagon::LINE,
    start: (1, -176.),
    end: (1, 7648.),
    first: 143,
    last: 7207,
    positive_start: true,
    elapsed_ns: 70_641_988_296,
    counts: (98, 0, 0),
};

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

// Independently intersect the two specific hull planes.
fn stamp(
    tick: usize,
    from: Vec3,
    to: Vec3,
    (axis, plane): (usize, f32),
    positive: bool,
) -> Result<u64> {
    let (from, to) = (from[axis], to[axis]);
    ensure!(
        if positive {
            from < plane && to >= plane
        } else {
            from > plane && to <= plane
        },
        "missed plane at {tick}: {from} -> {to}"
    );
    let f = (from - plane) / (from - to);
    Ok((tick as u64 - 1) * NS + (f64::from(f) * NS as f64).round() as u64)
}

pub(super) fn complete(
    route: &Route,
    map: &Map,
    mut host: Host,
    mut runner: Runner,
) -> Result<(Runner, Vec<UserCmd>, u64)> {
    ensure!(host.physics() == crate::fixture(Physics::BHOP));
    let course = host.courses().track(0).context("no main track")?;
    ensure!(course.complete && course.stages == 0 && course.gates.is_empty());
    let mut commands = Vec::with_capacity(route.last);
    let mut start = 0;
    let mut jumps = 0;
    let mut ladder = 0;
    let mut actions = 0;
    let mut peak = 0_f32;
    for (i, &leg) in route.line.iter().enumerate() {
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
                t if (route.first..route.last).contains(&t) => Phase::Running,
                t if t == route.last => Phase::Finished,
                _ => Phase::Ready,
            };
            ensure!(
                runner.phase() == expected,
                "phase {:?} on leg {i} at {tick}",
                runner.phase()
            );
            if tick == route.first {
                start = stamp(
                    tick,
                    before.position,
                    player.position,
                    route.start,
                    route.positive_start,
                )?;
            }
            if tick == route.last {
                ensure!(i + 1 == route.line.len() && !player.grounded());
                ensure!(
                    (jumps, ladder, actions) == route.counts,
                    "unexpected movement counts"
                );
                let elapsed =
                    stamp(tick, before.position, player.position, route.end, false)? - start;
                ensure!(
                    runner.readout().elapsed_ns == elapsed && elapsed == route.elapsed_ns,
                    "linear clock"
                );
                println!(
                    "{tick} commands, {jumps} jumps, {ladder} ladder ticks, {actions} actions, peak {peak:.3} u/s"
                );
                println!(
                    "start {} finish {}, independent clock {elapsed} ns",
                    route.first, route.last
                );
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
