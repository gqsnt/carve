//! Replay diagnostics anchored to the command acknowledgment, independent
//! of the renderer and of counterfactual intermediate states between packets.
use crate::demo::{Command, Demo, FixedView, NetworkPlayer};
use anyhow::{Context, Result, ensure};
use carve_bsp::{Bsp, Vec3, collision::PLAYER_SOLID};
use carve_sim::{
    MoveMode, Physics, Player, TickRate, TraceWorld,
    game::{Map, MapState},
};
use std::collections::VecDeque;
use std::io::Write;
use std::path::Path;

#[derive(Default)]
struct Errors {
    position: Vec<f32>,
    velocity: Vec<f32>,
}

fn quantile(sorted: &[f32], p: usize) -> f32 {
    sorted[(sorted.len() * p).div_ceil(100).saturating_sub(1)]
}

impl Errors {
    fn record(&mut self, actual: &Player, target: NetworkPlayer) -> Result<(f32, f32)> {
        let p = actual.position.distance(target.origin);
        let v = actual.velocity.distance(target.velocity);
        ensure!(p.is_finite() && v.is_finite(), "non-finite error");
        self.position.push(p);
        self.velocity.push(v);
        Ok((p, v))
    }
    fn display(&mut self, name: &str, gates: Option<(f32, f32)>) -> bool {
        if self.position.is_empty() {
            println!("{name}: n=0");
            return gates.is_none();
        }
        self.position.sort_unstable_by(f32::total_cmp);
        self.velocity.sort_unstable_by(f32::total_cmp);
        let mut pass = true;
        print!("{name} n={} ", self.position.len());
        for (key, samples) in [("pos", &self.position), ("vel", &self.velocity)] {
            print!("{key}=");
            for p in [50, 95, 99, 100] {
                print!("{:.6} ", quantile(samples, p));
            }
        }
        if let Some((p, v)) = gates {
            pass = quantile(&self.position, 99) <= p && quantile(&self.velocity, 99) <= v;
            print!("gate={}", if pass { "PASS" } else { "FAIL" });
        }
        println!();
        pass
    }
}

#[derive(Clone, Copy)]
struct Sample {
    tick: i32,
    ack: u32,
    state: NetworkPlayer,
    fixed: Option<FixedView>,
}

impl Sample {
    // A server view reset overrides the stale angles of commands
    // already sent before the client saw the packet. Only use an override
    // that was known at the START of this observation or rollout.
    fn apply_view(self, c: &Command) -> carve_sim::UserCmd {
        let mut cmd = c.input;
        if let Some(view) = self.fixed.filter(|v| !v.relative && c.number <= v.through) {
            cmd.pitch = view.angles.x.clamp(-90., 90.);
            cmd.yaw = view.angles.y;
        }
        cmd
    }

    fn active(self) -> bool {
        self.state.life_state == 0 && matches!(self.state.move_type, 2 | 9)
    }

    fn player(self, cmd: Option<&Command>, cfg: &Physics) -> Player {
        let s = self.state;
        let look = cmd.map(|c| c.input).unwrap_or_default();
        let vz = s.velocity.z + cfg.gravity * s.gravity * cfg.rate.dt() * 0.5;
        let ground = (s.flags & 1 != 0).then_some(s.ground & 2047);
        Player {
            position: s.origin,
            velocity: s.velocity,
            base_velocity: s.base_velocity,
            ground,
            pitch: look.pitch,
            yaw: look.yaw,
            old_buttons: look.buttons,
            mode: if s.move_type == 9 {
                MoveMode::Ladder
            } else {
                MoveMode::Walk
            },
            gravity: s.gravity,
            surface_friction: if ground.is_none() && vz > 0. && vz <= 140. {
                0.25
            } else {
                1.
            },
            ducked: s.ducked,
            ducking: s.ducking,
            duck_ms: s.duck_ms,
            eye_height: s.eye_height,
            water_level: s.water_level,
            ..Player::default()
        }
    }

    /// This segmentation is computed solely from observations, before
    /// simulation. It keeps teleports visible in the inclusive distribution.
    fn discontinuity(self, prev: Self, dt: f32) -> bool {
        let limit = self
            .state
            .velocity
            .length()
            .max(prev.state.velocity.length())
            * dt
            + 64.;
        self.state.origin.distance(prev.state.origin) > limit
    }
}

struct Playback<'a> {
    commands: &'a [Command],
    cfg: Physics,
    level: Map,
}

struct Seed {
    sample: Sample,
    io: MapState,
    events: usize,
}

impl Playback<'_> {
    /// Second pass for an explicitly selected rollout. Has no effect on scoring.
    fn diagnose(&self, seed: Seed, observations: &VecDeque<Seed>) -> Result<()> {
        let start = seed.sample;
        let mut io = seed.io;
        let mut p = self.observed(start, &io);
        let mut n = start.ack;
        for measured in observations {
            let sample = measured.sample;
            while n < sample.ack {
                n += 1;
                let cmd = start.apply_view(self.command(n).context("missing diagnostic command")?);
                let step = self.level.step(&self.cfg, &mut p, &mut io, cmd);
                if n == sample.ack {
                    let pos = p.position;
                    let vel = p.velocity;
                    let delta = pos - sample.state.origin;
                    let dv = vel - sample.state.velocity;
                    eprintln!(
                        "TRACE {} {n} {} pos={pos} vel={vel} delta={delta} dv={dv} {step:?} {cmd:?}",
                        start.ack, sample.tick
                    );
                }
            }
        }
        Ok(())
    }

    fn command(&self, number: u32) -> Option<&Command> {
        let index = number.checked_sub(self.commands.first()?.number)? as usize;
        self.commands.get(index).filter(|c| c.number == number)
    }

    fn observed(&self, s: Sample, io: &MapState) -> Player {
        let mut p = s.player(self.command(s.ack), &self.cfg);
        // Networked ground handles have a different index space from BSP
        // entities. Resolve a support at the observed feet, if grounded.
        if p.grounded() {
            let hit = self.level.world(io).trace(
                p.position,
                p.position - Vec3::Z * 2.,
                self.cfg.body.hull(p.ducked),
                PLAYER_SOLID,
            );
            p.ground = Some(hit.entity);
        }
        p
    }

    fn replay(&self, start: Sample, end: Sample, initial: &MapState) -> Option<(Player, MapState)> {
        let mut io = initial.clone();
        let mut p = self.observed(start, &io);
        for n in start.ack.checked_add(1)?..=end.ack {
            let cmd = start.apply_view(self.command(n)?);
            self.level.step(&self.cfg, &mut p, &mut io, cmd);
        }
        Some((p, io))
    }
}

fn settings(demo: &Demo) -> Result<Physics> {
    let mut cfg = Physics::for_map(&demo.map);
    let local = demo
        .packets
        .iter()
        .filter_map(|p| p.player)
        .filter(|p| p.life_state == 0);
    if !local
        .clone()
        .any(|s| s.hull_max.z == 62. || s.hull_max.z == 45.)
    {
        cfg.body = carve_sim::Body::Standard;
    }
    cfg.jump_align = demo.map.starts_with("bhop_");
    cfg.autobhop = cfg.jump_align;
    cfg.rate = TickRate::ALL
        .into_iter()
        .find(|r| r.dt() == demo.interval)
        .context("unsupported server interval")?;
    for (name, value) in [
        ("sv_airaccelerate", &mut cfg.air_accel),
        ("sv_accelerate", &mut cfg.accel),
        ("sv_stopspeed", &mut cfg.stop_speed),
        ("sv_maxvelocity", &mut cfg.max_velocity),
        ("sv_friction", &mut cfg.friction),
        ("sv_gravity", &mut cfg.gravity),
        ("sv_stepsize", &mut cfg.step_size),
    ] {
        if let Some(raw) = demo.cvars.get(name) {
            let n = raw.parse::<f32>()?;
            ensure!((0.0..=1_000_000.).contains(&n), "invalid cvar {name}");
            *value = n;
        }
    }
    Ok(cfg)
}

#[derive(Default, Debug)]
struct Counts {
    inactive: usize,
    repeat: usize,
    clock_gap: usize,
    missing_command: usize,
    steps: usize,
    discontinuities: usize,
    inferred_exit_events: usize,
    no_endpoint: usize,
}

pub fn verify(d: &Demo, maps: &Path, mut details: Option<&mut dyn Write>) -> Result<bool> {
    let cfg = settings(d)?;
    println!("movement {cfg:?}");
    let path = maps.join(format!("{}.bsp", d.map));
    let mut bsp = Bsp::open(&path)?;
    let install = std::env::var_os("CARVE_GAME");
    let hulls = crate::import::read(&mut bsp, &path, install.as_deref().map(Path::new))?;
    let game = Playback {
        commands: &d.commands,
        cfg,
        level: Map::compile(bsp.level_with_props(hulls)?)?,
    };
    ensure!(
        d.commands
            .windows(2)
            .all(|pair| pair[0].number.checked_add(1) == Some(pair[1].number)),
        "non-consecutive usercmds"
    );
    // Shavit can hold teleport angles for the client's transit time
    // (shavit_core_hijack_teleport_angles). The KSF clip retains stale
    // command angles until the next issued command actually changes.
    let hold_angles = d.map.starts_with("bhop_");
    let mut fixed: Option<FixedView> = None;
    let mut in_flight = 0;
    let samples = d
        .packets
        .iter()
        .filter_map(|p| {
            if let Some(f) = p.fixed {
                fixed = hold_angles.then_some(f);
                if details.is_some() {
                    eprintln!("VIEW {} {} {} {f:?}", d.map, p.tick, p.outgoing);
                }
            }
            fixed = fixed.filter(|v| v.through > p.outgoing && !v.relative);
            in_flight += usize::from(fixed.is_some());
            p.player.map(|state| Sample {
                fixed,
                state,
                tick: p.tick,
                ack: p.outgoing,
            })
        })
        .collect::<Vec<_>>();
    println!("packets with in-flight view corrections {in_flight}");
    ensure!(samples.len() > 1, "no local entity observations");
    println!(
        "{} dt={} ticks={} commands={} packets={} states={} first_ack={} last_ack={}",
        d.map,
        d.interval,
        d.ticks,
        d.commands.len(),
        d.packets.len(),
        samples.len(),
        samples[0].ack,
        samples[samples.len() - 1].ack
    );
    if let Some(w) = &mut details {
        writeln!(
            w,
            "tick,ack,n,discontinuity,position_error,velocity_error,x,y,z,vx,vy,vz,dx,dy,dz,dvx,dvy,dvz,ground,ducked,ducking,buttons,yaw,fwd,side"
        )?;
    }
    let mut counts = Counts::default();
    let mut one = Errors::default();
    let mut normal = Errors::default();
    let mut multi = Errors::default();
    let mut multi_normal = Errors::default();
    let mut closed = Errors::default();
    let mut closed_normal = Errors::default();
    println!("gameplay {:?}", game.level.stats);
    let horizon = 2_000_000_000_u64.div_ceil(cfg.rate.interval().as_nanos() as u64) as u32;
    let selected = std::env::var("CARVE_TRACE_ACK")
        .unwrap_or_default()
        .split(',')
        .filter_map(|s| s.parse::<u32>().ok())
        .collect::<Vec<_>>();
    // Retain at most one horizon of bulky hidden I/O histories. The
    // recording supplies initial state, never feedback within a run.
    let mut seeds = VecDeque::<Seed>::with_capacity(horizon as usize + 1);
    let mut starts = 0;
    // Keep an index of all active, distinct snapshots. A gap in measured
    // command coverage starts a new rollout segment.
    for pair in samples.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if !a.active() || !b.active() {
            counts.inactive += 1;
            seeds.clear();
            continue;
        }
        let n = b.ack.wrapping_sub(a.ack);
        if n > 8 || b.state.tick_base.wrapping_sub(a.state.tick_base) != n {
            counts.clock_gap += 1;
            seeds.clear();
            continue;
        }
        if n == 0 {
            counts.repeat += 1;
            continue;
        }
        if seeds.is_empty() {
            let mut initial = MapState::default();
            let player = game.observed(a, &initial);
            game.level
                .observe(&cfg, &mut initial, a.state.origin, player);
            seeds.push_back(Seed {
                sample: a,
                io: initial,
                events: counts.discontinuities,
            });
            starts += 1;
        }
        let io = &seeds.back().context("missing hidden state")?.io;
        let Some((p, mut next)) = game.replay(a, b, io) else {
            counts.missing_command += 1;
            seeds.clear();
            continue;
        };
        let reset = b.discontinuity(a, cfg.rate.dt() * n as f32);
        counts.steps += n as usize;
        counts.discontinuities += usize::from(reset);
        // Re-anchor hidden contacts to each measured sweep *after* scoring
        // motion. Keep the simulated queue for unobserved intermediate ticks.
        if reset && p.position.distance(b.state.origin) > 64. {
            next = MapState::default();
            let player = game.observed(b, &next);
            counts.inferred_exit_events +=
                usize::from(game.level.observe_arrival(&cfg, &mut next, player));
        } else if !reset && n == 1 {
            next = io.clone();
            let player = game.observed(b, &next);
            game.level.observe(&cfg, &mut next, a.state.origin, player);
        }
        ensure!(next.overflows == 0, "map I/O overflow at {}", b.ack);
        seeds.push_back(Seed {
            sample: b,
            io: next,
            events: counts.discontinuities,
        });
        starts += 1;
        let (all, clean) = if n == 1 {
            (&mut one, &mut normal)
        } else {
            (&mut multi, &mut multi_normal)
        };
        let (pe, ve) = all.record(&p, b.state)?;
        if !reset {
            clean.record(&p, b.state)?;
        }
        if let Some(w) = &mut details {
            let cmd = game
                .command(b.ack)
                .context("missing endpoint command")?
                .input;
            write!(
                w,
                "{},{},{},{},{pe},{ve}",
                b.tick,
                b.ack,
                n,
                u8::from(reset)
            )?;
            for v in [
                a.state.origin,
                a.state.velocity,
                p.position - b.state.origin,
                p.velocity - b.state.velocity,
            ] {
                write!(w, ",{},{},{}", v.x, v.y, v.z)?;
            }
            writeln!(
                w,
                ",{},{},{},{},{},{},{}",
                a.state.ground,
                u8::from(a.state.ducked),
                u8::from(a.state.ducking),
                cmd.buttons,
                cmd.yaw,
                cmd.forward,
                cmd.side
            )?;
        }

        while seeds
            .front()
            .is_some_and(|s| b.ack.wrapping_sub(s.sample.ack) >= horizon)
        {
            let Some(seed) = seeds.pop_front() else { break };
            let start = seed.sample;
            if b.ack.checked_sub(start.ack) != Some(horizon) {
                continue;
            }
            let (result, state) = game
                .replay(start, b, &seed.io)
                .context("missing command in closed loop")?;
            ensure!(
                state.overflows == 0,
                "map I/O overflow in rollout from {}",
                start.ack
            );
            closed.record(&result, b.state)?;
            if counts.discontinuities == seed.events {
                let (pe, ve) = closed_normal.record(&result, b.state)?;
                if details.is_some() && (pe > 4. || ve > 10.) {
                    eprintln!(
                        "ROLLOUT {} {} {} {} {} {pe} {ve}",
                        d.map, start.ack, b.ack, start.tick, b.tick
                    );
                }
            }
            if selected.contains(&start.ack) {
                game.diagnose(seed, &seeds)?;
            }
        }
    }
    counts.no_endpoint = starts - closed.position.len();
    println!("pairs {counts:?}, rollout_ticks={horizon}, units and units/s at p50 p95 p99 max");
    one.display("open-one-all", None);
    let pass_one = normal.display("open-one-continuous", Some((0.125, 2.)));
    multi.display("open-gap-all", None);
    multi_normal.display("open-gap-continuous", None);
    closed.display("closed-all", None);
    let pass_closed = closed_normal.display("closed-continuous", Some((4., 10.)));
    Ok(pass_one && pass_closed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_sim::UserCmd;

    #[test]
    fn in_flight_angles_expire_at_the_last_pre_packet_command() {
        let start = Sample {
            tick: 7,
            ack: 61,
            state: NetworkPlayer::default(),
            fixed: Some(FixedView {
                through: 63,
                angles: Vec3::new(1., 90., 0.),
                relative: false,
            }),
        };
        let command = |number| Command {
            number,
            input: UserCmd {
                pitch: 3.,
                yaw: 72.,
                side: 400.,
                ..UserCmd::default()
            },
            tick: 8,
            sequence: number,
            client_tick: 0,
            mouse: [0; 2],
        };
        for number in [62, 63, 64] {
            let cmd = command(number);
            let held = start.apply_view(&cmd);
            assert_eq!(held.side, 400.);
            assert_eq!(held.yaw, if number <= 63 { 90. } else { 72. });
            assert_eq!(cmd.input.yaw, 72.);
        }
    }

    #[test]
    fn quantiles_use_nearest_rank_for_small_samples() {
        let points = [1., 2., 3., 100.];
        assert_eq!(quantile(&points, 50), 2.);
        assert_eq!(quantile(&points, 99), 100.);
    }
}
