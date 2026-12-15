use super::*;
use carve_sim::{
    MoveMode, Style, TraceWorld,
    game::{MarkerKind, Pose},
};
use std::collections::VecDeque;

const SAVE_LIMIT: usize = 64;

/// A location is a complete movement and trigger state. Pending delays
/// are relative to the copied map clock and do not age in storage.
struct Save {
    player: Player,
    io: MapState,
}

#[derive(Default)]
pub(super) struct Practice {
    stack: VecDeque<Save>,
    selected: usize,
}

impl Practice {
    pub fn counts(&self) -> (u16, u16) {
        if self.stack.is_empty() {
            (0, 0)
        } else {
            (self.selected as u16 + 1, self.stack.len() as u16)
        }
    }
    pub fn clear(&mut self) {
        self.stack.clear();
        self.selected = 0;
    }

    fn push(&mut self, player: Player, io: &MapState) {
        if self.stack.len() == SAVE_LIMIT {
            self.stack.pop_front();
        }
        self.stack.push_back(Save {
            player,
            io: io.clone(),
        });
        self.selected = self.stack.len() - 1;
    }

    fn transfer(&mut self, delta: i32, number: Option<usize>) -> Result<(Player, MapState)> {
        ensure!(!self.stack.is_empty(), "no saved locations");
        let index = if let Some(n) = number {
            ensure!((1..=self.stack.len()).contains(&n), "unknown save number");
            n - 1
        } else {
            (self.selected as i32 + delta).rem_euclid(self.stack.len() as i32) as usize
        };
        let save = self.stack.get(index).context("missing save")?;
        self.selected = index;
        Ok((save.player, save.io.clone()))
    }
}

fn stage_pose(s: &Services<'_>, r: &Runner, n: u16) -> Result<Pose> {
    let course = s.course(r.track)?;
    if n == 1 {
        return Ok(course.spawn);
    }
    if let Some(zone) = course
        .zones
        .iter()
        .find(|z| z.kind == carve_db::ZoneKind::Stage && z.number == n)
    {
        return Ok(zone.spawn.unwrap_or_else(|| Pose {
            position: zone.bounds.center(),
            ..Pose::default()
        }));
    }
    let names = if r.track == 0 {
        [
            format!("stage{n}"),
            format!("s_{n}"),
            format!("tele{n}"),
            format!("s{n}_dest"),
            format!("level{n}"),
        ]
    } else {
        [
            format!("b_{n}"),
            format!("b{}_s{n}", r.track),
            format!("b{}s{n}", r.track),
            format!("bonus{}_stage{n}", r.track),
            format!("b{}_stage{n}", r.track),
        ]
    };
    s.map
        .markers
        .iter()
        .find(|m| m.kind == MarkerKind::Destination && names.iter().any(|name| name == &*m.name))
        .map(|m| m.pose)
        .context("no stage destination")
}

fn safe(s: &Services<'_>, p: &Player, io: &MapState) -> bool {
    !s.map
        .world(io)
        .trace(
            p.position,
            p.position,
            s.physics().body.hull(p.ducked),
            carve_sim::PLAYER_SOLID,
        )
        .hit()
}

pub(super) struct PracticeCommands;
impl Plugin for PracticeCommands {
    fn commands(&self) -> &'static [&'static str] {
        &[
            "r",
            "restart",
            "m",
            "main",
            "b",
            "bonus",
            "style",
            "styles",
            "saveloc",
            "save",
            "tele",
            "prev",
            "next",
            "teleprev",
            "telenext",
            "noclip",
            "n",
            "practice",
            "p",
            "stage",
            "s",
            "end",
            "clearsaves",
        ]
    }

    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        match cmd.name {
            "r" | "restart" | "m" | "main" | "b" | "bonus" => {
                let track = match cmd.name {
                    "m" | "main" => 0,
                    "b" | "bonus" if cmd.args.is_empty() => s
                        .courses()
                        .tracks
                        .iter()
                        .find(|t| {
                            t.track > 0
                                && t.zones.iter().any(|z| z.kind == carve_db::ZoneKind::Start)
                        })
                        .map(|t| t.track)
                        .context("no bonus start defined")?,
                    "b" | "bonus" => cmd.args.parse::<u16>().context("!b [number]")?,
                    _ => r.track,
                };
                let previous = r.board;
                r.restart(s, track)?;
                // Results update the active board. Re-query only when
                // changing boards, or on an explicit record lookup.
                if previous != r.board {
                    r.ranks(s.db())?;
                }
                let style = r.player.style.label();
                if track == 0 {
                    r.notice(format_args!("Main • {style}"));
                } else {
                    r.notice(format_args!("Bonus {track} • {style}"));
                }
            }
            "style" | "styles" => {
                if cmd.args.is_empty() {
                    r.notice(format_args!(
                        "!style auto / scroll / sw / hsw / w-only / low-grav"
                    ));
                } else {
                    r.player.style = Style::parse(&cmd.args.to_ascii_lowercase())
                        .context("unknown style, use !styles")?;
                    r.restart(s, r.track)?;
                    r.ranks(s.db())?;
                    let style = r.player.style.label();
                    r.notice(format_args!("Style {style} • run reset"));
                }
            }
            "saveloc" | "save" => {
                let mut p = r.player;
                if p.mode == MoveMode::Noclip {
                    ensure!(safe(s, &p, &r.io), "choose a clear save position");
                    p.mode = MoveMode::Walk;
                    p.velocity = carve_sim::Vec3::ZERO;
                }
                r.practice.push(p, &r.io);
                let n = r.practice.counts().1;
                r.notice(format_args!("Saved location {n}"));
            }
            "clearsaves" => {
                r.practice.clear();
                r.notice(format_args!("Saved locations cleared"));
            }
            "tele" | "prev" | "next" | "teleprev" | "telenext" => {
                let delta = match cmd.name {
                    "prev" | "teleprev" => -1,
                    "next" | "telenext" => 1,
                    _ => 0,
                };
                let n = if cmd.args.is_empty() {
                    None
                } else {
                    Some(cmd.args.parse::<usize>().context("!tele [number]")?)
                };
                let (player, io) = r.practice.transfer(delta, n)?;
                r.player = player;
                r.io = io;
                r.view_epoch = r.view_epoch.wrapping_add(1);
                r.timer.practice();
                let (i, len) = r.practice.counts();
                r.notice(format_args!("Practice • location {i}/{len}"));
            }
            "noclip" | "n" => {
                let active = r.player.mode != MoveMode::Noclip;
                if !active {
                    ensure!(safe(s, &r.player, &r.io), "inside solid geometry");
                }
                r.player.mode = if active {
                    MoveMode::Noclip
                } else {
                    MoveMode::Walk
                };
                r.player.velocity = carve_sim::Vec3::ZERO;
                r.player.base_velocity = carve_sim::Vec3::ZERO;
                r.player.ground = None;
                r.io = MapState::default();
                r.timer.practice();
                r.notice(format_args!(
                    "Noclip {} • practice",
                    if active { "on" } else { "off" }
                ));
            }
            "practice" | "p" => {
                if r.timer.phase == Phase::Practice {
                    r.restart(s, r.track)?;
                    r.notice(format_args!("Practice off • run reset"));
                } else {
                    r.timer.practice();
                    r.notice(format_args!("Practice on"));
                }
            }
            "stage" | "s" | "end" => {
                let pose = if cmd.name == "end" {
                    let end = s
                        .course(r.track)?
                        .zones
                        .iter()
                        .find(|z| z.kind == carve_db::ZoneKind::Finish)
                        .context("no finish zone")?;
                    Pose {
                        position: end.bounds.center(),
                        ..Pose::default()
                    }
                } else {
                    stage_pose(s, r, cmd.args.parse::<u16>().context("!stage <number>")?)?
                };
                let io = MapState::default();
                let mut player = pose.spawn();
                player.style = r.player.style;
                ensure!(safe(s, &player, &io), "stage spawn obstructed");
                r.player = player;
                r.io = io;
                r.view_epoch = r.view_epoch.wrapping_add(1);
                r.timer.practice();
                r.notice(format_args!("Practice • stage teleport"));
            }
            _ => bail!("unknown practice command"),
        }
        Ok(())
    }
}
