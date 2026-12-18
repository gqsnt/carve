//! Run after python3 tools/oracle/build.py. The independent process receives
//! only initial conditions, preset parameters and a command for each case.
use anyhow::{Context, Result, ensure};
use carve_bsp::collision::{Collision, CollisionBuilder, ContactRule, LADDER, Plane, SOLID};
use carve_sim::{
    Bounds, MoveMode, Physics, Player, SlideRule, TickRate, UserCmd, Vec3, buttons::*, move_player,
    move_with_slide_rule,
};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::process::{Command, Stdio};

const SCENARIOS: [&str; 9] = [
    "flat", "surf", "step", "air", "ceiling", "corner", "water", "ladder", "noclip",
];
const SEED: u64 = 0x65b4_f419_b137_da61;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 as u32
    }
    fn bit(&mut self) -> bool {
        self.next() & 1 == 1
    }
    fn float(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * ((self.next() >> 8) as f32 / 16_777_216.)
    }
    fn axis(&mut self) -> f32 {
        match self.next() % 5 {
            0 => 0.,
            1 => 400.,
            2 => -400.,
            _ => self.float(-400., 400.),
        }
    }
}

fn fixture(i: usize, rule: ContactRule) -> Result<Collision> {
    let mut b = CollisionBuilder::default();
    let min = Vec3::splat(-32000.);
    let max = -min;
    if matches!(i, 0 | 2 | 4 | 7) {
        b.cuboid(Bounds::new(min, max.with_z(0.)), SOLID, 0)?;
    }
    match i {
        1 => b.convex(
            Bounds::new(min, max),
            &[
                Plane {
                    normal: Vec3::new(-0.8, 0., 0.6),
                    distance: 0.,
                },
                Plane {
                    normal: Vec3::Y,
                    distance: 32000.,
                },
                Plane {
                    normal: Vec3::NEG_Y,
                    distance: 32000.,
                },
                Plane {
                    normal: Vec3::NEG_Z,
                    distance: 32000.,
                },
            ],
            SOLID,
            0,
        )?,
        2 => b.cuboid(Bounds::new(min.with_x(0.), max.with_z(16.)), SOLID, 0)?,
        4 => b.cuboid(Bounds::new(min.with_z(60.), max), SOLID, 0)?,
        5 => {
            b.cuboid(Bounds::new(min.with_x(64.), max), SOLID, 0)?;
            b.cuboid(Bounds::new(min.with_y(64.), max), SOLID, 0)?;
        }
        6 => b.cuboid(Bounds::new(min, max.with_z(120.)), 32, 0)?,
        7 => b.cuboid(Bounds::new(min.with_x(32.), max), SOLID | LADDER, 0)?,
        _ => {}
    }
    Ok(b.finish_with_rule(rule))
}

#[derive(Clone, Copy, Debug)]
struct Case {
    scenario: usize,
    cfg: Physics,
    p: Player,
    cmd: UserCmd,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fixture {
    Shared,
    SurfaceJump,
    CssBody,
    CssAxial,
    CssPlanes,
}
impl Fixture {
    fn body(self) -> bool {
        matches!(self, Self::CssBody | Self::CssPlanes | Self::CssAxial)
    }
    fn shared_clip(self) -> bool {
        matches!(self, Self::CssBody | Self::CssPlanes)
    }
}

// The SDK's post-clip correction differs from the measured CS:S response.
// Include ramps and corners with the shared response in the additional
// body tests. The seven other fixtures also get an independent run that
// sets axial post-impact speed. Use the live POV to test oblique response.
const PLANES: [usize; 2] = [1, 5];
const BODY_SCENES: [usize; 7] = [0, 2, 3, 4, 6, 7, 8];

fn cases(n: usize, rate: TickRate, suite: Fixture) -> impl Iterator<Item = Case> {
    let mut rng = Rng(SEED ^ rate.interval().as_nanos() as u64);
    (0..n).map(move |i| {
        let css = suite.body();
        let scenario = if suite == Fixture::CssPlanes {
            PLANES[i % PLANES.len()]
        } else if css {
            BODY_SCENES[i % BODY_SCENES.len()]
        } else {
            i % SCENARIOS.len()
        };
        // Keep the original SDK fixture fixed independently of game presets.
        let surf = rate == TickRate::Source;
        let cfg = if css {
            Physics {
                rate,
                jump_align: false,
                bunnyhop_cap: None,
                autobhop: false,
                ramp_fix: false,
                ..if surf { Physics::SURF } else { Physics::BHOP }
            }
        } else {
            Physics {
                rate,
                air_accel: if surf { 150. } else { 1000. },
                noclip_speed: if surf { 10. } else { 5. },
                jump_impulse: if suite == Fixture::Shared {
                    Physics::SHARED_JUMP
                } else {
                    Physics::CSS_JUMP
                },
                ..Physics::SDK
            }
        };
        #[cfg(all(feature = "sdk-fixtures", target_arch = "x86_64"))]
        let cfg = cfg.intel_fixture();
        let mut p = Player {
            position: Vec3::new(
                rng.float(-300., 300.),
                rng.float(-300., 300.),
                rng.float(-150., 150.),
            ),
            velocity: Vec3::new(
                rng.float(-1800., 1800.),
                rng.float(-1800., 1800.),
                rng.float(-950., 950.),
            ),
            gravity: if rng.bit() { 1. } else { rng.float(0.3, 1.4) },
            surface_friction: if rng.bit() { 1. } else { 0.25 },
            ..Player::default()
        };
        if rng.next().is_multiple_of(5) {
            p.base_velocity = Vec3::new(rng.axis(), rng.axis(), rng.axis());
        }
        let mut cmd = UserCmd {
            pitch: rng.float(-89., 89.),
            yaw: rng.float(-180., 180.),
            forward: rng.axis(),
            side: rng.axis(),
            up: 0.,
            buttons: 0,
        };
        if rng.bit() {
            cmd.buttons |= JUMP;
        }
        if rng.bit() {
            p.old_buttons |= JUMP;
        }
        if rng.bit() || scenario == 4 {
            p.ducked = true;
            p.eye_height = cfg.body.duck_eye();
            p.old_buttons |= DUCK;
        }
        if rng.bit() {
            cmd.buttons |= DUCK;
        }
        if matches!(scenario, 0 | 2 | 4) {
            p.ground = Some(0);
            p.position.z = 0.03125;
            p.velocity.z = 0.;
            p.surface_friction = 1.;
            if rng.bit() && scenario != 4 {
                p.ducking = true;
                if p.ducked {
                    p.old_buttons &= !DUCK;
                    cmd.buttons &= !DUCK;
                } else {
                    p.old_buttons |= DUCK;
                    cmd.buttons |= DUCK;
                }
                p.duck_ms = 1000. - rng.float(0., if p.ducked { 200. } else { 400. });
            }
        }
        match scenario {
            1 => {
                p.position.z = (0.8 * p.position.x + 12.8) / 0.6 + rng.float(0.05, 9.);
                p.velocity.z = rng.float(-1200., -50.);
                cmd.buttons = (cmd.buttons & !DUCK) | (p.old_buttons & DUCK);
            }
            2 => {
                p.position.x = rng.float(-22., -16.04);
                p.velocity.x = rng.float(80., 1200.);
                cmd.buttons &= !JUMP;
            }
            5 => {
                p.position.x = rng.float(29., 47.9);
                p.position.y = rng.float(29., 47.9);
            }
            6 => {
                p.position.z = rng.float(-20., 80.);
                cmd.up = rng.axis();
            }
            7 => {
                p.position = Vec3::new(15.96, 0., 60.);
                cmd.forward = 400.;
                cmd.side = 0.;
                cmd.yaw = rng.float(-30., 30.);
                cmd.buttons |= FORWARD;
                if rng.bit() {
                    cmd.buttons |= LEFT;
                }
            }
            8 => {
                p.mode = MoveMode::Noclip;
                cmd.up = rng.axis();
            }
            _ => {}
        }
        // The shared CheckJumpButton rejects jumps while standing up.
        // Test the unduck transition on its own and the ceiling as a
        // clearance check. Jump normally from a full crouch on the flat.
        if css && (scenario == 4 || (p.ducked && cmd.buttons & DUCK == 0)) {
            cmd.buttons &= !JUMP;
        }
        Case {
            scenario,
            cfg,
            p,
            cmd,
        }
    })
}

fn serialize(
    out: &mut impl Write,
    i: usize,
    Case {
        scenario,
        cfg,
        p,
        cmd,
    }: Case,
) -> Result<()> {
    write!(
        out,
        "{i} {scenario} {} {} {} {} {} {} {} {}",
        cfg.rate.dt(),
        cfg.accel,
        cfg.air_accel,
        cfg.stop_speed,
        cfg.max_velocity,
        cfg.noclip_speed,
        cfg.run_speed,
        cfg.jump_impulse / Physics::SHARED_JUMP
    )?;
    for v in [p.position, p.velocity, p.base_velocity] {
        write!(out, " {} {} {}", v.x, v.y, v.z)?;
    }
    writeln!(
        out,
        " {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
        p.gravity,
        p.surface_friction,
        u8::from(p.grounded()),
        u8::from(p.ducked),
        u8::from(p.ducking),
        p.duck_ms,
        p.eye_height,
        p.old_buttons,
        cmd.buttons,
        cmd.pitch,
        cmd.yaw,
        cmd.forward,
        cmd.side,
        cmd.up
    )?;
    Ok(())
}

#[derive(Default, Debug)]
struct Stats {
    count: usize,
    exact: usize,
    failed: usize,
    ground: usize,
    jumps: usize,
    steps: usize,
    pos: f32,
    vel: f32,
    eye: f32,
}

#[derive(Default)]
struct Totals {
    count: usize,
    exact: usize,
    failures: usize,
    inject_perturbation: bool,
}

// The SDK emits max_digits10 decimals. Compare the round-tripped f32 bits,
// including signed zero. Subtracting first would lose that distinction.
fn same_bits(a: Vec3, b: Vec3) -> bool {
    a.to_array().map(f32::to_bits) == b.to_array().map(f32::to_bits)
}

fn run(
    totals: &mut Totals,
    n: usize,
    rate: TickRate,
    suite: Fixture,
    rule: ContactRule,
    worlds: &[Collision],
) -> Result<()> {
    let program = if suite.body() {
        "scratch/oracle/reference-css"
    } else {
        "scratch/oracle/reference"
    };
    let intel = cfg!(all(feature = "sdk-fixtures", target_arch = "x86_64"));
    let program = if intel {
        format!("{program}-intel")
    } else {
        program.into()
    };
    let mut cmd = Command::new(program)
        .args((rule == ContactRule::Crossing).then_some("--crossing"))
        .args((suite == Fixture::CssAxial).then_some("--axial"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("run python3 tools/oracle/build.py first")?;
    let stdin = cmd.stdin.take().context("missing driver stdin")?;
    let stdout = cmd.stdout.take().context("missing driver stdout")?;
    let writer = std::thread::spawn(move || -> Result<()> {
        let mut out = BufWriter::new(stdin);
        for (i, c) in cases(n, rate, suite).enumerate() {
            serialize(&mut out, i, c)?;
        }
        out.flush()?;
        Ok(())
    });
    let mut differences = 0;
    let mut results = BufReader::new(stdout).lines();
    let mut stats = std::array::from_fn::<_, 9, _>(|_| Stats::default());
    for (i, c) in cases(n, rate, suite).enumerate() {
        if i == 0 {
            ensure!(
                !c.cfg.jump_align
                    && c.cfg.bunnyhop_cap.is_none()
                    && !c.cfg.autobhop
                    && !c.cfg.ramp_fix,
                "unexpected production option in SDK fixture"
            );
        }
        let line = results.next().context("early EOF")??;
        let f = line
            .split_whitespace()
            .map(str::parse::<f32>)
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(
            f.len() == 16 && f[0] == i as f32 && f.iter().all(|v| v.is_finite()),
            "bad reference row {line}"
        );
        let mut p = c.p;
        let world = &worlds[c.scenario];
        let result = if suite.shared_clip() {
            let actual = move_with_slide_rule(world, &c.cfg, &mut p, c.cmd, SlideRule::Shared);
            let mut production = c.p;
            move_player(world, &c.cfg, &mut production, c.cmd);
            differences += usize::from(p != production);
            actual
        } else {
            move_player(world, &c.cfg, &mut p, c.cmd)
        };
        if totals.inject_perturbation && totals.count == 0 && i == 0 {
            // First flat case. Keep the driver, input and simulation untouched.
            p.position.z += 1e-6;
            println!("negative control: injected 1e-6 into position.z");
        }
        let position = Vec3::from_slice(&f[1..4]);
        let velocity = Vec3::from_slice(&f[4..7]);
        let pos = (p.position - position).abs().max_element();
        let vel = (p.velocity - velocity).abs().max_element();
        let eye = (p.eye_height - f[11]).abs();
        let flag = |value: bool| f32::from(u8::from(value)).to_bits();
        let discrete = flag(p.grounded()) == f[7].to_bits()
            && flag(p.ducked) == f[8].to_bits()
            && flag(p.ducking) == f[9].to_bits()
            && p.duck_ms.to_bits() == f[10].to_bits()
            && p.surface_friction.to_bits() == f[12].to_bits()
            && flag(result.jumped) == f[13].to_bits()
            && f32::from(p.water_level).to_bits() == f[14].to_bits()
            && flag(p.mode == MoveMode::Ladder) == f[15].to_bits();
        let exact = discrete
            && same_bits(p.position, position)
            && same_bits(p.velocity, velocity)
            && p.eye_height.to_bits() == f[11].to_bits();
        let s = &mut stats[c.scenario];
        s.pos = s.pos.max(pos);
        s.vel = s.vel.max(vel);
        s.eye = s.eye.max(eye);
        s.count += 1;
        s.ground += usize::from(p.grounded());
        s.jumps += usize::from(result.jumped);
        s.steps += usize::from(result.step_height > 1.);
        if !exact && s.count - s.exact <= 2 {
            eprintln!("case {i} {c:?}\nSDK {line}\nRust {p:?} {result:?}");
        }
        s.exact += usize::from(exact);
        if !discrete || !(pos <= 0.0001 && vel <= 0.001 && eye <= 0.0001) {
            s.failed += 1;
        }
    }
    ensure!(results.next().is_none(), "extra reference data");
    writer
        .join()
        .map_err(|_| anyhow::anyhow!("driver input thread failed"))??;
    ensure!(cmd.wait()?.success(), "reference driver failed");
    println!("dt={} fixture={suite:?} seed={SEED:#x}", rate.dt());
    if suite.shared_clip() {
        println!("different final state if using live plane response: {differences}/{n}");
    }
    for (s, name) in stats.iter().zip(SCENARIOS) {
        if s.count > 0 {
            println!("{name:>8} {s:?}");
            totals.count += s.count;
            totals.exact += s.exact;
            totals.failures += s.failed;
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut totals = Totals::default();
    let mut size = None;
    for arg in std::env::args().skip(1) {
        if arg == "--inject-perturbation" {
            totals.inject_perturbation = true;
        } else {
            ensure!(size.is_none(), "expected one case count");
            size = Some(arg.parse::<usize>()?);
        }
    }
    let n = size.unwrap_or(27_000);
    ensure!((9..=1_000_000).contains(&n));
    println!(
        "Source SDK / shared-clip (SlideRule::Shared, options off). CssAxial tests the axial rebound adapter."
    );
    println!("jump_align=false bunnyhop_cap=None autobhop=false ramp_fix=false");
    println!(
        "Intel SDK arithmetic: {}",
        cfg!(all(feature = "sdk-fixtures", target_arch = "x86_64"))
    );
    for rule in [ContactRule::Padded, ContactRule::Crossing] {
        let worlds = (0..SCENARIOS.len())
            .map(|i| fixture(i, rule))
            .collect::<Result<Vec<_>>>()?;
        println!("analytic hull rule {rule:?}");
        for rate in TickRate::ALL {
            for suite in [Fixture::Shared, Fixture::SurfaceJump] {
                run(&mut totals, n, rate, suite, rule, &worlds)?;
            }
        }
    }
    let shared = totals.count;
    let per_scene = n.div_ceil(SCENARIOS.len());
    let body_n = per_scene * BODY_SCENES.len();
    let planes_n = per_scene * PLANES.len();
    for rule in [ContactRule::Padded, ContactRule::Crossing] {
        let worlds = (0..SCENARIOS.len())
            .map(|i| fixture(i, rule))
            .collect::<Result<Vec<_>>>()?;
        println!("CS:S body hull rule {rule:?}");
        for rate in TickRate::ALL {
            run(
                &mut totals,
                planes_n,
                rate,
                Fixture::CssPlanes,
                rule,
                &worlds,
            )?;
            for suite in [Fixture::CssBody, Fixture::CssAxial] {
                run(&mut totals, body_n, rate, suite, rule, &worlds)?;
            }
        }
    }
    let body = totals.count - shared;
    let exact = totals.exact;
    let exact_mismatches = totals.count - exact;
    let failures = totals.failures;
    println!(
        "compared {shared} shared and {body} CS:S body cases, {exact} exact, {exact_mismatches} exact mismatches, {failures} failures"
    );
    ensure!(
        exact_mismatches == 0 && failures == 0,
        "C++ differential failed"
    );
    Ok(())
}
