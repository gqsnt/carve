//! Offline integration drive on the owner's installed map. Valid movement
//! inputs only. No plugin teleports or writes to authoritative player state.
use anyhow::{Result, bail, ensure};
use carve_bsp::Vec3;
use carve_plugins::{Host, Phase, Runner};
use carve_sim::{Physics, UserCmd, buttons, game::Map};

pub(super) struct Drive<'a> {
    map: &'a Map,
    server: Host,
    runner: Runner,
    origin: Vec3,
    warps: u32,
    jumps: u32,
    commands: Vec<UserCmd>,
}

fn xy(x: f32, y: f32) -> Vec3 {
    Vec3::new(x, y, 0.)
}
pub(super) fn input(dir: Vec3, jump: bool) -> UserCmd {
    let mut cmd = UserCmd::default();
    if dir.length_squared() > 0.0001 {
        cmd.forward = 400.;
        cmd.buttons = buttons::FORWARD;
        cmd.yaw = dir.y.atan2(dir.x).to_degrees();
    }
    if jump {
        cmd.buttons |= buttons::JUMP;
    }
    cmd
}

// Ground runs, then short ballistic legs. Steer against the remaining
// horizontal displacement. A perpendicular wish builds speed, turning
// into the current velocity reduces the acceleration, and countersteering
// sheds speed. These are artificial heading changes, not recorded mouse input.
pub(super) fn steer(v: Vec3, goal: Vec3) -> Vec3 {
    let speed = v.length();
    let diff = goal - v;
    if speed < 25. {
        return goal;
    }
    if diff.length() < 1.25 {
        return Vec3::ZERO;
    }
    let along = v / speed;
    let perp = xy(-along.y, along.x);
    let sideways = goal.dot(perp);
    let delta = speed * speed - goal.length_squared();
    let ahead = if delta < -900. || goal.dot(v) < 0. {
        0.
    } else if delta > 900. {
        -(delta + 900.).sqrt().min(speed)
    } else {
        30. - sideways.abs().min(60.)
    };
    let cos = (ahead / speed).clamp(-1., 1.);
    along * cos + perp * (1. - cos * cos).sqrt() * sideways.signum()
}

impl Drive<'_> {
    pub(super) fn complete(
        map: &Map,
        server: Host,
        runner: Runner,
    ) -> Result<(Runner, Vec<UserCmd>)> {
        let mut drive = Drive {
            map,
            server,
            runner,
            origin: Vec3::ZERO,
            warps: 0,
            jumps: 0,
            commands: Vec::new(),
        };
        drive.run()?;
        ensure!(
            drive.runner.phase() == Phase::Finished && drive.warps == 4,
            "incomplete run"
        );
        let panes = map
            .brush_changes(&drive.runner.io)
            .filter(|(_, visible)| !*visible)
            .count();
        ensure!(panes == 3, "expected three panes");
        println!(
            "{} commands, {} jumps, {} portals, {panes} panes",
            drive.commands.len(),
            drive.jumps,
            drive.warps
        );
        Ok((drive.runner, drive.commands))
    }
    fn at(&self) -> Vec3 {
        self.runner.player.position - self.origin
    }
    fn tick(&mut self, cmd: UserCmd) -> Result<bool> {
        ensure!(cmd.valid(), "command");
        let p = self.at();
        let m = self.server.step(self.map, &mut self.runner, cmd)?;
        self.commands.push(cmd);
        ensure!(
            !m.overflow && !m.died && !m.block_reset,
            "map reset at {p} after {}",
            self.commands.len()
        );
        self.jumps += u32::from(m.movement.jumped);
        if m.teleported {
            self.warps += 1;
        }
        ensure!(
            !matches!(
                self.runner.phase(),
                Phase::Idle | Phase::Invalid | Phase::Practice
            ),
            "invalid phase after {} at {}",
            self.commands.len(),
            self.at()
        );
        Ok(m.teleported)
    }

    fn rest(&mut self) -> Result<()> {
        for _ in 0..75 {
            ensure!(!self.tick(self.runner.player.look())?, "teleport at rest");
        }
        ensure!(
            self.runner.player.grounded() && self.runner.player.speed() < 1.,
            "not settled {}",
            self.at()
        );
        Ok(())
    }

    fn walk(&mut self, x: f32, y: f32) -> Result<()> {
        for _ in 0..500 {
            let d = xy(x, y) - self.at().with_z(0.);
            let v = self.runner.player.velocity.with_z(0.);
            if d.length() < 12. && self.runner.player.grounded() {
                return Ok(());
            }
            let cmd = input(d - v * 0.02, false);
            ensure!(!self.tick(cmd)?, "missed walk {x},{y}");
        }
        bail!("blocked walk to {x},{y} from {}", self.at())
    }

    fn hop(&mut self, x: f32, y: f32) -> Result<()> {
        let target = xy(x, y).with_z(if self.warps == 3 && x == 1184. {
            80.
        } else {
            48.
        });
        let from = self.at();
        ensure!(self.runner.player.grounded(), "not grounded {from}");
        // The last room has three thin easy-to-miss interactive panes.
        let mut pane = if self.warps == 4 {
            match (x as i32, y as i32) {
                (512, 832) => Some((432., 832.)),
                (640, 1312) => Some((720., 1312.)),
                (352, 1184) => Some((432., 1184.)),
                _ => None,
            }
        } else {
            None
        };
        for n in 0..110 {
            let p = self.runner.player;
            let v = p.velocity.with_z(0.);
            let mut d = target - self.at();
            // The yellow course bends around a divider, then ducks under
            // a low ceiling. Predict the shorter flight before head contact.
            if self.warps == 3 && y == 936. && x == 492. && n < 38 {
                d.y += 58.;
            }
            let vz = if n == 0 {
                Physics::BHOP.jump_impulse - 4.
            } else {
                p.velocity.z
            };
            let seconds = (vz + (vz * vz - 1600. * (d.z + 2.)).max(0.).sqrt()) / 800.;
            let arch = self.warps == 3 && y == 1344. && x <= 1504.;
            let duration = if arch && vz > 0. {
                0.45 - 0.01 * n as f32
            } else {
                (seconds * 100.).ceil().max(1.) * 0.01
            };
            let dir = if duration <= 0.1 {
                Vec3::ZERO
            } else {
                steer(v, d.with_z(0.) / duration)
            };
            let mut cmd = input(dir, true);
            if arch {
                cmd.buttons |= buttons::DUCK;
            }
            if let Some((u, w)) = pane {
                let d = xy(u, w).with_z(122.) - (p.eye() - self.origin);
                if d.length() < 74. {
                    cmd = UserCmd {
                        pitch: (-d.z).atan2(d.truncate().length()).to_degrees(),
                        yaw: d.y.atan2(d.x).to_degrees(),
                        buttons: buttons::JUMP | buttons::USE,
                        ..UserCmd::default()
                    };
                    pane = None;
                }
            }
            ensure!(!self.tick(cmd)?, "missed hop {from} -> {x},{y}");
            if self.runner.player.grounded() {
                let at = self.at();
                ensure!(at.distance(target) < 55., "missed target");
                return Ok(());
            }
        }
        bail!("no landing {from} -> {x},{y}");
    }

    fn row(&mut self, row: i32, points: &[(i32, i32)]) -> Result<()> {
        for &(x, y) in points {
            self.hop(x as f32, (row * 416 + y) as f32)?;
        }
        Ok(())
    }
    fn enter(&mut self, stage: u16, x: f32, y: f32) -> Result<()> {
        if stage > 1 {
            for _ in 0..240 {
                if self.tick(input(xy(-1., 0.), false))? {
                    break;
                }
            }
        }
        self.origin = xy(x, y);
        ensure!(
            self.runner.readout().stage == stage && self.warps == u32::from(stage - 1),
            "wrong stage"
        );
        self.rest()?;
        self.walk(if stage == 5 { 146. } else { 213. }, 0.)
    }
    fn corner(&mut self, row: i32) -> Result<()> {
        let x = if row % 2 == 1 { 1904. } else { 80. };
        let ahead = if row % 2 == 1 { 1775. } else { 209. };
        let y = (416 * row) as f32;
        self.walk(x, y)?;
        self.rest()?;
        self.walk(ahead, y)
    }
    // Build speed on the red landing platform with circular strafes,
    // then steer around the wedge in two jumps. The durations below are
    // fixed 100 Hz inputs. The map and normal jump rules decide each landing.
    fn red(&mut self) -> Result<()> {
        for j in 0..18 {
            for n in 0..100 {
                let v = self.runner.player.velocity.with_z(0.);
                let s = v.length();
                let a = v / s;
                let b = xy(-a.y, a.x);
                let proj = -24. / s;
                let cmd = input(a * proj + b * (1. - proj * proj).sqrt(), true);
                ensure!(!self.tick(cmd)?, "lap {j} n {n} v {v}");
                if self.runner.player.grounded() {
                    break;
                }
            }
        }
        let mut i = 0;
        for (ticks, delta) in [
            (21, 55.0f32),
            (28, 0.),
            (25, -41.),
            (15, 48.),
            (47, 0.),
            (13, 62.),
        ] {
            for _ in 0..ticks {
                let v = self.runner.player.velocity.with_z(0.);
                let s = v.length();
                let a = v / s;
                let b = xy(-a.y, a.x);
                let proj = (30. - delta.abs()) / s;
                let dir = if delta == 0. {
                    Vec3::ZERO
                } else {
                    a * proj + b * delta.signum() * (1. - proj * proj).sqrt()
                };
                let cmd = input(dir, true);
                ensure!(!self.tick(cmd)?, "red gap n={i} v {v}");
                i += 1;
                ensure!(
                    self.runner.player.grounded() == matches!(i, 75 | 149),
                    "red arc landing {i}"
                );
            }
        }
        Ok(())
    }
    // Original local waypoints relative to each room, in units from
    // its entry. Four lanes alternate direction every 416 units.
    #[rustfmt::skip]
    fn run(&mut self) -> Result<()> {
        self.enter(1, 0., 0.)?;
        self.row(0, &[(416,0), (608,0), (800,0), (992,0), (1184,0), (1376,0), (1568,0), (1776,0)])?;
        self.corner(1)?;
        self.row(1, &[(1664,0), (1472,0), (1280,0), (1088,0), (928,-48), (730,0), (540,0), (336,48), (164,0)])?;
        self.corner(2)?;
        self.row(2, &[(416,0), (608,0), (800,0), (992,0), (1184,-64), (1328,0), (1472,64), (1664,0), (1840,0)])?;
        self.corner(3)?;
        self.row(3, &[(1664,0), (1472,0), (1280,0), (1072,0), (880,0), (688,0), (478,0), (240,0)])?;
        self.enter(2, 2240., 0.)?;
        self.row(0, &[(448,32), (672,0), (864,0), (1072,0), (1264,64), (1456,-64), (1648,0), (1840,0)])?;
        self.corner(1)?;
        self.row(1, &[(1632,-64), (1408,0), (1216,0), (982,0), (802,0), (627,0), (448,-64), (238,0)])?;
        self.corner(2)?;
        self.row(2, &[(448,32), (680,-32), (928,0), (1152,0), (1376,0), (1632,0), (1856,0)])?;
        self.corner(3)?;
        self.row(3, &[(1568,64), (1376,-64), (1184,64), (944,0), (688,-64), (432,64), (207,0)])?;
        self.enter(3, 0., 1888.)?;
        self.row(0, &[(352,0), (576,-32), (800,0), (1024,64), (1168,0), (1336,0), (1504,64), (1632,-64), (1832,0)])?;
        self.corner(1)?;
        self.row(1, &[(1632,-32), (1376,-32), (1248,32), (1056,0), (864,-32), (608,-32), (352,-32), (150,0)])?;
        self.corner(2)?;
        self.row(2, &[(416,0), (608,-64), (800,0), (992,64), (1184,0), (1376,0), (1568,-64), (1780,0)])?;
        self.corner(3)?;
        self.row(3, &[(1540,32), (1340,0), (1110,0), (864,64), (608,0), (352,0), (128,0)])?;
        self.enter(4, 2240., 1888.)?;
        self.row(0, &[(448,64), (672,0), (896,-64), (1120,0), (1312,-64), (1504,64), (1696,-64), (1888,64), (1856,208)])?;
        self.row(1, &[(1824,-32), (1632,-32), (1440,0), (1216,-64), (1024,0), (768,-32), (512,0), (220,0)])?;
        self.corner(2)?;
        self.row(2, &[(332,104), (492,104), (665,0), (928,0), (1184,0), (1392,-64), (1568,0), (1780,0)])?;
        self.corner(3)?;
        self.row(3, &[(1588,96), (1465,96), (1355,96), (1225,96), (1040,0), (824,-37), (576,-100), (335,-39), (160,0)])?;
        self.enter(5, 4480., 0.)?;
        self.red()?;
        self.row(0, &[(1280,0), (1504,96), (1632,-96), (1840,0)])?;
        self.corner(1)?;
        self.row(1, &[(1632,0), (1504,0), (1376,96), (1152,0), (920,0), (710,64), (468,-64), (220,0)])?;
        self.corner(2)?;
        self.row(2, &[(352,0), (512,0), (736,0), (928,-32), (1152,0), (1408,-32), (1664,-32), (1880,0)])?;
        self.corner(3)?;
        self.row(3, &[(1616,64), (1392,-64), (1160,-64), (996,0), (800,64), (640,64), (512,-64), (352,-64), (160,0)])?;
        Ok(())
    }
}
