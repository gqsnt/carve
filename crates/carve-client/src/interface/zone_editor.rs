//! Drafts live entirely on the client. Only Save uses an ordered command.
//! The received course remains the authority for prediction and F8.
use super::*;
use carve_net::NoticeTone;
use carve_plugins::{command::Action, courses};
use carve_sim::{
    Bounds, TraceWorld, Vec3,
    game::{Pose, Zone, ZoneKind},
};
use std::fmt::Write;

const FACES: [&str; 6] = ["-x", "+x", "-y", "+y", "-z", "+z"];
fn parse_face(arg: &str) -> Result<usize> {
    FACES
        .iter()
        .position(|f| f.eq_ignore_ascii_case(arg))
        .context("Choose +x -x +y -y +z or -z")
}
fn facing(direction: Vec3) -> usize {
    let axis = direction.abs().max_position();
    2 * axis + usize::from(direction[axis] < 0.)
}
fn snap(point: Vec3, grid: u16) -> Vec3 {
    let grid = f32::from(grid);
    (point / grid).round() * grid
}
fn corners(a: Vec3, b: Vec3) -> Bounds {
    let min = a.min(b);
    let dz = (a.z - b.z).abs();
    let height = if dz < 1. { 144. } else { dz.clamp(32., 4096.) };
    Bounds::new(min, a.max(b).with_z(min.z + height))
}
fn valid_box(b: Bounds) -> Result<()> {
    let size = b.max - b.min;
    ensure!(
        b.valid()
            && b.min.abs().max(b.max.abs()).max_element() < 1e6
            && size.min_element() >= 16.
            && size.max_element() <= 32768.,
        "Each side must be 16 to 32768 units"
    );
    Ok(())
}
fn resize(b: Bounds, face: usize, units: f32) -> Result<Bounds> {
    let mut next = b;
    if face.is_multiple_of(2) {
        next.min[face / 2] -= units;
    } else {
        next.max[face / 2] += units;
    }
    valid_box(next)?;
    Ok(next)
}

fn write_compact(w: &mut impl Write, v: f32) -> std::fmt::Result {
    let v = if v.abs() < 1e-4 {
        0.0_f64
    } else {
        f64::from(v)
    };
    let scaled = (v * 1000.0).round() as i64;
    if scaled == 0 {
        return w.write_str("0");
    }
    if scaled < 0 {
        w.write_char('-')?;
    }
    let abs = scaled.unsigned_abs();
    let whole = abs / 1000;
    let mut frac = (abs % 1000) as u16;
    if frac == 0 {
        return write!(w, "{whole}");
    }
    let mut width = 3usize;
    while frac.is_multiple_of(10) {
        frac /= 10;
        width -= 1;
    }
    write!(w, "{whole}.{frac:0width$}")
}

/// Format positive speed limits / physical clamps without ever rounding a
/// positive `> 0` value down to `"0"` (which would disable the clamp).
fn write_limit(w: &mut impl Write, v: f32) -> std::fmt::Result {
    if !v.is_finite() || v <= 0.0 {
        return w.write_str("0");
    }
    if v >= 0.0005 {
        return write_compact(w, v);
    }
    if v >= 1e-6 {
        let mut frac = ((f64::from(v) * 1_000_000.0).round() as u64).max(1);
        let mut width = 6usize;
        while frac.is_multiple_of(10) {
            frac /= 10;
            width -= 1;
        }
        return write!(w, "0.{frac:0width$}");
    }
    write!(w, "{v:.3e}")
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Stage {
    First,
    Second(Vec3),
    Locked,
}
#[derive(Clone, Copy)]
pub(crate) struct Draft {
    pub zone: Zone,
    pub stage: Stage,
    fixed: Option<usize>,
}
impl Draft {
    fn place(&mut self, point: Vec3, first: bool) -> Result<()> {
        if first {
            self.stage = Stage::Second(point);
            self.zone.bounds = Bounds::point(point);
        } else {
            let Stage::Second(p1) = self.stage else {
                anyhow::bail!("Place corner 1 first")
            };
            let bounds = corners(p1, point);
            valid_box(bounds)?;
            self.zone.bounds = bounds;
            self.stage = Stage::Locked;
        }
        Ok(())
    }
    fn command(self) -> Result<Text> {
        ensure!(self.stage == Stage::Locked, "Place both corners first");
        let z = self.zone;
        valid_box(z.bounds)?;
        z.validate()?;
        let name = match z.kind {
            ZoneKind::Start => "start",
            ZoneKind::Finish => "end",
            ZoneKind::Checkpoint => "cp",
            ZoneKind::Stage => "stage",
            ZoneKind::AntiPrespeed => "antiprespeed",
            ZoneKind::AutoBhop => "autobhop",
            ZoneKind::NoBhop => "nobhop",
        };
        let mut line = Text::new();
        let mut build = || -> std::fmt::Result {
            write!(line, "!zone box {name}")?;
            if z.number != 0
                || z.branch != 0
                || !matches!(z.kind, ZoneKind::Start | ZoneKind::Finish)
            {
                write!(line, " {}", z.number)?;
                if z.branch != 0 {
                    write!(line, ".{}", z.branch)?;
                }
            }
            for p in [z.bounds.min, z.bounds.max] {
                for c in [p.x, p.y, p.z] {
                    line.write_char(' ')?;
                    write_compact(&mut line, c)?;
                }
            }
            if let Some(pose) = z.spawn {
                let p = pose.position;
                line.write_str(" spawn")?;
                for c in [p.x, p.y, p.z, pose.yaw] {
                    line.write_char(' ')?;
                    write_compact(&mut line, c)?;
                }
            }
            if matches!(z.kind, ZoneKind::Start | ZoneKind::AntiPrespeed) {
                line.write_str(" limit ")?;
                write_limit(&mut line, z.speed_limit)?;
                line.write_char('/')?;
                write_limit(&mut line, z.meta.phys_clamp)?;
            }
            write!(line, " track {}", z.track)
        };
        if let Some(p) = z.spawn {
            ensure!(
                z.bounds.contains(p.position),
                "Move the spawn inside the box"
            );
        }

        build().context("Zone command exceeds the network text limit")?;
        Ok(line)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingSelect {
    track: u16,
    kind: ZoneKind,
    number: u16,
    branch: u16,
    numbered: bool,
    extra: bool,
    remaining: Duration,
}

fn find_zone(
    zones: &[Zone],
    track: u16,
    kind: ZoneKind,
    number: u16,
    branch: u16,
    numbered: bool,
    extra: bool,
) -> Option<Zone> {
    zones
        .iter()
        .find(|z| z.volume() == (track, kind, number, branch))
        .or_else(|| {
            let mut same = zones
                .iter()
                .filter(|z| z.kind == kind && !numbered && !extra);
            let only = same.next()?;
            same.next().is_none().then_some(only)
        })
        .map(|z| Zone { brush: 0, ..*z })
}

pub struct Editor {
    draft: Option<Draft>,
    pending_select: Option<PendingSelect>,
    history: VecDeque<Draft>,
    pub(crate) snap: u16,
    pub(crate) step: u16,
    waiting: Option<Duration>,
    save_gen: Option<(u16, u32)>,
    stale_zones: Option<(u16, u32)>,
    aim: Option<Vec3>,
    face: usize,
}
impl Default for Editor {
    fn default() -> Self {
        Self {
            draft: None,
            pending_select: None,
            history: VecDeque::new(),
            snap: 4,
            step: 16,
            waiting: None,
            save_gen: None,
            stale_zones: None,
            aim: None,
            face: 0,
        }
    }
}

pub(crate) fn local(word: &str) -> bool {
    matches!(
        word,
        "new"
            | "select"
            | "p1"
            | "p2"
            | "snap"
            | "step"
            | "face"
            | "grow"
            | "shrink"
            | "limit"
            | "spawn"
            | "undo"
            | "cancel"
            | "save"
    )
}

impl Editor {
    pub fn active(&self) -> bool {
        self.draft.is_some()
    }
    pub fn locked(&self) -> bool {
        self.draft.is_some_and(|d| d.stage == Stage::Locked)
    }
    pub(crate) fn saving(&self) -> bool {
        self.waiting.is_some()
    }
    pub(crate) fn face_name(&self) -> &'static str {
        FACES[self.face]
    }
    pub(crate) fn preview(&self) -> Option<(Draft, usize)> {
        let mut d = self.draft?;
        match d.stage {
            Stage::First => d.zone.bounds = Bounds::point(self.aim?),
            Stage::Second(p) => {
                d.zone.bounds = self.aim.map_or(Bounds::point(p), |q| corners(p, q))
            }
            Stage::Locked => {}
        }
        Some((d, self.face))
    }
    fn clear(&mut self) {
        self.history.clear();
        self.draft = None;
        self.pending_select = None;
        self.waiting = None;
        self.save_gen = None;
        self.aim = None;
    }
    fn zones_fresh(&mut self, g: &Game, track: u16) -> bool {
        let current = g.zones_generation();
        if let Some((_, epoch)) = self.stale_zones
            && current != Some(epoch)
        {
            self.stale_zones = None;
        }
        g.zones_ready(track) && current.is_none_or(|epoch| self.stale_zones != Some((track, epoch)))
    }
    fn push(&mut self, d: Draft) {
        if let Some(old) = self.draft.replace(d) {
            if self.history.len() == 64 {
                self.history.pop_front();
            }
            self.history.push_back(old);
        }
    }
    fn aim(&mut self, g: &Game, replace_first: bool) {
        let Some(d) = self.draft else { return };
        let cam = g.camera(1., 90.);
        let front = cam.axes().0;
        self.face = d.fixed.unwrap_or_else(|| facing(front));
        if d.stage != Stage::Locked || replace_first {
            self.aim = g.map_state().and_then(|io| {
                let tr = g.arena.map.world(io).trace(
                    cam.eye,
                    cam.eye + front * 32768.,
                    Bounds::point(Vec3::ZERO),
                    carve_sim::PLAYER_SOLID,
                );
                (tr.hit() && !tr.start_solid && tr.end.is_finite()).then(|| snap(tr.end, self.snap))
            });
        }
    }
    pub(super) fn notice(&mut self, line: &str, tone: NoticeTone, current_gen: Option<u32>) {
        if self.waiting.is_none() {
            return;
        }
        if matches!(tone, NoticeTone::Error | NoticeTone::Critical) {
            self.waiting = None;
            self.save_gen = None;
        } else if tone == NoticeTone::Reply
            && let Some(d) = self.draft
        {
            let z = d.zone;
            let mut saved = Text::new();
            let _ = write!(
                saved,
                "Saved {:?} {} on track {}.",
                z.kind, z.number, z.track
            );
            let mut unchanged = Text::new();
            let _ = write!(
                unchanged,
                "Unchanged {:?} {} on track {}.",
                z.kind, z.number, z.track
            );
            if line.starts_with(saved.as_str()) {
                if let Some((track, epoch)) = self.save_gen.take()
                    && current_gen == Some(epoch)
                {
                    self.stale_zones = Some((track, epoch));
                }
                self.clear();
            } else if line.starts_with(unchanged.as_str()) {
                self.clear();
            }
        }
    }
    fn begin(
        &mut self,
        g: &mut Game,
        select: bool,
        mut args: std::str::SplitAsciiWhitespace<'_>,
    ) -> Result<()> {
        ensure!(
            g.view.hud.watching.is_none() && g.features().zones,
            "Leave replay or spectate before editing"
        );
        let kind = courses::zone_kind(args.next().context("Choose a zone kind")?)?;
        let numbered = kind.movement() || matches!(kind, ZoneKind::Stage | ZoneKind::Checkpoint);
        // Preserve the short form "start [track]". Additional starts and
        // finishes are unambiguous when both ID and track are present.
        let extra = args.clone().count() > 1 && args.clone().next() != Some("track");
        let (number, branch) = if numbered || extra {
            let pair = courses::gate_id(args.next().context("Choose a zone number")?)?;
            ensure!(!numbered || pair.0 != 0, "Zone numbers start at 1");
            pair
        } else {
            (0, 0)
        };
        let track = match args.next() {
            Some("track") => args.next().context("Missing track")?.parse()?,
            Some(t) => t.parse()?,
            None => g.view.hud.track,
        };
        ensure!(
            args.next().is_none(),
            "Expected kind, number if needed, and optional track"
        );
        let (zone, stage) = if select {
            g.request_zones_for(track)?;
            if !self.zones_fresh(g, track) {
                self.clear();
                self.pending_select = Some(PendingSelect {
                    track,
                    kind,
                    number,
                    branch,
                    numbered,
                    extra,
                    remaining: Duration::from_secs(5),
                });
                return Ok(());
            }
            let z = find_zone(
                g.zones_for(track),
                track,
                kind,
                number,
                branch,
                numbered,
                extra,
            )
            .context("Zone not found. On a Hub, switch to its track first")?;
            (z, Stage::Locked)
        } else {
            let speed_limit = if kind == ZoneKind::Start { 350. } else { 0. };
            let mut zone = Zone {
                track,
                kind,
                number,
                branch,
                brush: 0,
                bounds: Bounds::point(Vec3::ZERO),
                meta: Default::default(),
                spawn: None,
                speed_limit,
            };
            zone.meta.phys_clamp = courses::start_cap(g.physics, g.mode(), speed_limit);
            (zone, Stage::First)
        };
        self.clear();
        self.draft = Some(Draft {
            zone,
            stage,
            fixed: None,
        });
        Ok(())
    }
    fn apply(&mut self, g: &mut Game, args: &str) -> Result<()> {
        let mut words = args.split_ascii_whitespace();
        let word = words.next().context("Missing edit")?;
        if word == "cancel" {
            self.clear();
            return Ok(());
        }
        ensure!(!self.saving(), "Waiting for the server to confirm the edit");
        if matches!(word, "new" | "select") {
            return self.begin(g, word == "select", words);
        }
        let arg = words.next();
        let units = words.next();
        ensure!(
            words.next().is_none() && (units.is_none() || matches!(word, "grow" | "shrink")),
            "Unexpected edit argument"
        );
        if matches!(word, "snap" | "step") {
            let n = arg.context("Choose a grid or step")?.parse()?;
            if word == "snap" {
                ensure!(matches!(n, 1 | 4 | 8 | 16), "Snap to 1, 4, 8 or 16");
                self.snap = n;
            } else {
                ensure!(matches!(n, 1 | 4 | 16 | 64), "Step by 1, 4, 16 or 64");
                self.step = n;
            }
            return Ok(());
        }
        self.aim(g, word == "p1");
        let mut d = self.draft.context("Use !zone new or !zone select first")?;
        match word {
            "p1" | "p2" => {
                let at = match arg {
                    Some("feet") => snap(g.view.player.position, self.snap),
                    None => self.aim.context("Aim at a surface or use feet")?,
                    _ => anyhow::bail!("Use p1 or p2 with optional feet"),
                };
                d.place(at, word == "p1")?;
            }
            "face" => {
                d.fixed = match arg {
                    None | Some("auto") => None,
                    Some(f) => Some(parse_face(f)?),
                }
            }
            "grow" | "shrink" => {
                ensure!(d.stage == Stage::Locked, "Place both corners first");
                let face = arg.map(parse_face).transpose()?.unwrap_or(self.face);
                let step = units
                    .map(str::parse::<f32>)
                    .transpose()?
                    .unwrap_or(f32::from(self.step));
                ensure!(
                    step > 0. && step <= 32768.,
                    "Choose a positive resize amount"
                );
                d.zone.bounds = resize(
                    d.zone.bounds,
                    face,
                    if word == "grow" { step } else { -step },
                )?;
                if arg.is_some() {
                    d.fixed = Some(face);
                }
            }
            "limit" => {
                ensure!(
                    matches!(d.zone.kind, ZoneKind::Start | ZoneKind::AntiPrespeed),
                    "Limits require Start or AntiPrespeed"
                );
                (d.zone.speed_limit, d.zone.meta.phys_clamp) =
                    courses::limits(arg.context("Use !zone limit timer[/clamp]")?)?;
            }
            "spawn" if arg == Some("clear") => d.zone.spawn = None,
            "spawn" if arg.is_none() => {
                ensure!(
                    d.stage == Stage::Locked && !d.zone.kind.movement(),
                    "Finish a timing box first"
                );
                let position = g.view.player.position;
                ensure!(d.zone.bounds.contains(position), "Stand inside the zone");
                let world = g.arena.map.world(g.map_state().context("No active map")?);
                ensure!(
                    !world
                        .trace(
                            position,
                            position,
                            g.physics.body.hull(false),
                            carve_sim::PLAYER_SOLID
                        )
                        .hit(),
                    "Choose a clear spawn"
                );
                d.zone.spawn = Some(Pose {
                    position,
                    pitch: 0.,
                    yaw: g.controls.look()[1],
                });
            }
            "undo" if arg.is_none() => {
                self.draft = Some(self.history.pop_back().context("Nothing to undo")?);
                return Ok(());
            }
            "save" if arg.is_none() => {
                let line = d.command()?;
                ensure!(g.enqueue(&line), "Command queue is full");
                let changed = g
                    .zones_for(d.zone.track)
                    .iter()
                    .find(|z| z.volume() == d.zone.volume())
                    .is_none_or(|old| {
                        old.bounds != d.zone.bounds
                            || old.spawn != d.zone.spawn
                            || old.speed_limit != d.zone.speed_limit
                            || old.meta.phys_clamp != d.zone.meta.phys_clamp
                    });
                self.save_gen = changed
                    .then(|| g.zones_generation().map(|epoch| (d.zone.track, epoch)))
                    .flatten();
                self.waiting = Some(Duration::from_secs(10));
                return Ok(());
            }
            _ => anyhow::bail!("Invalid zone edit"),
        }
        self.push(d);
        Ok(())
    }
}
impl Interface {
    /// Called only after ranked command protection has accepted the intent.
    pub fn edit_zone(&mut self, game: &mut Game, line: &str) -> bool {
        let Some(cmd) = Text::from(line).ok().and_then(SessionCommand::parse) else {
            return false;
        };
        self.edit_zone_command(game, &cmd)
    }
    pub fn edit_zone_command(&mut self, game: &mut Game, cmd: &SessionCommand) -> bool {
        if cmd.action() != Action::Zone
            || !cmd
                .args()
                .split_ascii_whitespace()
                .next()
                .is_some_and(local)
        {
            return false;
        }
        match self.zone.apply(game, cmd.args()) {
            Ok(()) => self.zone_changed(game),
            Err(e) => self.message(&e.to_string()),
        }
        self.zone.aim(game, false);
        true
    }
    pub fn zone_key(&mut self, game: &mut Game, key: KeyCode) -> bool {
        if !self.zone_focused(game) {
            return false;
        }
        let cmd = match key {
            KeyCode::Escape => "!zone cancel",
            KeyCode::Equal | KeyCode::NumpadAdd if self.zone.locked() => "!zone grow",
            KeyCode::Minus | KeyCode::NumpadSubtract if self.zone.locked() => "!zone shrink",
            _ => return false,
        };
        self.edit_zone(game, cmd)
    }
    pub fn zone_click(&mut self, game: &mut Game) -> bool {
        if !self.zone_focused(game) {
            return false;
        }
        let Some(d) = self.zone.draft else {
            return false;
        };
        match d.stage {
            Stage::First => self.edit_zone(game, "!zone p1"),
            Stage::Second(_) => self.edit_zone(game, "!zone p2"),
            Stage::Locked => true,
        }
    }
    pub(super) fn update_zone(&mut self, game: &Game, delta: Duration) {
        if game.view.hud.watching.is_some() {
            self.zone.clear();
            return;
        }
        if let Some(mut pending) = self.zone.pending_select {
            let ready = if self.zone.zones_fresh(game, pending.track) {
                true
            } else {
                pending.remaining = pending.remaining.saturating_sub(delta);
                if pending.remaining.is_zero() {
                    self.zone.stale_zones.take().is_some() && game.zones_ready(pending.track)
                } else {
                    self.zone.pending_select = Some(pending);
                    false
                }
            };
            if ready {
                self.zone.pending_select = None;
                if let Some(zone) = find_zone(
                    game.zones_for(pending.track),
                    pending.track,
                    pending.kind,
                    pending.number,
                    pending.branch,
                    pending.numbered,
                    pending.extra,
                ) {
                    self.zone.draft = Some(Draft {
                        zone,
                        stage: Stage::Locked,
                        fixed: None,
                    });
                } else {
                    self.message("Zone not found. On a Hub, switch to its track first");
                }
            } else if pending.remaining.is_zero() {
                self.zone.pending_select = None;
                self.message("Zone not found. On a Hub, switch to its track first");
            }
        }
        self.zone.aim(game, false);
        if let Some(time) = self.zone.waiting.as_mut() {
            *time = time.saturating_sub(delta);
            if time.is_zero() {
                self.zone.waiting = None;
                self.zone.save_gen = None;
                self.message("No confirmation yet. Check the course before retrying.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_server::{Arena, Local, Server};
    use carve_sim::{Mode, Physics};

    fn arena() -> Result<std::sync::Arc<Arena>> {
        let dir = crate::test_level::directory()?;
        let path = dir.join("bhop_zone.bsp");
        std::fs::write(&path, crate::test_level::floor())?;
        let arena = Arena::open(&path, None)?;
        std::fs::remove_dir_all(dir)?;
        Ok(arena)
    }

    fn session() -> Result<Game> {
        let server = Server::practice(arena()?, Physics::BHOP, Mode::Bhop, None, None)?;
        Game::local(Local::new(server, "Editor")?, Default::default())
    }

    #[test]
    fn corner_grid_height_and_all_six_faces() -> Result<()> {
        let a = snap(Vec3::new(61.7, -34.2, 0.2), 4);
        let b = snap(Vec3::new(-29., 60.1, 1.), 4);
        let bounds = corners(a, b);
        assert_eq!(
            bounds,
            Bounds::new(Vec3::new(-28., -36., 0.), Vec3::new(60., 60., 144.))
        );
        assert_eq!(corners(a, b.with_z(8.)).max.z, 32.);
        assert_eq!(corners(a, b.with_z(8192.)).max.z, 4096.);
        for (face, name) in FACES.iter().enumerate() {
            assert_eq!(parse_face(name)?, face);
            let dir = Vec3::AXES[face / 2] * if face.is_multiple_of(2) { 1. } else { -1. };
            assert_eq!(facing(dir), face);
            let grown = resize(bounds, face, 16.)?;
            assert_eq!(grown.center(), bounds.center() - dir * 8.);
            assert_eq!(resize(grown, face, -16.)?, bounds);
            assert!(resize(bounds, face, -144.).is_err());
        }
        Ok(())
    }

    #[test]
    fn draft_retargeting_failed_save_and_bounded_undo() -> Result<()> {
        let mut game = session()?;
        let mut editor = Editor::default();
        for cmd in ["new cp 3.2 1", "snap 1", "p1 feet"] {
            editor.apply(&mut game, cmd)?;
        }
        assert!(editor.apply(&mut game, "p2 feet").is_err());
        game.view.player.position = Vec3::new(65.5, 127.9, 1.);
        editor.apply(&mut game, "p2 feet")?;
        assert_eq!(
            editor.draft.context("draft")?.command()?.as_str(),
            "!zone box cp 3.2 0 0 1 66 128 145 track 1"
        );
        assert!(editor.apply(&mut game, "limit 450").is_err());
        for _ in 0..76 {
            editor.apply(&mut game, "grow +z 1")?;
        }
        assert_eq!(editor.history.len(), 64);
        editor.apply(&mut game, "save")?;
        editor.notice("Saved Start 0 on track 1.", NoticeTone::Reply, None);
        assert!(editor.saving());
        assert!(editor.apply(&mut game, "undo").is_err());
        editor.notice("No permission", NoticeTone::Error, None);
        assert!(editor.active() && !editor.saving());
        editor.apply(&mut game, "undo")?;
        assert_eq!(editor.draft.context("box")?.zone.bounds.max.z, 220.);
        game.controls.aim(89., 0.);
        editor.apply(&mut game, "p1")?;
        assert!(matches!(
            editor.draft.context("restart")?.stage,
            Stage::Second(_)
        ));
        Ok(())
    }

    #[test]
    fn zone_draft_only_accepts_captured_play_and_blur_clears_held_input() -> Result<()> {
        use crate::input::{InputOwner, Key};
        use ClientModal::*;
        let mut game = session()?;
        let mut ui = Interface::default();
        for modal in [Play, Lobby, Studio, Console, Chat] {
            ui.open(&mut game, Play);
            let epoch = game.action_epoch();
            assert!(ui.edit_zone(&mut game, "!zone new start"));
            assert_ne!(game.action_epoch(), epoch);
            game.controls.key(Key::code(KeyCode::KeyW), true);
            assert_ne!(game.controls.buttons(), 0);
            game.controls.key(Key::code(KeyCode::Tab), true);
            assert_eq!(game.controls.owner(), InputOwner::Peek);
            assert!(!ui.zone_click(&mut game));
            game.controls.unlock_scores();
            if modal != Play {
                ui.open(&mut game, modal);
            }
            assert!(!ui.zone_key(&mut game, KeyCode::Escape));
            assert!(!ui.zone_click(&mut game));
            ui.blur(&mut game);
            assert!(!game.controls.scores());
            assert_eq!(game.controls.buttons(), 0);
            ui.open(&mut game, Play);
            assert_eq!(game.controls.buttons(), 0);
            assert!(ui.zone_key(&mut game, KeyCode::Escape));
            assert!(!ui.zone.active());
        }
        Ok(())
    }

    #[test]
    fn two_click_save_select_undo_cancel_and_server_ack() -> Result<()> {
        let mut g = session()?;
        let mut ui = Interface::default();
        assert!(!ui.zone_key(&mut g, KeyCode::Equal));
        assert!(!ui.zone_click(&mut g));
        assert!(ui.edit_zone(&mut g, "!zone new start"));
        g.controls.aim(45., -135.);
        assert!(ui.zone_click(&mut g));
        let Stage::Second(p1) = ui.zone.draft.context("draft")?.stage else {
            anyhow::bail!("no first corner")
        };
        assert_eq!(p1, Vec3::new(-44., -44., 0.));
        g.controls.aim(45., 45.);
        ui.update(&g, Duration::ZERO);
        let preview = ui.zone.preview().context("preview")?.0.zone;
        assert_eq!(preview.bounds, corners(p1, -p1));
        assert!(ui.zone_click(&mut g));
        assert_eq!(ui.zone.draft.context("locked")?.zone.bounds, preview.bounds);
        for cmd in [
            "face -y",
            "step 4",
            "grow",
            "undo",
            "limit 320/250",
            "spawn",
        ] {
            ui.zone.apply(&mut g, cmd)?;
        }
        let draft = ui.zone.draft.context("draft")?;
        assert_eq!(
            draft.command()?.as_str(),
            "!zone box start -44 -44 0 44 44 144 spawn 0 0 1 45 limit 320/250 track 0"
        );
        ui.zone.apply(&mut g, "save")?;
        assert!(ui.zone.saving() && g.zones().is_empty());
        ui.zone
            .notice("Saved Start 0 on track 0.", NoticeTone::Plain, None);
        assert!(ui.zone.saving());
        g.tick()?;
        ui.update(&g, Duration::from_millis(10));
        assert!(!ui.zone.active());
        assert_eq!(g.zones(), &[draft.zone]);
        ui.zone.apply(&mut g, "select start")?;
        assert!(ui.zone_key(&mut g, KeyCode::NumpadAdd));
        assert_ne!(ui.zone.draft.context("selected")?.zone, draft.zone);
        assert!(ui.zone_key(&mut g, KeyCode::Escape));
        assert!(!ui.zone.active());
        assert_eq!(g.zones(), &[draft.zone]);
        assert!(!ui.zone_key(&mut g, KeyCode::NumpadAdd));
        Ok(())
    }

    #[test]
    fn signed_box_save_resize_and_delete_reach_the_other_slot() -> Result<()> {
        use carve_net::{HubTrust, Remote, auth};
        use carve_server::ServerRuntime;
        use std::{thread, time::Instant};

        let level = arena()?;
        let mut server = Server::practice(level.clone(), Physics::BHOP, Mode::Bhop, None, None)?;
        let issuer = auth::Issuer::generate()?;
        server.auth.issuer = issuer.public_key();
        let mut hub = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
        let addr = hub.local_addr()?;
        let trust = HubTrust::Pinned(vec![hub.public_key()]);
        let mut join = |id, name: &str| -> Result<Game> {
            let ticket = issuer.mint(id, "test", name, "dev", "carve", auth::now() + 60)?;
            let start = Instant::now();
            let remote = thread::scope(|s| -> Result<_> {
                let worker = s.spawn(|| {
                    Remote::connect_as(
                        addr,
                        name,
                        level.identity,
                        &level.map,
                        Some(&ticket),
                        &trust,
                        || start.elapsed() < Duration::from_secs(5),
                    )
                    .context("signed join")
                });
                while !worker.is_finished() {
                    hub.poll()?;
                    thread::yield_now();
                }
                worker.join().ok().context("join thread")?
            })?;
            let mut game = Game::remote(level.clone(), remote, Default::default());
            game.request_zones()?;
            Ok(game)
        };
        // The observer's slot is processed before the editor on a fixed tick.
        let mut other = join(1, "Viewer")?;
        let mut editor = join(2, "Mapper")?;
        let world = hub.landing_mut().context("landing")?;
        let id = world.session(1).context("mapper")?.runner.id;
        world.set_owners(&[id.0])?;
        let mut ui = Interface::default();
        let mut sync = |ui: &mut Interface, editor: &mut Game, expected: &[Zone]| -> Result<()> {
            let start = Instant::now();
            loop {
                other.tick()?;
                editor.tick()?;
                hub.poll()?;
                hub.release(Instant::now())?;
                other.advance(Duration::ZERO, false)?;
                editor.advance(Duration::ZERO, false)?;
                ui.update(editor, Duration::from_millis(10));
                if !ui.zone.active() && editor.zones() == expected && other.zones() == expected {
                    return Ok(());
                }
                ensure!(
                    start.elapsed() < Duration::from_secs(3),
                    "course did not converge: {:?} / {:?}, last reply {:?}",
                    editor.zones(),
                    other.zones(),
                    editor.notice_after(None)
                );
                thread::sleep(Duration::from_millis(2));
            }
        };
        ui.zone.apply(&mut editor, "new start")?;
        editor.controls.aim(45., -135.);
        assert!(ui.zone_click(&mut editor));
        editor.controls.aim(45., 45.);
        assert!(ui.zone_click(&mut editor));
        ui.zone.apply(&mut editor, "spawn")?;
        ui.zone.apply(&mut editor, "limit 300/275")?;
        let original = ui.zone.draft.context("draft")?.zone;
        ui.zone.apply(&mut editor, "save")?;
        assert!(ui.zone.saving());
        sync(&mut ui, &mut editor, &[original])?;
        ui.zone.apply(&mut editor, "select start")?;
        ui.zone.apply(&mut editor, "grow +x 4")?;
        let revised = ui.zone.draft.context("resize")?.zone;
        assert_eq!(revised.bounds.max.x, original.bounds.max.x + 4.);
        ui.zone.apply(&mut editor, "save")?;
        sync(&mut ui, &mut editor, &[revised])?;
        assert!(editor.enqueue("!zone delete start track 0"));
        sync(&mut ui, &mut editor, &[])?;
        assert_eq!(hub.traffic().plugin_errors, 0);
        Ok(())
    }

    #[test]
    fn compact_command_snaps_near_zero_and_trims_trailing_zeros() -> Result<()> {
        let z = Zone {
            track: 0,
            kind: ZoneKind::Start,
            number: 0,
            branch: 0,
            brush: 0,
            bounds: Bounds::new(
                Vec3::new(-1e-20, -f32::MIN_POSITIVE, -0.0),
                Vec3::new(128.5, 64.125, 144.00001),
            ),
            meta: carve_sim::game::ZoneMeta {
                phys_clamp: 250.5,
                ..Default::default()
            },
            spawn: Some(Pose {
                position: Vec3::new(1e-20, f32::MIN_POSITIVE, 0.03125),
                pitch: 0.,
                yaw: -1e-20,
            }),
            speed_limit: 350.0,
        };
        let draft = Draft {
            zone: z,
            stage: Stage::Locked,
            fixed: None,
        };
        let cmd = draft.command()?;
        assert_eq!(
            cmd.as_str(),
            "!zone box start 0 0 0 128.5 64.125 144 spawn 0 0 0.031 0 limit 350/250.5 track 0"
        );
        assert!(cmd.len() < 128);
        Ok(())
    }

    #[test]
    fn positive_speed_limits_and_clamps_never_round_down_to_zero() -> Result<()> {
        let mut g = session()?;
        let mut ui = Interface::default();
        assert!(ui.edit_zone(&mut g, "!zone new start"));
        g.controls.aim(45., -135.);
        assert!(ui.zone_click(&mut g));
        g.controls.aim(45., 45.);
        ui.update(&g, Duration::ZERO);
        assert!(ui.zone_click(&mut g));
        assert!(ui.zone.locked());

        for (arg, expected_limit, expected_clamp) in [
            ("350/0.0004", 350.0_f32, 0.0004_f32),
            ("0.0001/1e-20", 0.0001_f32, 1e-20_f32),
            ("0/0", 0.0_f32, 0.0_f32),
        ] {
            assert!(ui.edit_zone(&mut g, &format!("!zone limit {arg}")));
            let cmd = ui.zone.draft.context("draft")?.command()?;
            assert!(cmd.len() < 192, "overflowed command: {cmd}");
            let limit_token = cmd
                .split_ascii_whitespace()
                .skip_while(|&w| w != "limit")
                .nth(1)
                .context("missing limit token")?;
            let (parsed_limit, parsed_clamp) = courses::limits(limit_token)?;
            if expected_limit > 0.0 {
                assert!(
                    parsed_limit > 0.0
                        && (parsed_limit - expected_limit).abs() <= expected_limit * 1e-3,
                    "limit rounded away for {arg}: {cmd} -> {parsed_limit}"
                );
            } else {
                assert_eq!(parsed_limit, 0.0);
            }
            if expected_clamp > 0.0 {
                assert!(
                    parsed_clamp > 0.0
                        && (parsed_clamp - expected_clamp).abs() <= expected_clamp * 1e-3,
                    "clamp rounded away for {arg}: {cmd} -> {parsed_clamp}"
                );
            } else {
                assert_eq!(parsed_clamp, 0.0);
            }
        }
        Ok(())
    }

    #[test]
    fn zone_key_intercepts_resize_only_when_locked() -> Result<()> {
        let mut g = session()?;
        let mut ui = Interface::default();
        assert!(ui.edit_zone(&mut g, "!zone new start"));
        assert!(ui.zone.active() && !ui.zone.locked());
        for key in [
            KeyCode::Equal,
            KeyCode::NumpadAdd,
            KeyCode::Minus,
            KeyCode::NumpadSubtract,
        ] {
            assert!(
                !ui.zone_key(&mut g, key),
                "Stage::First must not intercept {key:?}"
            );
        }
        g.controls.aim(45., -135.);
        assert!(ui.zone_click(&mut g));
        assert!(ui.zone.active() && !ui.zone.locked());
        for key in [
            KeyCode::Equal,
            KeyCode::NumpadAdd,
            KeyCode::Minus,
            KeyCode::NumpadSubtract,
        ] {
            assert!(
                !ui.zone_key(&mut g, key),
                "Stage::Second must not intercept {key:?}"
            );
        }
        g.controls.aim(45., 45.);
        ui.update(&g, Duration::ZERO);
        assert!(ui.zone_click(&mut g));
        assert!(ui.zone.locked());
        assert!(ui.zone_key(&mut g, KeyCode::Equal));
        assert!(ui.zone_key(&mut g, KeyCode::Minus));
        assert!(ui.zone_key(&mut g, KeyCode::Escape));
        assert!(!ui.zone.active());
        Ok(())
    }

    #[test]
    fn online_select_before_f8_and_async_track_arrival() -> Result<()> {
        use carve_net::{HubTrust, Remote, auth};
        use carve_server::ServerRuntime;
        use std::{thread, time::Instant};

        let level = arena()?;
        let mut server = Server::practice(level.clone(), Physics::BHOP, Mode::Bhop, None, None)?;
        let issuer = auth::Issuer::generate()?;
        server.auth.issuer = issuer.public_key();
        let mut hub = ServerRuntime::single(server, "127.0.0.1:0".parse()?)?;
        let addr = hub.local_addr()?;
        let trust = HubTrust::Pinned(vec![hub.public_key()]);
        let ticket = issuer.mint(1, "test", "Mapper", "dev", "carve", auth::now() + 60)?;
        let start = Instant::now();
        let remote = thread::scope(|s| -> Result<_> {
            let worker = s.spawn(|| {
                Remote::connect_as(
                    addr,
                    "Mapper",
                    level.identity,
                    &level.map,
                    Some(&ticket),
                    &trust,
                    || start.elapsed() < Duration::from_secs(5),
                )
                .context("signed join")
            });
            while !worker.is_finished() {
                hub.poll()?;
                thread::yield_now();
            }
            worker.join().ok().context("join thread")?
        })?;
        // Deliberately do NOT call request_zones() (simulating F8 never pressed).
        let mut game = Game::remote(level.clone(), remote, Default::default());
        let world = hub.landing_mut().context("landing")?;
        let id = world.session(0).context("mapper")?.runner.id;
        world.set_owners(&[id.0])?;
        assert!(game.zones().is_empty());

        // Create a start zone on track 0 and a start zone on track 1 via server commands.
        assert!(game.enqueue("!zone box start -64 -64 0 64 64 144 track 0"));
        assert!(game.enqueue("!zone box start -64 -64 0 64 64 144 track 1"));
        let wait_until = |hub: &mut ServerRuntime,
                          game: &mut Game,
                          ui: &mut Interface,
                          cond: &dyn Fn(&Game, &Interface) -> bool|
         -> Result<()> {
            let t0 = Instant::now();
            while !cond(game, ui) {
                game.tick()?;
                hub.poll()?;
                hub.release(Instant::now())?;
                game.advance(Duration::ZERO, false)?;
                ui.update(game, Duration::from_millis(10));
                ensure!(t0.elapsed() < Duration::from_secs(3), "timed out waiting");
                thread::sleep(Duration::from_millis(2));
            }
            Ok(())
        };
        let mut ui = Interface::default();
        // Pump until both zones are persisted on the Hub.
        let t0 = Instant::now();
        while hub
            .landing_mut()
            .context("landing")?
            .host
            .courses()
            .zones()
            .len()
            < 2
        {
            game.tick()?;
            hub.poll()?;
            hub.release(Instant::now())?;
            game.advance(Duration::ZERO, false)?;
            ensure!(t0.elapsed() < Duration::from_secs(3), "zones not saved");
            thread::sleep(Duration::from_millis(2));
        }
        // Pump one more cycle so track 0's updated course arrives on the client.
        wait_until(&mut hub, &mut game, &mut ui, &|_, _| true)?;
        // 1. Pre-F8 `!zone select start` on active track 0 populates and opens immediately.
        assert!(game.zones().is_empty());
        assert!(ui.edit_zone(&mut game, "!zone select start"));
        assert!(ui.zone.locked());
        assert_eq!(ui.zone.draft.context("t0 start")?.zone.track, 0);
        assert!(ui.edit_zone(&mut game, "!zone cancel"));

        // 2. Async track arrival: switch to bonus 1 and immediately issue `!zone select start 1`
        // before track 1's course reply arrives. It must defer cleanly and auto-open once
        // track 1's zones arrive.
        assert!(game.enqueue("!b1"));
        assert!(ui.edit_zone(&mut game, "!zone select start 1"));
        assert!(!ui.zone.active(), "must wait for track 1 zones reply");
        assert!(ui.zone.pending_select.is_some());
        wait_until(&mut hub, &mut game, &mut ui, &|_, ui| ui.zone.locked())?;
        assert_eq!(ui.zone.draft.context("t1 start")?.zone.track, 1);
        assert_eq!(
            ui.zone.draft.context("t1 start")?.zone.kind,
            ZoneKind::Start
        );
        assert!(ui.edit_zone(&mut game, "!zone cancel"));

        // 3. Missing zone on async arrival: switch back to track 0 and immediately request
        // a non-existent `cp 9 0`. Must report "Zone not found" only after track 0 arrives.
        let saw_missing = |ui: &Interface| {
            ui.text
                .log
                .iter()
                .any(|line| line.text.as_str().contains("Zone not found"))
        };
        assert!(game.enqueue("!main"));
        assert!(ui.edit_zone(&mut game, "!zone select cp 9 0"));
        assert!(ui.zone.pending_select.is_some());
        assert!(
            !saw_missing(&ui),
            "must not report missing before reply arrives"
        );
        wait_until(&mut hub, &mut game, &mut ui, &|_, ui| {
            ui.zone.pending_select.is_none()
        })?;
        assert!(!ui.zone.active());
        assert!(
            saw_missing(&ui),
            "must report Zone not found after reply arrives"
        );

        // 4. Same-track stale generation guard: save a new Finish on active track 0,
        // simulate the "Saved Finish 0 on track 0." reply arriving while course_generation
        // is still stale, immediately issue `!zone select end`, and confirm it defers
        // until the fresh course_generation arrives instead of failing with "Zone not found".
        let gen_before = game.zones_generation().context("remote generation")?;
        let finish_zone = Zone {
            track: 0,
            kind: ZoneKind::Finish,
            number: 0,
            branch: 0,
            brush: 0,
            bounds: Bounds::new(Vec3::new(256., -64., 0.), Vec3::new(384., 64., 144.)),
            meta: Default::default(),
            spawn: None,
            speed_limit: 0.,
        };
        ui.zone.draft = Some(Draft {
            zone: finish_zone,
            stage: Stage::Locked,
            fixed: None,
        });
        assert!(ui.edit_zone(&mut game, "!zone save"));
        // Simulate Events reply beating Reliable Key::Course (same track, stale generation).
        ui.zone.notice(
            "Saved Finish 0 on track 0. Use !r when finished.",
            NoticeTone::Reply,
            Some(gen_before),
        );
        assert_eq!(ui.zone.stale_zones, Some((0, gen_before)));
        assert!(ui.edit_zone(&mut game, "!zone select end"));
        assert!(
            !ui.zone.active(),
            "must defer same-track select while saved generation is stale"
        );
        assert!(ui.zone.pending_select.is_some());
        wait_until(&mut hub, &mut game, &mut ui, &|g, ui| {
            g.zones_generation().is_some_and(|epoch| epoch > gen_before) && ui.zone.locked()
        })?;
        assert_eq!(
            ui.zone.draft.context("fresh finish")?.zone.kind,
            ZoneKind::Finish
        );
        assert_eq!(ui.zone.stale_zones, None);
        assert!(ui.edit_zone(&mut game, "!zone cancel"));

        // 5. No-op save (e.g. `!zone limit 350.0004` rounding to `350` on a `350` Start zone
        // with exact integer spawn) replies "Unchanged ..." without bumping generation and
        // must NOT wedge subsequent `!zone select`.
        assert!(ui.edit_zone(&mut game, "!zone select start"));
        assert!(ui.zone.locked());
        // First normalize the auto-spawn to quantized coordinates on the server.
        assert!(ui.edit_zone(&mut game, "!zone save"));
        wait_until(&mut hub, &mut game, &mut ui, &|_, ui| !ui.zone.active())?;
        // Wait for any course update from normalization, then select and submit a no-op save.
        assert!(ui.edit_zone(&mut game, "!zone select start"));
        wait_until(&mut hub, &mut game, &mut ui, &|_, ui| ui.zone.locked())?;
        let gen_noop = game.zones_generation().context("remote generation")?;
        assert!(ui.edit_zone(&mut game, "!zone limit 350.0004/0"));
        assert!(ui.edit_zone(&mut game, "!zone save"));
        assert!(ui.zone.saving());
        wait_until(&mut hub, &mut game, &mut ui, &|_, ui| !ui.zone.active())?;
        assert!(
            ui.text
                .log
                .iter()
                .any(|line| line.text.as_str().contains("Unchanged Start 0 on track 0.")),
            "expected Unchanged reply on no-op save"
        );
        assert_eq!(ui.zone.stale_zones, None);
        assert_eq!(game.zones_generation(), Some(gen_noop));
        assert!(ui.edit_zone(&mut game, "!zone select start"));
        assert!(
            ui.zone.locked(),
            "no-op save must not wedge subsequent same-track !zone select"
        );
        assert!(ui.edit_zone(&mut game, "!zone cancel"));

        // 6. Timeout fallback clears stale_zones and opens the active zone instead of wedging.
        ui.zone.stale_zones = Some((0, gen_noop));
        assert!(ui.edit_zone(&mut game, "!zone select start"));
        assert!(ui.zone.pending_select.is_some() && !ui.zone.active());
        ui.update(&game, Duration::from_secs(6));
        assert_eq!(ui.zone.stale_zones, None);
        assert!(ui.zone.pending_select.is_none());
        assert!(
            ui.zone.locked(),
            "timeout fallback must recover from stale_zones"
        );
        Ok(())
    }
}
