//! These commands never enter the session command queue. Both consumers
//! recheck the current stance, even when a submitted HUD frame is stale.
use super::{Game, Intent, Interface};
use crate::scene::Camera;
use carve_bsp::{
    Bounds, Vec3,
    collision::{LADDER, PLAYER_SOLID, PLAYERCLIP, TRIGGER},
};
use carve_plugins::Stance;
use carve_sim::{TraceWorld, game::Phase};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectCommand {
    Probe,
    Clips,
    Triggers,
    Push,
}

impl InspectCommand {
    pub(super) fn parse(line: &str) -> Option<Intent> {
        let line = line.trim();
        let line = line.strip_prefix("say ").map_or(line, str::trim_start);
        let mut words = line.strip_prefix(['!', '/'])?.split_whitespace();
        let name = words.next()?;
        let command = [
            ("probe", Self::Probe),
            ("showclips", Self::Clips),
            ("showtriggers", Self::Triggers),
            ("showpush", Self::Push),
        ]
        .into_iter()
        .find(|(cmd, _)| name.eq_ignore_ascii_case(cmd))?
        .1;
        Some(if words.next().is_none() {
            Intent::Inspect(command)
        } else {
            Intent::InvalidCommand
        })
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Inspection {
    pub clips: bool,
    pub triggers: bool,
    pub push: bool,
    pub probe: bool,
    pub hit: Option<Probe>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Probe {
    pub contents: &'static str,
    pub surface: &'static str,
    pub distance: f32,
    pub normal_z: Option<f32>,
}

fn allowed(g: &Game) -> bool {
    g.stance() != Stance::Run || matches!(g.view.hud.phase, Phase::Idle | Phase::Ready)
}

impl Interface {
    pub fn inspect(&mut self, g: &Game, cmd: InspectCommand) {
        if !allowed(g) {
            self.inspection = Inspection::default();
            self.message("Inspector available in practice, spectate or before a run");
            return;
        }
        let i = &mut self.inspection;
        let (toggle, name) = match cmd {
            InspectCommand::Clips => (&mut i.clips, "Player clips"),
            InspectCommand::Triggers => (&mut i.triggers, "Triggers"),
            InspectCommand::Push => (&mut i.push, "Push vectors"),
            InspectCommand::Probe => (&mut i.probe, "Aim probe"),
        };
        *toggle = !*toggle;
        let state = if *toggle { "on" } else { "off" };
        self.message(&format!("{name} {state}"));
    }

    pub(crate) fn inspection(&self, g: &Game) -> Inspection {
        if allowed(g) && !self.cinema() && !self.in_studio() {
            self.inspection
        } else {
            Inspection::default()
        }
    }

    pub(crate) fn guard_inspection(&mut self, g: &Game) {
        if !allowed(g) {
            self.inspection = Inspection::default();
        }
    }

    pub(crate) fn prepare_inspection(&mut self, g: &Game, camera: Camera) {
        self.guard_inspection(g);
        self.inspection.hit = if self.inspection.probe && !self.cinema() && !self.in_studio() {
            Probe::cast(g, camera)
        } else {
            None
        };
    }
}

impl Probe {
    fn cast(g: &Game, camera: Camera) -> Option<Self> {
        let map = &g.arena.map;
        let from = camera.eye;
        let to = from + camera.axes().0 * 32768.;
        let point = Bounds::point(Vec3::ZERO);
        let mask = PLAYER_SOLID | TRIGGER | LADDER;
        let hit = match g.map_state() {
            Some(io) => map.world(io).trace(from, to, point, mask),
            None => map.collision.trace(from, to, point, mask),
        };
        if hit.fraction >= 1. {
            return None;
        }
        let contents = if hit.contents & PLAYERCLIP != 0 {
            "PLAYERCLIP"
        } else if hit.contents & LADDER != 0 {
            "LADDER"
        } else if hit.contents & TRIGGER != 0 {
            "TRIGGER"
        } else {
            "SOLID"
        };
        let surface = if hit.displacement {
            "Displacement"
        } else if map.collision.point_hit_prop(from, to, &hit) {
            "Prop"
        } else {
            "BSP brush"
        };
        Some(Self {
            contents,
            surface,
            distance: from.distance(hit.end),
            normal_z: hit.normal.try_normalize().map(|n| n.z.clamp(-1., 1.)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::client_command;
    use anyhow::{Context, Result};
    use carve_net::{Text, Watching};
    use std::time::Duration;

    #[test]
    fn typed_inspection_is_strictly_local_and_ranked_entry_latches_it_off() -> Result<()> {
        let mut game = crate::test_level::inspection(0)?;
        let mut ui = Interface::default();
        for (word, cmd) in [
            ("probe", InspectCommand::Probe),
            ("showclips", InspectCommand::Clips),
            ("showtriggers", InspectCommand::Triggers),
            ("showpush", InspectCommand::Push),
        ] {
            for prefix in ["!", "/", "say !"] {
                let input = format!("{prefix}{}", word.to_uppercase());
                let expected = Intent::Inspect(cmd);
                assert!(!expected.protected());
                assert_eq!(
                    Intent::typed(Text::from(&input).ok().context("command length")?),
                    expected
                );
                assert_eq!(client_command(&input)?, Some(expected));
                assert_eq!(
                    Intent::typed(
                        Text::from(&format!("{input} bad"))
                            .ok()
                            .context("bad command length")?
                    ),
                    Intent::InvalidCommand
                );
            }
            game.view.hud.phase = Phase::Practice;
            ui.inspect(&game, cmd);
        }
        let cam = game.camera(1., 90.);
        ui.prepare_inspection(&game, cam);
        let all = |v: Inspection| v.clips && v.triggers && v.push && v.probe;
        assert!(all(ui.inspection(&game)));
        game.view.hud.phase = Phase::Running;
        // A spectator can watch a running subject without being a runner.
        game.view.hud.watching = Some(Watching {
            world: true,
            speed: 0,
            buttons: 0,
            weapon: carve_sim::Weapon::Empty,
            eye: 4096,
        });
        assert!(all(ui.inspection(&game)));
        game.view.hud.watching = None;
        let off = |v: Inspection| !v.clips && !v.triggers && !v.push && !v.probe && v.hit.is_none();
        assert!(off(ui.inspection(&game)), "stale frame must not draw");
        ui.update(&game, Duration::ZERO);
        assert!(off(ui.inspection));
        for phase in [Phase::Running, Phase::Finished, Phase::Invalid] {
            game.view.hud.phase = phase;
            ui.inspect(&game, InspectCommand::Probe);
            ui.inspect(&game, InspectCommand::Triggers);
            assert!(off(ui.inspection));
        }
        for phase in [Phase::Ready, Phase::Idle, Phase::Practice] {
            game.view.hud.phase = phase;
            assert!(off(ui.inspection(&game)));
            ui.inspect(&game, InspectCommand::Clips);
            assert!(ui.inspection(&game).clips);
            game.view.hud.phase = Phase::Running;
            ui.prepare_inspection(&game, cam);
            assert!(off(ui.inspection));
        }
        Ok(())
    }

    #[test]
    fn probe_uses_real_brush_switches_props_and_mover_pose() -> Result<()> {
        let mut game = crate::test_level::inspection(0)?;
        let camera = |y| Camera {
            eye: Vec3::new(0., y, 48.),
            yaw: 0.,
            pitch: 0.,
            fov: 90.,
            aspect: 1.,
        };
        for (y, expected, surface) in [
            (-160., "TRIGGER", "BSP brush"),
            (0., "TRIGGER", "BSP brush"),
            (80., "PLAYERCLIP", "BSP brush"),
            (160., "SOLID", "BSP brush"),
            (240., "LADDER", "BSP brush"),
            (320., "SOLID", "Prop"),
        ] {
            let hit = Probe::cast(&game, camera(y)).context("missing hit")?;
            assert_eq!(
                (hit.contents, hit.surface),
                (expected, surface),
                "{y} {hit:?}"
            );
            assert_eq!(hit.normal_z, Some(0.));
            assert!((hit.distance - 186.).abs() < 0.1, "{y} {hit:?}");
        }
        let down = Camera {
            pitch: 90.,
            ..camera(240.)
        };
        assert_eq!(
            Probe::cast(&game, down).context("floor")?.normal_z,
            Some(1.)
        );
        assert!(Probe::cast(&game, camera(410.)).is_none());
        for _ in 0..60 {
            game.advance(game.physics.rate.interval(), false)?;
        }
        let moved = Probe::cast(&game, camera(160.)).context("moved")?;
        assert!((moved.distance - 250.).abs() < 0.1, "{moved:?}");
        Ok(())
    }
}
