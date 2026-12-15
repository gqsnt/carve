//! Run all five surf_me sections from the initial spawn. Apart from the
//! alternating air strafes this is an open-loop turn sequence. There are no
//! checkpoints, resets or player-state writes in the drive.
mod route;

use anyhow::{Context, Result, ensure};
use carve_db::ZoneKind;
use carve_plugins::{Host, Phase, Runner};
use carve_sim::{Physics, UserCmd, Vec3, buttons, game::Map};

#[derive(Clone, Copy)]
enum Input {
    Forward,
    Left,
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
            Self::Left => {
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
#[derive(Default)]
pub(super) struct Reference {
    pub departures: [u64; 5],
    pub arrivals: [u64; 5],
}

const DEPART: [usize; 5] = [170, 1663, 4078, 6369, 8360];
const ARRIVE: [usize; 5] = [1530, 3971, 6232, 8255, 11123];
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
    map: &Map,
    mut host: Host,
    mut runner: Runner,
) -> Result<(Runner, Vec<UserCmd>, Reference)> {
    ensure!(host.physics() == Physics::SURF);
    let course = host.courses().track(0).context("no main track")?;
    ensure!(course.complete && course.stages == 4 && course.gates.len() == 4);
    let fourth = course
        .zones
        .iter()
        .find(|z| z.kind == ZoneKind::Stage && z.number == 4)
        .context("missing fourth launch")?
        .bounds
        .max
        .x
        + 16.;
    // The trigger for stage 4 has a fractional model origin.
    ensure!((fourth + 14771.1).abs() < 0.1);
    let planes = [
        (0, -12382.5),
        (1, 2800.),
        (0, -15358.5),
        (0, fourth),
        (0, -12624.),
    ];
    let mut reference = Reference::default();
    let mut commands = Vec::new();
    let mut stage = 0;
    let mut previous = runner.player.yaw;
    let mut speed = 0.0_f32;
    for &(ticks, input, start, delta) in route::TURNS {
        for t in 0..ticks {
            let from = runner.player.position;
            let cmd = input.sample(
                previous,
                runner.player.velocity,
                start + delta * f32::from(t),
                t,
            );
            previous = cmd.yaw;
            ensure!(cmd.valid());
            let m = host.step(map, &mut runner, cmd)?;
            commands.push(cmd);
            let tick = commands.len();
            let to = runner.player.position;
            ensure!(
                !m.overflow && !m.died && !m.block_reset && !m.movement.jumped,
                "unexpected movement at {tick}"
            );
            ensure!(
                m.teleported == (stage < 4 && tick == ARRIVE[stage]),
                "unexpected portal state at {tick}, {to}"
            );
            let expected = if tick < DEPART[0] {
                Phase::Ready
            } else if tick < ARRIVE[4] {
                Phase::Running
            } else {
                Phase::Finished
            };
            ensure!(runner.phase() == expected, "phase at tick {tick}, {to}");
            if DEPART[stage] == tick {
                let (axis, bound) = planes[stage];
                reference.departures[stage] = stamp(tick, from[axis], to[axis], bound)?;
            }
            if m.teleported {
                reference.arrivals[stage] = tick as u64 * NS;
                stage += 1;
            } else if tick == ARRIVE[4] {
                reference.arrivals[4] = stamp(tick, from.x, to.x, -8368.)?;
            }
            speed = speed.max(runner.player.speed());
        }
    }
    ensure!(
        commands.len() == ARRIVE[4]
            && stage == 4
            && reference.departures.into_iter().all(|n| n > 0)
    );
    ensure!(
        runner.readout().elapsed_ns == reference.arrivals[4] - reference.departures[0],
        "course clock"
    );
    println!(
        "{} commands, {stage} portals, peak horizontal {speed:.3} u/s",
        commands.len()
    );
    Ok((runner, commands, reference))
}
