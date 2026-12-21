use super::*;
use carve_sim::{
    MoveMode, TraceWorld,
    game::{MarkerKind, Pose},
};

const SAVE_LIMIT: usize = 15;

/// A location is a complete movement and trigger state. Pending delays
/// are relative to the copied map clock and do not age in storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaveInfo {
    pub stage: u16,
    pub speed: u32,
    pub elapsed_ns: u64,
    pub clocked: bool,
}
impl Runner {
    pub fn practice_elapsed(&self) -> Option<u64> {
        (self.phase() == Phase::Practice && self.timer.practice_clocked)
            .then_some(self.timer.practice_elapsed_ns)
    }

    fn clock_for_save(&self) -> Option<u64> {
        match self.phase() {
            Phase::Running | Phase::Ready => Some(self.timer.main.elapsed),
            Phase::Practice => self.practice_elapsed(),
            _ => None,
        }
    }

    fn relocate(&mut self, s: &Services<'_>) -> Result<()> {
        self.timer.relocate(
            s.course(self.track)?,
            s.physics(),
            &self.player,
            self.board.stage,
        )
    }

    pub fn saves(&self) -> impl ExactSizeIterator<Item = SaveInfo> + '_ {
        self.practice.stack.iter().map(|s| s.info)
    }
}
struct Save {
    info: SaveInfo,
    player: Player,
    io: MapState,
}

#[derive(Default)]
pub(super) struct Practice {
    stack: Vec<Save>,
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

    fn push(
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

    fn delete(&mut self, args: &str) -> Result<usize> {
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
        self.stack.remove(slot - 1);
        // Keep the selected save if it survived, otherwise select its successor or the new last.
        if slot <= self.selected {
            self.selected -= 1;
        }
        self.selected = self.selected.min(self.stack.len().saturating_sub(1));
        Ok(slot)
    }

    fn transfer(
        &mut self,
        delta: i32,
        number: Option<usize>,
    ) -> Result<(Player, MapState, SaveInfo)> {
        ensure!(!self.stack.is_empty(), "no saved locations");
        let index = if let Some(n) = number {
            ensure!((1..=self.stack.len()).contains(&n), "unknown save number");
            n - 1
        } else {
            (self.selected as i32 + delta).rem_euclid(self.stack.len() as i32) as usize
        };
        let save = self.stack.get(index).context("missing save")?;
        self.selected = index;
        Ok((save.player, save.io.clone(), save.info))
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
        .filter(|m| m.kind.is_destination() && names.iter().any(|name| name == &*m.name))
        .min_by_key(|m| m.kind == MarkerKind::Target)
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

fn from_replay(s: &Services<'_>, r: &mut Runner) -> Result<()> {
    use carve_sim::Vec3;
    let bot = r
        .watching
        .and_then(|slot| r.ghosts[slot].as_ref())
        .filter(|bot| bot.playback.is_some())
        .context("Watch a replay first")?;
    let pose = bot.pose;
    let cfg = s.physics();
    let mut player = Player {
        position: pose.position,
        pitch: pose.pitch,
        yaw: pose.yaw,
        ducked: pose.ducked,
        style: r.player.style,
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
    let io = bot
        .preview
        .as_deref()
        .cloned()
        .unwrap_or_else(|| s.initial_io());
    ensure!(
        safe(s, &player, &io),
        "Replay position obstructed. Step one tick and retry"
    );
    player.eye_height = cfg.body.view_limit(
        &s.map.world(&io),
        player.position,
        player.ducked,
        player.eye_height,
    );
    let elapsed = Time(bot.elapsed());
    let stage = r.hud_facts().stage;
    // back() saves the bookmark, resets input and advances the camera epoch.
    r.back();
    r.player = player;
    r.io = io;
    r.practice();
    r.timer.stage = stage;
    r.timer.restore_practice(Some(elapsed.0));
    r.relocate(s)?;
    if r.practice.stack.len() < SAVE_LIMIT {
        r.practice
            .push(r.player, &r.io, r.timer.stage, r.practice_elapsed())?;
        r.tools_changed();
        let n = r.practice.counts().0;
        r.notice(format_args!(
            "Practice from replay • {elapsed} (saved CP #{n}/{SAVE_LIMIT})"
        ));
    } else {
        r.notice(format_args!("Practice from replay • {elapsed} (checkpoints full {SAVE_LIMIT}/{SAVE_LIMIT} — delete one to save)"));
    }
    Ok(())
}

pub(super) struct PracticeCommands;
impl Plugin for PracticeCommands {
    fn on_command(&mut self, s: &mut Services<'_>, r: &mut Runner, cmd: Command<'_>) -> Result<()> {
        if cmd.action == Action::Noclip && !cmd.args.is_empty() {
            let mut words = cmd.args.split_ascii_whitespace();
            let first = words.next().unwrap_or_default();
            let valid = first.eq_ignore_ascii_case("triggers")
                || first.eq_ignore_ascii_case("trigger")
                || first.eq_ignore_ascii_case("tp");
            ensure!(valid, "Usage: !noclip [triggers [on|off]]");
            let next = match words.next() {
                None => !r.noclip_triggers,
                Some(v) if words.next().is_none() => match v.to_ascii_lowercase().as_str() {
                    "on" | "1" | "true" => true,
                    "off" | "0" | "false" => false,
                    _ => bail!("Usage: !noclip [triggers [on|off]]"),
                },
                _ => bail!("Usage: !noclip [triggers [on|off]]"),
            };
            r.noclip_triggers = next;
            if r.player.mode == MoveMode::Noclip {
                r.io.set_noclip_triggers(true, next);
            }
            r.notice(format_args!(
                "Noclip triggers {}",
                if next { "on" } else { "off" }
            ));
            return Ok(());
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
        ensure!(checkpoint || !r.live(), "Leave spectate with !spec or !r");
        if r.watching() && !checkpoint {
            ensure!(
                cmd.action == Action::Practice
                    && cmd.args.is_empty()
                    && s.setup().features.practice,
                "Leave replay with !spec or !p"
            );
            return from_replay(s, r);
        }
        r.tools_changed();
        match cmd.action {
            Action::Save => {
                let mut p = r.player;
                let mut io = r.io.clone();
                if p.mode == MoveMode::Noclip {
                    ensure!(safe(s, &p, &io), "choose a clear save position");
                    p.mode = MoveMode::Walk;
                    p.velocity = carve_sim::Vec3::ZERO;
                }
                io.noclip_ignore_triggers = false;
                let elapsed = r.clock_for_save();
                r.practice.push(p, &io, r.timer.stage, elapsed)?;
                let n = r.practice.counts().1;
                r.notice(format_args!("Saved location {n}"));
            }
            Action::DeleteSave => {
                let slot = r.practice.delete(cmd.args)?;
                let remaining = r.practice.stack.len();
                r.notice(format_args!(
                    "Deleted location {slot} ({remaining}/{SAVE_LIMIT})"
                ));
            }
            Action::ClearSaves => {
                r.practice.clear();
                r.notice(format_args!("Saved locations cleared"));
            }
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
                let (player, io, saved) = r.practice.transfer(delta, n)?;
                // Invalid selections leave the spectator and their camera alone.
                r.back();
                r.player = player;
                r.io = io;
                r.inputs.restart();
                r.view_epoch = r.view_epoch.wrapping_add(1);
                r.practice();
                r.timer.stage = saved.stage;
                r.timer
                    .restore_practice(saved.clocked.then_some(saved.elapsed_ns));
                r.relocate(s)?;
                let (i, len) = r.practice.counts();
                r.notice(format_args!("Practice • location {i}/{len}"));
            }
            Action::Noclip => {
                let active = r.player.mode != MoveMode::Noclip;
                if !active {
                    ensure!(safe(s, &r.player, &r.io), "inside solid geometry");
                }
                r.player.mode = if active {
                    MoveMode::Noclip
                } else {
                    MoveMode::Walk
                };
                if active {
                    r.player.velocity = carve_sim::Vec3::ZERO;
                } else if r.player.velocity.is_finite() {
                    let limit = carve_sim::Vec3::splat(s.physics().max_velocity);
                    r.player.velocity = r.player.velocity.clamp(-limit, limit);
                } else {
                    r.player.velocity = carve_sim::Vec3::ZERO;
                }
                r.player.base_velocity = carve_sim::Vec3::ZERO;
                r.player.base_active = false;
                r.player.ground = None;
                if !active {
                    let cfg = s.physics();
                    let limit = cfg.body.view_limit(
                        &s.map.world(&r.io),
                        r.player.position,
                        r.player.ducked && !r.player.ducking,
                        r.player.eye_height,
                    );
                    r.player.eye_height = if r.player.ducking {
                        r.player.eye_height.min(limit)
                    } else {
                        limit
                    };
                }
                r.io.set_noclip_triggers(active, r.noclip_triggers);
                r.inputs.restart();
                r.practice();
                r.relocate(s)?;
                if active && !r.noclip_triggers {
                    r.notice(format_args!("Noclip on (triggers off) • practice"));
                } else {
                    r.notice(format_args!(
                        "Noclip {} • practice",
                        if active { "on" } else { "off" }
                    ));
                }
            }
            Action::Practice => {
                if r.stance() == Stance::Practice {
                    r.restart(s, r.track)?;
                    r.notice(format_args!("Practice off • run reset"));
                } else {
                    let elapsed = r.clock_for_save();
                    let stats = r.timer.main.stats;
                    r.practice();
                    r.relocate(s)?;
                    if r.timer.in_start && r.player.mode != MoveMode::Noclip {
                        r.timer.restore_practice(Some(0));
                    } else {
                        r.timer.restore_practice(elapsed);
                        r.timer.main.stats = stats;
                    }
                    r.notice(format_args!("Practice on"));
                }
            }
            Action::End => {
                let end = s
                    .course(r.track)?
                    .zones
                    .iter()
                    .find(|z| z.kind == carve_db::ZoneKind::Finish)
                    .context("no finish zone")?;
                let pose = Pose {
                    position: end.bounds.center(),
                    ..Pose::default()
                };
                transfer(s, r, pose, "finish")?;
            }
            _ => bail!("unknown practice command"),
        }
        Ok(())
    }
}

pub(super) fn stage(s: &Services<'_>, r: &mut Runner, stage: u16, branch: u16) -> Result<()> {
    ensure!(
        s.setup().features.practice,
        "No timed stage or practice disabled"
    );
    ensure!(!r.live(), "Leave spectate with !spec or !r");
    ensure!(!r.watching(), "Leave replay with !spec or !p");
    let course = s.course(r.track)?;
    let pose = if branch != 0 || (course.stages > 0 && stage <= course.stages + 1) {
        course.stage_spawn(stage, branch)?
    } else {
        stage_pose(s, r, stage)?
    };
    transfer(s, r, pose, "stage")?;
    r.timer.stage = stage;
    Ok(())
}

fn transfer(s: &Services<'_>, r: &mut Runner, pose: Pose, label: &str) -> Result<()> {
    let io = s.initial_io();
    let mut player = pose.spawn();
    player.style = r.player.style;
    ensure!(safe(s, &player, &io), "Destination obstructed");
    r.player = player;
    r.io = io;
    r.inputs.restart();
    r.view_epoch = r.view_epoch.wrapping_add(1);
    r.practice();
    r.relocate(s)?;
    r.notice(format_args!("Practice • {label} teleport"));
    Ok(())
}

/// A shorthand stage selection keeps its first legitimate ranked attempt.
/// Explicit drills and automatic retries never write to the board.
#[derive(Clone, Copy)]
pub(super) struct Repeat {
    pub drill: bool,
    held: u32,
}
impl Repeat {
    pub fn fresh(drill: bool) -> Self {
        Self { drill, held: 0 }
    }
}
pub(super) fn repeat(s: &mut Services<'_>, r: &mut Runner, args: &str, drill: bool) -> Result<()> {
    let (stage, branch) = courses::gate_id(args)?;
    ensure!(stage > 0, "Stage numbers start at 1");
    let previous = r.board;
    r.start(s, r.track, stage, branch)?;
    r.repeat = Some(Repeat::fresh(drill));
    if previous != r.board {
        r.ranks(s)?;
    }
    r.notice(format_args!(
        "Stage {stage}  •  {}  •  !m to exit",
        if drill {
            "practice repeat"
        } else {
            "timed, then practice repeats"
        }
    ));
    Ok(())
}
pub(super) fn retry(s: &Services<'_>, r: &mut Runner) -> Result<bool> {
    let Some(mut repeat) = r.repeat else {
        return Ok(false);
    };
    if r.watching() || r.phase() == Phase::Practice {
        r.repeat = None;
        return Ok(false);
    }
    if matches!(r.phase(), Phase::Finished | Phase::Invalid) {
        repeat.held += 1;
        if repeat.held >= s.physics().rate.ticks(1.5) {
            let stage = r.board.stage;
            r.restart(s, r.track)?;
            r.repeat = Some(Repeat {
                drill: true,
                held: 0,
            });
            r.notice(format_args!("Practice  •  Stage {stage}  •  !m to exit"));
            return Ok(true);
        }
    } else {
        repeat.held = 0;
    }
    r.repeat = Some(repeat);
    Ok(false)
}
