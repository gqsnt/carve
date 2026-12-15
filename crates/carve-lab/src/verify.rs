//! Replay diagnostics anchored to the command acknowledgment, independent
//! of the renderer and of counterfactual intermediate states between packets.
use crate::demo::{Command, Demo, NetworkPlayer};
use anyhow::{Context, Result, ensure};
use carve_bsp::{Bsp, collision::Level};
use carve_sim::{MoveMode, Physics, Player, TickRate, move_player};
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
}

impl Sample {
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
    level: Level,
}

impl Playback<'_> {
    fn command(&self, number: u32) -> Option<&Command> {
        let index = number.checked_sub(self.commands.first()?.number)? as usize;
        self.commands.get(index).filter(|c| c.number == number)
    }

    fn replay(&self, start: Sample, end: Sample) -> Option<Player> {
        let mut p = start.player(self.command(start.ack), &self.cfg);
        for n in start.ack.checked_add(1)?..=end.ack {
            let cmd = self.command(n)?.input;
            move_player(&self.level.collision, &self.cfg, &mut p, cmd);
        }
        Some(p)
    }
}

fn settings(demo: &Demo) -> Result<Physics> {
    let mut cfg = Physics::for_map(&demo.map);
    let local = demo
        .packets
        .iter()
        .filter_map(|p| p.player)
        .filter(|p| p.life_state == 0);
    if local
        .clone()
        .any(|s| s.hull_max.z == 62. || s.hull_max.z == 45.)
    {
        cfg = cfg.css();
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
    no_endpoint: usize,
}

pub fn verify(d: &Demo, maps: &Path, mut details: Option<&mut dyn Write>) -> Result<bool> {
    let cfg = settings(d)?;
    println!("movement {cfg:?}");
    let path = maps.join(format!("{}.bsp", d.map));
    let game = Playback {
        commands: &d.commands,
        cfg,
        level: Bsp::open(path)?.level()?,
    };
    ensure!(
        d.commands
            .windows(2)
            .all(|pair| pair[0].number.checked_add(1) == Some(pair[1].number)),
        "non-consecutive usercmds"
    );
    let samples = d
        .packets
        .iter()
        .filter_map(|p| {
            p.player.map(|state| Sample {
                state,
                tick: p.tick,
                ack: p.outgoing,
            })
        })
        .collect::<Vec<_>>();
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
    let mut continuous = Vec::new();
    let mut segment = 0;
    let mut jumps = 0;
    // Keep an index of all active, distinct snapshots. A gap in measured
    // command coverage starts a new rollout segment.
    for pair in samples.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if !a.active() || !b.active() {
            counts.inactive += 1;
            segment += 1;
            continue;
        }
        let n = b.ack.wrapping_sub(a.ack);
        if n > 8 || b.state.tick_base.wrapping_sub(a.state.tick_base) != n {
            counts.clock_gap += 1;
            segment += 1;
            continue;
        }
        if n == 0 {
            counts.repeat += 1;
            continue;
        }
        let Some(p) = game.replay(a, b) else {
            counts.missing_command += 1;
            segment += 1;
            continue;
        };
        let reset = b.discontinuity(a, cfg.rate.dt() * n as f32);
        counts.steps += n as usize;
        counts.discontinuities += usize::from(reset);
        if continuous
            .last()
            .is_none_or(|(s, _, _): &(usize, usize, Sample)| *s != segment)
        {
            continuous.push((segment, jumps, a));
        }
        jumps += usize::from(reset);
        continuous.push((segment, jumps, b));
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
    }
    let horizon = 2_000_000_000_u64.div_ceil(cfg.rate.interval().as_nanos() as u64) as u32;
    let mut right = 0;
    for (left, &(s, teleports, start)) in continuous.iter().enumerate() {
        let target = start
            .ack
            .checked_add(horizon)
            .context("command range overflow")?;
        right = right.max(left);
        while right < continuous.len()
            && continuous[right].0 == s
            && continuous[right].2.ack < target
        {
            right += 1;
        }
        let Some(&(t, events, end)) = continuous
            .get(right)
            .filter(|(seg, _, end)| *seg == s && end.ack == target)
        else {
            counts.no_endpoint += 1;
            continue;
        };
        debug_assert_eq!(s, t);
        let p = game
            .replay(start, end)
            .context("missing command in closed loop")?;
        closed.record(&p, end.state)?;
        if events == teleports {
            let (pe, ve) = closed_normal.record(&p, end.state)?;
            if details.is_some() && (pe > 4. || ve > 10.) {
                eprintln!(
                    "ROLLOUT {} {} {} {} {} {pe} {ve}",
                    d.map, start.ack, end.ack, start.tick, end.tick
                );
            }
        }
    }
    println!("pairs {counts:?}, rollout_ticks={horizon}, units and units/s at p50 p95 p99 max");
    one.display("open-one-all", None);
    let pass_one = normal.display("open-one-continuous", Some((0.125, 2.)));
    multi.display("open-gap-all", None);
    multi_normal.display("open-gap-continuous", None);
    closed.display("closed-all", None);
    let pass_closed = closed_normal.display("closed-continuous", Some((4., 10.)));
    Ok(pass_one && pass_closed)
}
