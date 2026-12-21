use super::*;
use carve_sim::{
    MoveMode, TraceWorld,
    game::{MarkerKind, Pose},
};

pub(super) const SAVE_LIMIT: usize = 15;

/// A location is a complete movement and trigger state. Pending delays
/// are relative to the copied map clock and do not age in storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveInfo {
    pub stage: u16,
    pub speed: u32,
    pub elapsed_ns: u64,
    pub clocked: bool,
}
struct Save {
    info: SaveInfo,
    player: Player,
    io: MapState,
}

#[derive(Default)]
pub(super) struct Practice {
    pub(super) repeat: Option<Repeat>,
    pub(super) noclip_triggers: bool,
    stack: Vec<Save>,
    selected: usize,
}

impl Practice {
    pub(super) fn new() -> Self {
        Self {
            noclip_triggers: true,
            ..Default::default()
        }
    }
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

    pub(super) fn saves(&self) -> impl ExactSizeIterator<Item = SaveInfo> + '_ {
        self.stack.iter().map(|s| s.info)
    }

    pub(super) fn push(
        &mut self,
        player: Player,
        io: &MapState,
        stage: u16,
        elapsed: Option<u64>,
    ) -> Result<()> {
        ensure!(
            self.stack.len() < SAVE_LIMIT,
            "Checkpoints full ({SAVE_LIMIT}/{SAVE_LIMIT}) — delete a slot with !delsave [N] or !clearsaves"
        );
        self.stack.push(Save {
            info: SaveInfo {
                stage,
                speed: player.velocity.truncate().length().round() as u32,
                elapsed_ns: elapsed.unwrap_or(0),
                clocked: elapsed.is_some(),
            },
            player,
            io: io.clone(),
        });
        self.selected = self.stack.len() - 1;
        Ok(())
    }

    fn deletion(&self, args: &str) -> Result<usize> {
        ensure!(!self.stack.is_empty(), "no saved locations");
        let slot = if args.is_empty() {
            self.selected + 1
        } else {
            args.parse::<usize>().context("!delsave [number]")?
        };
        ensure!(
            (1..=self.stack.len()).contains(&slot),
            "unknown save number"
        );
        Ok(slot)
    }

    pub(super) fn delete(&mut self, slot: usize) -> Result<()> {
        ensure!(
            (1..=self.stack.len()).contains(&slot),
            "unknown save number"
        );
        self.stack.remove(slot - 1);
        // Keep the selected save if it survived, otherwise select its successor or the new last.
        if slot <= self.selected {
            self.selected -= 1;
        }
        self.selected = self.selected.min(self.stack.len().saturating_sub(1));
        Ok(())
    }

    fn index(&self, delta: i32, number: Option<usize>) -> Result<usize> {
        ensure!(!self.stack.is_empty(), "no saved locations");
        let index = if let Some(n) = number {
            ensure!((1..=self.stack.len()).contains(&n), "unknown save number");
            n - 1
        } else {
            (self.selected as i32 + delta).rem_euclid(self.stack.len() as i32) as usize
        };
        Ok(index)
    }

    pub(super) fn select(&mut self, index: usize) -> Result<(Player, MapState, SaveInfo)> {
        let save = self.stack.get(index).context("missing save")?;
        self.selected = index;
        Ok((save.player, save.io.clone(), save.info))
    }
}

/// A command can propose at most one transition. No proof buffer, timer,
/// writable live body or storage handle crosses this boundary.
pub(super) enum Change {
    Save(Player),
    Delete(usize),
    Clear,
    Triggers(bool),
    Delay(f32),
    Noclip(Player),
    Restore(usize),
    FromReplay {
        player: Player,
        io: Box<MapState>,
        stage: u16,
        elapsed: u64,
    },
    Teleport {
        player: Player,
        stage: Option<u16>,
    },
    Enter,
    Reset,
}

pub(super) struct Facts<'a> {
    pub map: &'a Map,
    pub cfg: Physics,
    pub course: &'a Course,
    pub spawn_io: &'a MapState,
    pub player: Player,
    pub io: &'a MapState,
    pub stance: Stance,
    pub replay: Option<&'a GhostBot>,
    pub stage: u16,
}

fn stage_pose(s: &Facts<'_>, n: u16) -> Result<Pose> {
    let course = s.course;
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
    let names = if s.course.track == 0 {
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
            format!("b{}_s{n}", s.course.track),
            format!("b{}s{n}", s.course.track),
            format!("bonus{}_stage{n}", s.course.track),
            format!("b{}_stage{n}", s.course.track),
        ]
    };
    s.map
        .markers
        .iter()
        .filter(|m| m.kind.is_destination() && names.iter().any(|name| name == &*m.name))
        .min_by_key(|m| m.kind == MarkerKind::Target)
        .map(|m| m.pose)
        .context("no stage destination")
}

fn safe(s: &Facts<'_>, p: &Player, io: &MapState) -> bool {
    !s.map
        .world(io)
        .trace(
            p.position,
            p.position,
            s.cfg.body.hull(p.ducked),
            carve_sim::PLAYER_SOLID,
        )
        .hit()
}

fn from_replay(s: &Facts<'_>) -> Result<Change> {
    let bot = s
        .replay
        .filter(|bot| bot.playback.is_some())
        .context("Watch a replay first")?;
    let (player, io) = match bot.branch(s.map, s.cfg)? {
        Some(state) => state,
        None => estimated_pose(s, bot)?,
    };
    ensure!(
        safe(s, &player, &io),
        "Replay position obstructed. Step one tick and retry"
    );
    Ok(Change::FromReplay {
        player,
        io: Box::new(io),
        stage: s.stage,
        elapsed: bot.elapsed(),
    })
}

fn estimated_pose(s: &Facts<'_>, bot: &GhostBot) -> Result<(Player, MapState)> {
    use carve_sim::Vec3;
    let pose = bot.pose;
    let cfg = s.cfg;
    let mut player = Player {
        position: pose.position,
        pitch: pose.pitch,
        yaw: pose.yaw,
        ducked: pose.ducked,
        style: s.player.style,
        mode: MoveMode::Walk,
        ..Default::default()
    };
    if bot.cursor > 0 && !pose.teleport {
        // A private cursor keeps the spectator eye and brush keys intact on failure.
        let prev = bot
            .replay
            .clone()
            .frame(bot.cursor - 1)
            .context("missing previous frame")?;
        let velocity = (pose.position - prev.position) / bot.replay.rate().dt();
        if velocity.is_finite() {
            let limit = Vec3::splat(cfg.max_velocity);
            player.velocity = velocity.clamp(-limit, limit);
        }
    }
    let io = bot.preview.as_deref().unwrap_or(s.spawn_io);
    player.eye_height = cfg.body.view_limit(
        &s.map.world(io),
        player.position,
        player.ducked,
        player.eye_height,
    );
    Ok((player, io.clone()))
}

impl Practice {
    pub(super) fn command(&self, s: &Facts<'_>, cmd: Command<'_>) -> Result<Change> {
        if cmd.action == Action::Noclip && !cmd.args.is_empty() {
            let mut words = cmd.args.split_ascii_whitespace();
            let first = words.next().unwrap_or_default();
            let valid = first.eq_ignore_ascii_case("triggers")
                || first.eq_ignore_ascii_case("trigger")
                || first.eq_ignore_ascii_case("tp");
            ensure!(valid, "Usage: !noclip [triggers [on|off]]");
            let next = match words.next() {
                None => !self.noclip_triggers,
                Some(v) if words.next().is_none() => match v.to_ascii_lowercase().as_str() {
                    "on" | "1" | "true" => true,
                    "off" | "0" | "false" => false,
                    _ => bail!("Usage: !noclip [triggers [on|off]]"),
                },
                _ => bail!("Usage: !noclip [triggers [on|off]]"),
            };
            return Ok(Change::Triggers(next));
        }
        let checkpoint = matches!(
            cmd.action,
            Action::DeleteSave
                | Action::ClearSaves
                | Action::Teleport
                | Action::TeleportTo(_)
                | Action::Previous
                | Action::Next
        );
        if s.stance == Stance::Spectate && !checkpoint {
            ensure!(s.replay.is_some(), "Leave spectate with !spec or !r");
            ensure!(
                cmd.action == Action::Practice && cmd.args.is_empty(),
                "Leave replay with !spec or !p"
            );
            return from_replay(s);
        }
        match cmd.action {
            Action::Repeat => {
                ensure!(
                    self.repeat.is_some_and(|r| r.explicit),
                    "Start a practice drill with !sN p first"
                );
                let delay = match cmd.args {
                    "fast" => 0.20,
                    "default" => DEFAULT_DELAY,
                    value => value
                        .parse::<f32>()
                        .context("Use !repeat fast, default or seconds")?,
                };
                ensure!(delay.is_finite(), "Invalid repeat delay");
                Ok(Change::Delay(delay.clamp(0.15, 3.)))
            }
            Action::Save => {
                let mut p = s.player;
                if p.mode == MoveMode::Noclip {
                    ensure!(safe(s, &p, s.io), "choose a clear save position");
                    p.mode = MoveMode::Walk;
                    p.velocity = carve_sim::Vec3::ZERO;
                }
                Ok(Change::Save(p))
            }
            Action::DeleteSave => Ok(Change::Delete(self.deletion(cmd.args)?)),
            Action::ClearSaves => Ok(Change::Clear),
            Action::Teleport | Action::Previous | Action::Next | Action::TeleportTo(_) => {
                let delta = match cmd.action {
                    Action::Previous => -1,
                    Action::Next => 1,
                    _ => 0,
                };
                let n = if let Action::TeleportTo(n) = cmd.action {
                    Some(n)
                } else if cmd.args.is_empty() {
                    None
                } else {
                    Some(cmd.args.parse::<usize>().context("!tele [number]")?)
                };
                Ok(Change::Restore(self.index(delta, n)?))
            }
            Action::Noclip => {
                let mut player = s.player;
                let active = player.mode != MoveMode::Noclip;
                if !active {
                    ensure!(safe(s, &player, s.io), "inside solid geometry");
                }
                player.mode = if active {
                    MoveMode::Noclip
                } else {
                    MoveMode::Walk
                };
                if active {
                    player.velocity = carve_sim::Vec3::ZERO;
                } else if player.velocity.is_finite() {
                    let limit = carve_sim::Vec3::splat(s.cfg.max_velocity);
                    player.velocity = player.velocity.clamp(-limit, limit);
                } else {
                    player.velocity = carve_sim::Vec3::ZERO;
                }
                player.base_velocity = carve_sim::Vec3::ZERO;
                player.base_active = false;
                player.ground = None;
                if !active {
                    let cfg = s.cfg;
                    let limit = cfg.body.view_limit(
                        &s.map.world(s.io),
                        player.position,
                        player.ducked && !player.ducking,
                        player.eye_height,
                    );
                    player.eye_height = if player.ducking {
                        player.eye_height.min(limit)
                    } else {
                        limit
                    };
                }
                Ok(Change::Noclip(player))
            }
            Action::Practice => Ok(if s.stance == Stance::Practice {
                Change::Reset
            } else {
                Change::Enter
            }),
            Action::End => {
                let end = s
                    .course
                    .zones
                    .iter()
                    .find(|z| z.kind == carve_db::ZoneKind::Finish)
                    .context("no finish zone")?;
                let pose = Pose {
                    position: end.bounds.center(),
                    ..Pose::default()
                };
                transfer(s, pose, None)
            }
            _ => bail!("unknown practice command"),
        }
    }
}

pub(super) fn stage(s: &Facts<'_>, stage: u16, branch: u16) -> Result<Change> {
    ensure!(
        s.stance != Stance::Spectate,
        "Leave spectate with !spec or !r"
    );
    let course = s.course;
    let pose = if branch != 0 || (course.stages > 0 && stage <= course.stages + 1) {
        course.stage_spawn(stage, branch)?
    } else {
        stage_pose(s, stage)?
    };
    transfer(s, pose, Some(stage))
}

fn transfer(s: &Facts<'_>, pose: Pose, stage: Option<u16>) -> Result<Change> {
    let mut player = pose.spawn();
    player.style = s.player.style;
    ensure!(safe(s, &player, s.spawn_io), "Destination obstructed");
    Ok(Change::Teleport { player, stage })
}

const DEFAULT_DELAY: f32 = 1.5;

/// A shorthand stage selection keeps its first legitimate ranked attempt.
/// Explicit drills and automatic retries never write to the board.
#[derive(Clone, Copy)]
pub(super) struct Repeat {
    pub drill: bool,
    explicit: bool,
    pub delay: f32,
    held: u32,
}
impl Repeat {
    pub fn fresh(drill: bool) -> Self {
        Self {
            drill,
            explicit: drill,
            delay: DEFAULT_DELAY,
            held: 0,
        }
    }
}

impl Practice {
    pub(super) fn retry_due(
        &mut self,
        phase: Phase,
        spectating: bool,
        cfg: Physics,
    ) -> Option<Repeat> {
        let repeat = self.repeat.as_mut()?;
        if spectating || phase == Phase::Practice {
            self.repeat = None;
            return None;
        }
        if matches!(phase, Phase::Finished | Phase::Invalid) {
            repeat.held = repeat.held.saturating_add(1);
            return (repeat.held >= cfg.rate.ticks(repeat.delay)).then_some(Repeat {
                drill: true,
                held: 0,
                ..*repeat
            });
        }
        repeat.held = 0;
        None
    }
}
