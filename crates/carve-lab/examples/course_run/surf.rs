//! End-to-end surf fixtures from initial spawn using movement commands.
//! No saved locations, resets or player-state writes.
mod route;
mod santorini;

use anyhow::{Context, Result, ensure};

use carve_plugins::{Host, Phase, Runner};
use carve_sim::{Physics, UserCmd, Vec3, buttons, game::Map};

#[derive(Clone, Copy)]
enum Input {
    Forward,
    Left,
    Follow,
    Right,
    Back,
    Coast,
    Alternate,
    DuckAlternate,
    DuckRight,
    DuckBack,
}

impl Input {
    fn sample(self, previous: f32, velocity: Vec3, yaw: f32, tick: u16) -> UserCmd {
        let mut cmd = UserCmd::look(0., yaw);
        let duck = matches!(self, Self::DuckAlternate | Self::DuckRight | Self::DuckBack);
        match self {
            Self::Forward | Self::Alternate | Self::DuckAlternate => {
                if !matches!(self, Self::Forward) {
                    let side = if tick.is_multiple_of(2) { 90. } else { -90. };
                    cmd.yaw += velocity.y.atan2(velocity.x).to_degrees() + side;
                }
                cmd.forward = 400.;
                cmd.buttons = buttons::FORWARD;
            }
            Self::Right | Self::DuckRight => {
                cmd.side = 400.;
                cmd.buttons = buttons::RIGHT;
            }
            Self::Left | Self::Follow => {
                if matches!(self, Self::Follow) {
                    cmd.yaw += velocity.y.atan2(velocity.x).to_degrees();
                }
                cmd.side = -400.;
                cmd.buttons = buttons::LEFT;
            }
            Self::Back | Self::DuckBack => {
                cmd.forward = -400.;
                cmd.buttons = buttons::BACK;
            }
            Self::Coast => cmd.yaw = previous,
        }
        if duck {
            cmd.buttons |= buttons::DUCK;
        }
        cmd
    }
}

// Independently time this known line from crossings of the individual
// launch planes. An arrival portal transfers on the last instant of its
// tick. The main clock continues while each successive start is occupied.
pub(super) struct Reference {
    pub sections: Vec<(u64, u64)>,
    pub start: (usize, f32),
    pub end: (usize, f32),
}

pub(super) struct Route {
    // Departure tick, axis and boundary of the swept hull, arrival tick.
    sections: &'static [(usize, usize, f32, usize)],
    finish: (usize, f32),
    jumps: &'static [usize],
    turns: &'static [(u16, Input, f32, f32)],
}

pub(super) const ME: Route = Route {
    sections: &[
        (170, 0, -12382.5, 1530),
        (1663, 1, 2800., 3971),
        (4078, 0, -15358.5, 6232),
        (6369, 0, -14771.1, 8255),
        (8360, 0, -12624., 11123),
    ],
    finish: (0, -8368.),
    jumps: &[],
    turns: route::TURNS,
};
pub(super) const SANTORINI: Route = santorini::LINE;

const NS: u64 = 15_000_000;

fn stamp(tick: usize, from: f32, to: f32, plane: f32) -> Result<u64> {
    let fraction = (plane - from) / (to - from);
    ensure!(
        (0.0..=1.0).contains(&fraction),
        "missed {plane} at tick {tick}, {from} -> {to}"
    );
    Ok((tick as u64 - 1) * NS + (f64::from(fraction) * NS as f64).round() as u64)
}

pub(super) fn complete(
    line: &Route,
    map: &Map,
    mut host: Host,
    mut runner: Runner,
) -> Result<(Runner, Vec<UserCmd>, Reference)> {
    ensure!(host.physics() == Physics::SURF);
    let course = host.courses().track(0).context("no main track")?;
    let n = line.sections.len();
    let last = n - 1;
    let end = line.sections[last].3;
    ensure!(course.complete && usize::from(course.stages) == last && course.gates.len() == last);
    let mut reference = Reference {
        sections: vec![(0, 0); n],
        start: (line.sections[0].1, line.sections[0].2),
        end: line.finish,
    };
    let mut commands = Vec::with_capacity(end);
    let mut stage = 0;
    let mut previous = runner.player.yaw;
    let mut speed = 0.0_f32;
    for &(ticks, input, start, delta) in line.turns {
        for t in 0..ticks {
            let from = runner.player.position;
            let tick = commands.len() + 1;
            let jump = line.jumps.binary_search(&tick).is_ok();
            let mut cmd = input.sample(
                previous,
                runner.player.velocity,
                start + delta * f32::from(t),
                t,
            );
            if jump {
                cmd.buttons |= buttons::JUMP;
            }
            previous = cmd.yaw;
            ensure!(cmd.valid());
            let m = host.step(map, &mut runner, cmd)?;
            commands.push(cmd);
            let to = runner.player.position;
            ensure!(
                !m.overflow && !m.died && !m.block_reset && m.movement.jumped == jump,
                "unexpected movement at {tick}"
            );
            let (depart, axis, bound, arrive) = line.sections[stage];
            ensure!(
                m.teleported == (stage < last && tick == arrive),
                "unexpected portal state at {tick}, {to}"
            );
            let expected = if tick < line.sections[0].0 {
                Phase::Ready
            } else if tick < end {
                Phase::Running
            } else {
                Phase::Finished
            };
            ensure!(runner.phase() == expected, "phase at tick {tick}, {to}");
            if depart == tick {
                reference.sections[stage].0 = stamp(tick, from[axis], to[axis], bound)?;
            }
            if m.teleported {
                reference.sections[stage].1 = tick as u64 * NS;
                stage += 1;
            } else if tick == end {
                let (axis, bound) = line.finish;
                reference.sections[last].1 = stamp(tick, from[axis], to[axis], bound)?;
            }
            speed = speed.max(runner.player.speed());
        }
    }
    ensure!(
        commands.len() == end
            && stage == last
            && reference.sections.iter().all(|&(a, b)| b > a && a > 0)
    );
    ensure!(
        runner.readout().elapsed_ns == reference.sections[last].1 - reference.sections[0].0,
        "course clock"
    );
    println!(
        "{} commands, {stage} portals, {} jumps, peak horizontal {speed:.3} u/s",
        commands.len(),
        line.jumps.len()
    );
    Ok((runner, commands, reference))
}
