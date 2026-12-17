//! Compile Hammer entities once. All mutable I/O belongs to one runner.
//! Prediction can rewind a runner without rewinding the rest of the map.
mod checkpoint;
mod compile;
mod doors;
use doors::Hinge;
mod platforms;
mod play;
pub use platforms::{MAX_MOVING, brush_travel, linear_travel};
use platforms::{Motion, Platform};
mod zones;
pub use zones::{CourseRules, MAX_ZONES, StartPolicy, Zone, ZoneKind, ZoneMeta};

use crate::{Bounds, MoveResult, Player, TraceWorld, Vec3};
use anyhow::Result;
use arrayvec::ArrayVec;
use carve_bsp::collision::{Collision, Level, Queries, Trace, cooked};
use std::sync::Arc;

type Id = u16;
const NONE: Id = Id::MAX;
const PLAYER: Id = 1;

/// The latest server-confirmed timer edge. Its command tick is stable
/// across retransmissions and independent of client wall-clock time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TimerTone {
    Start = 1,
    Split,
    Finish,
    PersonalBest,
    WorldRecord,
    SplitFaster,
    SplitSlower,
    GroupUp,
}
impl TimerTone {
    pub const ALL: [Self; 8] = [
        Self::Start,
        Self::Split,
        Self::Finish,
        Self::PersonalBest,
        Self::WorldRecord,
        Self::SplitFaster,
        Self::SplitSlower,
        Self::GroupUp,
    ];
}

// Plain gameplay observations shared by local play, remote clients and timer plugins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Phase {
    #[default]
    Idle,
    Ready,
    Running,
    Finished,
    Practice,
    Invalid,
}

impl Phase {
    pub const ALL: [Self; 6] = [
        Self::Idle,
        Self::Ready,
        Self::Running,
        Self::Finished,
        Self::Practice,
        Self::Invalid,
    ];
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gate {
    Checkpoint(u16),
    Stage(u16),
    Finish,
}

/// Signed difference from a saved attempt. Positive time is behind,
/// positive horizontal speed is faster. Speed is in hundredths of u/s.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Delta {
    pub millis: i32,
    pub speed: Option<i32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Comparison {
    pub gate: Gate,
    pub speed: u32,
    pub personal: Option<Delta>,
    pub world: Option<Delta>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReplayTimeline {
    pub tick: u32,
    pub last: u32,
    /// Quarter ticks of playback per simulation tick. Zero holds the camera.
    pub quarters: u8,
    pub trainer: i16,
    pub cin: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Watching {
    pub world: bool,
    pub weapon: crate::Weapon,
    pub speed: u32,
    pub buttons: u32,
    /// Recorded first-person eye offset, in 64ths of a unit. Legacy
    /// recordings use zero to request a view trace on the client.
    pub eye: u16,
}

/// Display-only practice cursor. No fields participate in simulation or proofs.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Rewind {
    pub back_deci_s: u16,
    pub available_deci_s: u16,
    pub stage: u16,
    pub flags: u16,
}
impl Rewind {
    pub const REWINDING: u16 = 1;
    pub const FROZEN: u16 = 2;
    pub const EXACT: u16 = 4;
    pub const APPROX: u16 = 8;
    pub const SLOT: u16 = 16;
    pub const CROSSED_TP: u16 = 32;
    pub const BEFORE_RESTART: u16 = 64;
}

/// What this participant is doing, independent of the displayed timer
/// and camera. Spectators can be looking at a ranked runner.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Stance {
    #[default]
    Run,
    Practice,
    Spectate,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Readout {
    pub phase: Phase,
    pub track: u16,
    pub stage: u16,
    pub stages: u16,
    /// Number of completed intermediate gates on a linear course, independent
    /// of the mapper's IDs, branch count and remote overlay subscription.
    pub checkpoint: u16,
    pub checkpoints: u16,
    pub single_stage: bool,
    pub elapsed_ns: u64,
    pub split_ns: u64,
    pub jumps: u32,
    pub strafes: u32,
    pub sync: u16,
    pub saved: u16,
    pub selection: u16,
    pub wr_ns: Option<u64>,
    pub pr_ns: Option<u64>,
    pub comparison: Option<Comparison>,
    pub watching: Option<Watching>,
    pub hidden: bool,
    pub target_delta_ms: Option<i32>,
    /// Signed whole units per second, independent of the legacy split scale.
    pub target_speed_delta: Option<i32>,
    pub rewind: Rewind,
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    pub position: Vec3,
    pub pitch: f32,
    pub yaw: f32,
}

impl Pose {
    pub fn spawn(self) -> Player {
        Player {
            position: self.position,
            pitch: self.pitch,
            yaw: self.yaw,
            ..Player::default()
        }
    }
    pub fn from_player(p: &Player) -> Self {
        Self {
            position: p.position,
            pitch: p.pitch,
            yaw: p.yaw,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkerKind {
    Destination,
    Trigger,
    Start,
    Finish,
    Stage,
    Checkpoint,
}

/// Course discovery uses only small pieces of the entity lump.
#[derive(Clone, Debug)]
pub struct Marker {
    pub entity: u32,
    pub name: Box<str>,
    pub kind: MarkerKind,
    pub pose: Pose,
    pub bounds: Bounds,
    pub speed_limit: f32,
    pub track: u16,
    pub number: u16,
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapStats {
    pub entities: usize,
    pub triggers: usize,
    pub teleports: usize,
    pub missing_destinations: usize,
    pub missing_landmarks: usize,
    pub missing_filters: usize,
    pub blocks: usize,
    pub unlinked_blocks: usize,
    pub outputs: usize,
    pub malformed_outputs: usize,
    pub unsupported_outputs: usize,
    pub unresolved_outputs: usize,
    pub actions: usize,
    pub delayed: usize,
    pub pushes: usize,
    pub autohop_zones: usize,
    pub speed_limits: usize,
    pub speed_modifiers: usize,
    pub movement_zones: usize,
    pub fragile_panes: usize,
    pub contact_panels: usize,
    pub linear_movers: usize,
    pub rotating_doors: usize,
    pub conveyors: usize,
    pub filters: usize,
    pub unsupported_triggers: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    Start,
    End,
    Trigger,
    Press,
    Damaged,
    Pressure,
    Closing,
    Opened,
    Closed,
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Identity { class: bool, value: Id },
    Impulse(Vec3),
    Gravity(f32),
    Speed { scale: f32, mask: u32 },
    Move(Vec3),
    Switch(Id, Option<bool>),
    Door(Id, bool),
    Return(Id),
    Break(Id),
    Relay(Id),
    Ambient(MapSound),
}

#[derive(Clone, Copy, Debug)]
struct Output {
    event: Event,
    delay: f32,
    op: Op,
    limit: i32,
}

#[derive(Clone, Copy, Debug)]
enum Predicate {
    Name(Id),
    Class(Id),
    Team(i32),
    Literal(bool),
    Multi { members: [Id; 5], any: bool },
}

#[derive(Clone, Copy, Debug)]
struct Filter {
    predicate: Predicate,
    negated: bool,
}

#[derive(Clone, Copy, Debug)]
struct Portal {
    target: Pose,
    // Source extent only for unconditional, initially enabled absolute
    // returns to an unambiguous info_teleport_destination.
    restart_source: Option<Bounds>,
    landmark: Option<Vec3>,
    preserve_angles: bool,
    clear_velocity: bool,
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Multi(f32),
    AutoHop(f32),
    StartLimit {
        wait: f32,
        limit: f32,
    },
    Breakable {
        touch: f32,
        pressure: bool,
        manual: bool,
        glass: bool,
    },
    Movement {
        duck: bool,
        manual: bool,
    },
    Teleport(Id),
    Push {
        velocity: Vec3,
        once: bool,
    },
    Gravity(f32),
    Hurt(f32),
    Button {
        wait: f32,
        activation: u16,
    },
    Block(Id),
    Mover(Id),
    Conveyor(Vec3),
    Solid,
    Relay,
    Other,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    brush: u32,
    kind: Kind,
    first: u32,
    end: u32,
    filter: Id,
    enabled: bool,
    clients: bool,
}

/// Shared input for off-thread archival on the first retained proof.
#[derive(Clone)]
pub struct Revision {
    level: Arc<Level>,
    source: cooked::Source,
}
impl Revision {
    pub const LIMIT: usize = cooked::MAX_FILE;
    pub fn content(&self) -> crate::ContentIdentity {
        self.level.collision.content
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        cooked::cook(&self.level, self.source, cooked::Provenance::LocalCache)
    }
}
impl std::ops::Deref for Map {
    type Target = Level;
    fn deref(&self) -> &Level {
        &self.level
    }
}
impl Map {
    /// Charge the complete shared level once, irrespective of how many
    /// worlds, playback maps and verifier tasks reference it.
    pub fn heap_bytes(&self) -> usize {
        *self.compiled_bytes.get_or_init(|| self.measure_heap())
    }
    fn measure_heap(&self) -> usize {
        size_of::<Level>()
            + self.level.heap_bytes()
            + self.brush_contacts.heap_bytes()
            + self.spawns.capacity() * size_of::<Pose>()
            + self.markers.capacity() * size_of::<Marker>()
            + self.markers.iter().map(|m| m.name.len()).sum::<usize>()
            + self.by_entity.capacity() * size_of::<Id>()
            + self.nodes.capacity() * size_of::<Node>()
            + self.portals.capacity() * size_of::<Portal>()
            + self.platforms.capacity() * size_of::<Platform>()
            + self
                .platforms
                .iter()
                .filter_map(|p| p.hinge.as_deref())
                .map(std::mem::size_of_val)
                .sum::<usize>()
            + self.filters.capacity() * size_of::<Filter>()
            + self.names.capacity() * size_of::<Box<str>>()
            + self.names.iter().map(|s| s.len()).sum::<usize>()
            + self.outputs.capacity() * size_of::<Output>()
    }

    pub fn with_gameplay_crc(mut self, gameplay: u32) -> Self {
        self.gameplay = gameplay;
        self
    }
    pub fn revision(&self, directory: u32, supplement: u32) -> Revision {
        Revision {
            level: self.level.clone(),
            source: cooked::Source {
                directory,
                gameplay: self.gameplay,
                supplement,
            },
        }
    }
}
pub struct Map {
    // Measured once by the loader before sharing a compiled arena.
    compiled_bytes: std::sync::OnceLock<usize>,
    revision: crate::SimRevision,
    level: Arc<Level>,
    gameplay: u32,
    pub spawns: Vec<Pose>,
    pub markers: Vec<Marker>,
    pub stats: MapStats,
    brush_contacts: carve_bsp::collision::BrushContacts,
    by_entity: Vec<Id>,
    nodes: Vec<Node>,
    portals: Vec<Portal>,
    platforms: Vec<Platform>,
    filters: Vec<Filter>,
    names: Vec<Box<str>>,
    outputs: Vec<Output>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pending {
    due: u32,
    action: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Block {
    id: Id,
    since: u32,
    touching: bool,
    side: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MapState {
    clock: u32,
    name: Id,
    class: Id,
    /// Unflagged AddOutput base velocity becomes momentum on the next step.
    impulse: Vec3,
    speed_scale: f32,
    suppressed: u32,
    contacts: ArrayVec<Id, 32>,
    pending: ArrayVec<Pending, 256>,
    cooldowns: ArrayVec<(Id, u32), 64>,
    switches: ArrayVec<(Id, bool), 64>,
    moving: ArrayVec<Motion, MAX_MOVING>,
    fired: ArrayVec<(u32, i32), 64>,
    block: Option<Block>,
    pub health: f32,
    pub overflows: u32,
    pub start_land_lock: bool,
}

impl MapState {
    /// Wire reconciliation also distinguishes the sign of a zero. All
    /// checkpoint floats are finite. Keep PartialEq for the discrete state.
    pub fn bit_eq(&self, rhs: &Self) -> bool {
        self == rhs
            && self.impulse.to_array().map(f32::to_bits) == rhs.impulse.to_array().map(f32::to_bits)
            && self.speed_scale.to_bits() == rhs.speed_scale.to_bits()
            && self.health.to_bits() == rhs.health.to_bits()
            && self
                .moving
                .iter()
                .zip(&rhs.moving)
                .all(|(a, b)| a.position.to_bits() == b.position.to_bits())
    }
}

#[test]
fn reconciliation_checks_signed_zero_in_all_map_floats() {
    let mut a = MapState {
        speed_scale: 0.,
        health: 0.,
        ..Default::default()
    };
    a.moving.push(Motion {
        index: 0,
        opening: false,
        reversed: false,
        position: 0.,
    });
    for i in 0..6 {
        let mut b = a.clone();
        let field = match i {
            0..=2 => &mut b.impulse[i],
            3 => &mut b.speed_scale,
            4 => &mut b.health,
            _ => &mut b.moving[0].position,
        };
        *field = -0.;
        assert_eq!(a, b);
        assert!(a.bit_eq(&a));
        assert!(!a.bit_eq(&b));
    }
}

impl Default for MapState {
    fn default() -> Self {
        Self {
            clock: 0,
            name: 0,
            class: PLAYER,
            impulse: Vec3::ZERO,
            speed_scale: 1.,
            suppressed: 0,
            contacts: ArrayVec::new(),
            pending: ArrayVec::new(),
            cooldowns: ArrayVec::new(),
            switches: ArrayVec::new(),
            moving: ArrayVec::new(),
            fired: ArrayVec::new(),
            block: None,
            health: 100.,
            overflows: 0,
            start_land_lock: false,
        }
    }
}

impl MapState {
    pub fn speed_scale(&self) -> f32 {
        self.speed_scale
    }
    pub fn suppressed(&self) -> u32 {
        self.suppressed
    }
    pub fn time(&self) -> u32 {
        self.clock
    }
    pub fn pending(&self) -> usize {
        self.pending.len()
    }
    pub fn targetname<'a>(&self, map: &'a Map) -> &'a str {
        map.names
            .get(self.name as usize)
            .map(|name| name.as_ref())
            .unwrap_or_default()
    }
    fn overflow(&mut self) {
        self.overflows = self.overflows.saturating_add(1);
    }
}

/// Only typed entity references leave the simulation. Paths, decoding and
/// audibility are local presentation decisions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundAction {
    Play,
    Toggle,
    Stop,
}
impl SoundAction {
    pub fn parse(input: &str) -> Option<Self> {
        if input.eq_ignore_ascii_case("PlaySound") {
            Some(Self::Play)
        } else if input.eq_ignore_ascii_case("ToggleSound") {
            Some(Self::Toggle)
        } else if input.eq_ignore_ascii_case("StopSound") {
            Some(Self::Stop)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapSound {
    pub entity: u16,
    pub action: SoundAction,
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub movement: MoveResult,
    /// Horizontal speed gained directly from map impulses, before friction.
    pub impulse_gain: f32,
    pub teleported: bool,
    /// End of the physical sweep, before the first instantaneous map move.
    pub before_teleport: Option<Vec3>,
    pub reset_view: bool,
    pub died: bool,
    pub block_reset: bool,
    /// BSP entity of the first accepted physical press. World (0) means none.
    pub button_pressed: u32,
    pub glass_broken: bool,
    /// Hammer order, after delay, filter and fire-count checks.
    pub sounds: [Option<MapSound>; 8],
    pub fired: u16,
    pub overflow: bool,
}

impl Map {
    pub fn compile(level: Level) -> Result<Self> {
        compile::compile(Arc::new(level), crate::SimRevision::V2)
    }

    /// Checkpoint indices are scoped to a compiled entity program. When
    /// replaying an older revision rebuild only those tables, sharing the
    /// original immutable collision, entity text and model bounds.
    pub fn replay_program(&self, revision: crate::SimRevision) -> Result<Option<Self>> {
        if self.revision == revision {
            return Ok(None);
        }
        Ok(Some(
            compile::compile(self.level.clone(), revision)?.with_gameplay_crc(self.gameplay),
        ))
    }
    pub fn sim_revision(&self) -> crate::SimRevision {
        self.revision
    }
    pub fn world<'a>(&'a self, state: &'a MapState) -> impl TraceWorld + 'a {
        View {
            map: self,
            switches: &state.switches,
            moving: &state.moving,
            queries: self
                .collision
                .queries()
                .with_brush_contacts(&self.brush_contacts),
        }
    }
    /// Absolute exit hints for course inspection. A destination by itself
    /// does not establish that the trigger is enabled or passes its filter.
    pub fn exits(&self) -> impl Iterator<Item = (u32, Pose)> + '_ {
        self.by_entity
            .iter()
            .enumerate()
            .filter_map(|(entity, &node)| {
                let n = self.nodes.get(usize::from(node))?;
                let Kind::Teleport(id) = n.kind else {
                    return None;
                };
                let portal = self.portals.get(usize::from(id))?;
                portal
                    .landmark
                    .is_none()
                    .then_some((entity as u32, portal.target))
            })
    }
    pub fn restart_source(&self, entity: u32) -> Option<Bounds> {
        let node = self.nodes.get(self.node_id(entity) as usize)?;
        let Kind::Teleport(id) = node.kind else {
            return None;
        };
        self.portals.get(id as usize)?.restart_source
    }

    pub fn referenced_destination(&self, pose: Pose) -> bool {
        self.portals.iter().any(|p| p.target == pose)
    }

    fn node_id(&self, entity: u32) -> Id {
        self.by_entity.get(entity as usize).copied().unwrap_or(NONE)
    }
    /// Only per-runner edits to visible brush models, in map entity IDs.
    /// The client uses exactly the same switches as collision.
    pub fn brush_changes<'a>(
        &'a self,
        io: &'a MapState,
    ) -> impl Iterator<Item = (u32, bool)> + Clone + 'a {
        io.switches.iter().filter_map(|&(id, enabled)| {
            let brush = self.nodes.get(id as usize)?.brush;
            (brush != 0).then_some((brush, enabled))
        })
    }

    /// Restore only the visible subset of a spectator checkpoint. Entity IDs
    /// in a recording are stable across changes to our internal node order.
    /// No trigger contacts or scheduled actions are replayed.
    pub fn replay_brushes(&self, preview: &mut MapState, changes: &[(u32, bool)]) -> Result<()> {
        let mut switches = ArrayVec::new();
        for &(entity, enabled) in changes {
            let id = self.node_id(entity);
            anyhow::ensure!(
                entity != 0
                    && self
                        .nodes
                        .get(id as usize)
                        .is_some_and(|node| node.brush == entity)
                    && !switches.iter().any(|&(i, _)| i == id),
                "invalid replay brush"
            );
            anyhow::ensure!(
                switches.try_push((id, enabled)).is_ok(),
                "too many replay brushes"
            );
        }
        preview.switches = switches;
        Ok(())
    }

    pub fn block(&self, entity: u32) -> bool {
        self.nodes
            .get(self.node_id(entity) as usize)
            .is_some_and(|n| matches!(n.kind, Kind::Block(_)))
    }
    fn enabled(&self, id: Id, changes: &[(Id, bool)]) -> bool {
        changes.iter().find(|(i, _)| *i == id).map_or_else(
            || self.nodes.get(id as usize).is_some_and(|n| n.enabled),
            |v| v.1,
        )
    }
}

struct View<'a, 's> {
    map: &'a Map,
    queries: Queries<'a>,
    switches: &'s [(Id, bool)],
    moving: &'s [Motion],
}

impl TraceWorld for View<'_, '_> {
    fn block(&self, entity: u32) -> bool {
        self.map.block(entity)
    }
    #[inline]
    fn trace(&self, from: Vec3, to: Vec3, hull: Bounds, mask: u32) -> Trace {
        if !self.moving.is_empty() {
            return self.trace_moving(from, to, hull, mask, NONE);
        }
        self.queries.trace_if(from, to, hull, mask, |entity| {
            if entity == 0 {
                return true;
            }
            let id = self.map.node_id(entity);
            id == NONE || self.map.enabled(id, self.switches)
        })
    }
    fn contents(&self, point: Vec3, mask: u32) -> u32 {
        self.queries.point_contents(point, mask)
    }
}
