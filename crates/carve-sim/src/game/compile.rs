use super::*;
use anyhow::{Context, ensure};
use carve_bsp::{Entities, Entity, Model, Output as RawOutput, parse_vector, rotation};
use std::collections::HashMap;

#[derive(Default)]
struct Symbols {
    index: HashMap<String, Id>,
    names: Vec<Box<str>>,
}
impl Symbols {
    fn intern(&mut self, raw: &str) -> Result<Id> {
        let name = raw.trim().to_ascii_lowercase();
        if let Some(&v) = self.index.get(&name) {
            return Ok(v);
        }
        let id = self.names.len();
        ensure!(id < usize::from(NONE), "too many entity symbols");
        self.names.push(name.clone().into());
        self.index.insert(name, id as Id);
        Ok(id as Id)
    }
}

struct Index<'a> {
    entities: &'a Entities,
    targets: HashMap<String, Vec<u32>>,
    filters: HashMap<String, Id>,
}

impl<'a> Index<'a> {
    fn lookup(&self, name: &str) -> &[u32] {
        self.targets
            .get(&name.trim().to_ascii_lowercase())
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    fn destination(&self, name: &str) -> Option<Entity<'a>> {
        self.entities.get(*self.lookup(name).first()?)
    }

    fn filter(&self, name: &str, stats: &mut MapStats) -> Id {
        if name.is_empty() {
            return NONE;
        }
        self.filters
            .get(&name.to_ascii_lowercase())
            .copied()
            .unwrap_or_else(|| {
                stats.missing_filters += 1;
                NONE
            })
    }
}

fn pose(e: Entity<'_>) -> Pose {
    let a = e.angles();
    Pose {
        position: e.origin(),
        pitch: a.x.clamp(-90., 90.),
        yaw: a.y.rem_euclid(360.),
    }
}

fn bounds(e: Entity<'_>, models: &[Model]) -> Bounds {
    e.model()
        .and_then(|i| models.get(i))
        .map(|m| m.bounds)
        .unwrap_or_else(|| Bounds::point(e.origin()))
}

// Momentum's SF_LIMIT_LEAVE_SPEED. Merely storing speed_limit on a
// timer does not activate the limit. Old exports used bhopleavespeed.
fn start_limit(e: Entity<'_>) -> Option<f32> {
    (e.flags() & (1 << 13) != 0).then(|| {
        e.number("speed_limit", e.number("bhopleavespeed", 350.))
            .abs()
            .min(1e6)
    })
}

fn autohop(name: &str) -> bool {
    let name = name
        .trim()
        .to_ascii_lowercase()
        .replace(['_', '-', ' '], "");
    matches!(
        name.as_str(),
        "autohop" | "autohopzone" | "autobhop" | "autobhopzone" | "zoneautobhop"
    )
}

fn marker(e: Entity<'_>, models: &[Model], index: &Index<'_>) -> Option<Marker> {
    let name = e.string("targetname");
    let kind = match e.class() {
        "info_teleport_destination" if !name.is_empty() => MarkerKind::Destination,
        "info_target" if !name.is_empty() => MarkerKind::Target,
        "trigger_momentum_timer_start" => MarkerKind::Start,
        "trigger_momentum_timer_stop" => MarkerKind::Finish,
        "trigger_momentum_timer_stage" => MarkerKind::Stage,
        "trigger_momentum_timer_checkpoint" => MarkerKind::Checkpoint,
        "trigger_multiple" if !name.is_empty() => MarkerKind::Trigger,
        _ => return None,
    };
    let b = bounds(e, models);
    let at = index
        .destination(e.string("teleport_destination"))
        .map(pose)
        .unwrap_or_else(|| {
            let look = e
                .vector("look_angles")
                .or_else(|| e.vector("lookangles"))
                .unwrap_or_else(|| e.angles());
            Pose {
                position: b.center(),
                pitch: look.x.clamp(-90., 90.),
                yaw: look.y.rem_euclid(360.),
            }
        });
    let number = |key| e.int(key, 0).clamp(0, 65535) as u16;
    Some(Marker {
        entity: e.id,
        name: name.to_ascii_lowercase().into(),
        kind,
        pose: at,
        bounds: b,
        speed_limit: if kind == MarkerKind::Start {
            start_limit(e).unwrap_or_default()
        } else {
            e.number("speed_limit", 0.).clamp(0., 1e6)
        },
        track: number("track_number"),
        number: if e.get("zone_number").is_some() {
            number("zone_number")
        } else if kind == MarkerKind::Stage {
            // Earlier Momentum maps used "stage" (e.g. surf_palette_fix).
            number("stage")
        } else {
            number("ZoneNumber")
        },
    })
}

// Cooked levels preserve entity pairs. Recompute this default on every load.
// Only interpret a single numeric assignment, never execute a command buffer.
fn velocity(index: &Index<'_>) -> Option<f32> {
    let mut limit = None;
    for entity in index.entities.iter().filter(|e| e.class() == "logic_auto") {
        for (event, text) in entity.pairs() {
            if !["OnMapSpawn", "OnNewGame", "OnMultiNewRound"]
                .iter()
                .any(|k| event.eq_ignore_ascii_case(k))
            {
                continue;
            }
            let Some(output) = RawOutput::parse(text) else {
                continue;
            };
            let mut args = output.parameter.split_ascii_whitespace();
            if output.input.eq_ignore_ascii_case("Command")
                && args
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("sv_maxvelocity"))
                && let Some(n) = args.next().and_then(|s| s.parse::<f32>().ok())
                && (1.0..=1e6).contains(&n)
                && args.next().is_none()
                && index.lookup(output.target).iter().any(|id| {
                    index
                        .entities
                        .get(*id)
                        .is_some_and(|e| e.class() == "point_servercommand")
                })
            {
                limit = Some(n);
            }
        }
    }
    limit
}

pub(super) fn compile(level: Arc<Level>, revision: crate::SimRevision) -> Result<Map> {
    let v2 = revision == crate::SimRevision::V2;
    let entities = &level.entities;
    let models = &level.models;
    let mut index = Index {
        entities,
        targets: HashMap::new(),
        filters: HashMap::new(),
    };
    let mut names = Symbols::default();
    names.intern("")?;
    names.intern("player")?;
    let mut map = Map {
        compiled_bytes: Default::default(),
        packed: None,
        revision,
        stats: MapStats {
            entities: entities.len(),
            ..MapStats::default()
        },
        max_velocity: None,
        spawns: vec![],
        markers: vec![],
        level: level.clone(),
        gameplay: 0,
        brush_contacts: Default::default(),
        by_entity: vec![NONE; entities.len()],
        nodes: vec![],
        portals: vec![],
        platforms: vec![],
        names: vec![],
        outputs: vec![],
        filters: vec![],
    };
    let mut filters = Vec::new();
    let mut walls = Vec::new();
    for e in entities.iter() {
        let name = e.string("targetname");
        if !name.is_empty() {
            index
                .targets
                .entry(name.to_ascii_lowercase())
                .or_default()
                .push(e.id);
            if e.class().starts_with("filter_") {
                ensure!(filters.len() < NONE as usize, "too many filters");
                index
                    .filters
                    .entry(name.to_ascii_lowercase())
                    .or_insert(filters.len() as Id);
                filters.push(e);
            }
        }
        if v2 && e.class() == "func_wall" {
            walls.push(e.id);
        }
        if e.class().starts_with("trigger_")
            || matches!(
                e.class(),
                "func_button"
                    | "func_door"
                    | "func_door_rotating"
                    | "func_movelinear"
                    | "func_conveyor"
                    | "func_brush"
                    | "func_reflective_glass"
                    | "func_wall_toggle"
                    | "func_breakable"
                    | "logic_relay"
            )
        {
            ensure!(
                map.nodes.len() < NONE as usize,
                "too many gameplay entities"
            );
            map.by_entity[e.id as usize] = map.nodes.len() as Id;
            let always = matches!(e.class(), "func_brush" | "func_reflective_glass")
                && e.int("Solidity", 0) == 2;
            let enabled = always
                || (!e.disabled() && !(e.class() == "func_wall_toggle" && e.flags() & 1 != 0));
            let clients = e.flags() & (1 | 0x40 | 0x200 | 0x20) != 0
                || e.class().starts_with("trigger_momentum_");
            map.nodes.push(Node {
                brush: if e.class().starts_with("func_") {
                    e.id
                } else {
                    0
                },
                kind: Kind::Other,
                first: 0,
                end: 0,
                filter: NONE,
                enabled,
                clients,
            });
        }
    }
    map.max_velocity = velocity(&index);
    for e in filters {
        let predicate = match e.class() {
            "filter_activator_name" => Predicate::Name(names.intern(e.string("filtername"))?),
            "filter_activator_class" => Predicate::Class(names.intern(e.string("filterclass"))?),
            "filter_activator_team" => Predicate::Team(e.int("filterteam", 0)),
            "filter_multi" => Predicate::Multi {
                members: std::array::from_fn(|i| {
                    index.filter(e.string(&format!("Filter0{}", i + 1)), &mut map.stats)
                }),
                any: e.int("filtertype", 0) == 1,
            },
            _ => Predicate::Literal(false),
        };
        map.filters.push(Filter {
            predicate,
            negated: e.int("Negated", 0) == 1 || e.string("Negated").starts_with("Disallow"),
        });
    }
    map.stats.filters = map.filters.len();
    let mut blocks = Vec::new();
    for e in entities.iter() {
        if matches!(
            e.class(),
            "info_player_terrorist"
                | "info_player_counterterrorist"
                | "info_player_start"
                | "info_player_deathmatch"
                | "info_player_teamspawn"
        ) && e.vector("origin").is_some()
            && !e.disabled()
        {
            map.spawns.push(pose(e));
        }
        if let Some(m) = marker(e, models, &index) {
            map.markers.push(m);
        }
        let id = map.node_id(e.id);
        if id == NONE {
            continue;
        }
        let mut node = map.nodes[id as usize];
        if e.class().starts_with("trigger_") {
            map.stats.triggers += 1;
        }
        node.filter = index.filter(e.string("filtername"), &mut map.stats);
        let wait = e.number("wait", 0.);
        let repeat = if wait == 0. {
            0.2
        } else {
            wait.clamp(-1., 86400.)
        };
        node.kind = match e.class() {
            "func_conveyor" if e.flags() & 3 == 0 => {
                map.stats.conveyors += 1;
                let speed = e.number("speed", 100.).clamp(-100000., 100000.);
                let dir = rotation(e.vector("movedir").unwrap_or_default()).x_axis;
                Kind::Conveyor(dir * if speed == 0. { 100. } else { speed })
            }
            "trigger_teleport_relative" => {
                // CTriggerTeleportRelative::Touch uses WorldSpaceCenter
                // of the trigger, regardless of where the runner hit it.
                map.stats.teleports += 1;
                let portal = map.portals.len() as Id;
                let position =
                    bounds(e, models).center() + e.vector("teleportoffset").unwrap_or_default();
                map.portals.push(Portal {
                    restart_source: None,
                    target: Pose {
                        position,
                        ..Pose::default()
                    },
                    landmark: None,
                    preserve_angles: true,
                    clear_velocity: true,
                });
                Kind::Teleport(portal)
            }
            "trigger_teleport" => {
                let name = e.string("landmark");
                let on_self =
                    name.eq_ignore_ascii_case("!activator") || name.eq_ignore_ascii_case("!caller");
                let landmark = if name.is_empty() || on_self {
                    // A landmark on the moving activator gives a zero offset.
                    None
                } else if name.eq_ignore_ascii_case("!self") {
                    Some(e.origin())
                } else if let Some(target) = index.destination(name) {
                    Some(target.origin())
                } else {
                    map.stats.missing_landmarks += 1;
                    None
                };
                map.stats.teleports += 1;
                if let Some(target) = index.destination(e.string("target")) {
                    let portal = map.portals.len() as Id;
                    map.portals.push(Portal {
                        target: pose(target),
                        restart_source: (node.enabled
                            && node.clients
                            && name.is_empty()
                            && e.string("filtername").is_empty()
                            && !target.disabled()
                            && target.class() == "info_teleport_destination"
                            && index.lookup(e.string("target")).len() == 1)
                            .then(|| bounds(e, models)),
                        landmark,
                        clear_velocity: false,
                        preserve_angles: e.flags() & 0x20 != 0 || on_self,
                    });
                    Kind::Teleport(portal)
                } else {
                    map.stats.missing_destinations += 1;
                    Kind::Other
                }
            }
            "trigger_multiple" if autohop(e.string("targetname")) => {
                map.stats.autohop_zones += 1;
                Kind::AutoHop(repeat)
            }
            "trigger_multiple" => Kind::Multi(repeat),
            "trigger_playermovement" => {
                map.stats.movement_zones += 1;
                Kind::Movement {
                    duck: e.flags() & 0x800 != 0,
                    manual: e.flags() & 0x80 != 0,
                }
            }
            "trigger_momentum_timer_start" => {
                if let Some(limit) = start_limit(e) {
                    map.stats.speed_limits += 1;
                    Kind::StartLimit {
                        wait: repeat,
                        limit,
                    }
                } else {
                    Kind::Multi(repeat)
                }
            }
            "trigger_once" => Kind::Multi(-1.),
            "trigger_push" => {
                map.stats.pushes += 1;
                let speed = e.number("speed", 100.).clamp(-100000., 100000.);
                let dir = rotation(e.vector("pushdir").unwrap_or_else(|| e.angles())).x_axis;
                Kind::Push {
                    velocity: dir * if speed == 0. { 100. } else { speed },
                    once: e.flags() & 0x80 != 0,
                }
            }
            "trigger_gravity" => Kind::Gravity(e.number("gravity", 1.).clamp(-100., 100.)),
            "trigger_hurt" => Kind::Hurt(e.number("damage", 10.).clamp(-1e6, 1e6)),
            "func_door_rotating" if Hinge::active(e) => {
                let i = map.platforms.len() as Id;
                let model = e.model().and_then(|i| models.get(i)).map(|m| m.bounds);
                map.platforms
                    .push(Platform::door(id, e, model, &map.collision)?);
                map.stats.rotating_doors += 1;
                Kind::Mover(i)
            }
            "func_movelinear" => {
                if let Some(brush) = Platform::read(
                    id,
                    e,
                    e.model().and_then(|i| models.get(i)).map(|m| m.bounds),
                ) {
                    let index = map.platforms.len() as Id;
                    map.platforms.push(brush);
                    map.stats.linear_movers += 1;
                    Kind::Mover(index)
                } else {
                    Kind::Solid
                }
            }
            "func_button" | "func_door" => {
                let down = e
                    .vector("movedir")
                    .is_some_and(|angle| rotation(angle).x_axis.z < -0.99);
                // A down-facing switch with an explicit use/damage
                // sequence can also have a pit underneath. Keep its I/O.
                let switch = v2
                    && e.class() == "func_button"
                    && e.flags() & (512 | 1024) != 0
                    && e.pairs().any(|(key, _)| {
                        key.eq_ignore_ascii_case("OnPressed")
                            || key.eq_ignore_ascii_case("OnDamaged")
                    });
                if down
                    && !switch
                    && (e.flags() & 1024 != 0
                        || (e.class() == "func_button" && e.flags() & 256 != 0))
                {
                    blocks.push((id, bounds(e, models)));
                }
                if e.class() == "func_button" {
                    Kind::Button {
                        wait: repeat,
                        activation: (e.flags() as u16 & (256 | 512 | 1024))
                            | if e.int("health", 0) > 0 { 512 } else { 0 },
                    }
                } else {
                    Kind::Solid
                }
            }
            // Trigger-only panes remain part of the Hammer sequence.
            // One-health glass retains the empty-handed +use shortcut.
            "func_breakable" if e.int("material", 0) != 7 => {
                let health = e.int("health", 0);
                let manual = e.flags() & 1 == 0 && health == 1 && e.int("material", 0) == 0;
                let pressure = e.flags() & 5 == 4;
                let touch = if e.flags() & 3 == 2 && health > 0 {
                    health as f32 * 100.
                } else {
                    0.
                };
                map.stats.fragile_panes += usize::from(manual);
                map.stats.contact_panels += usize::from(touch > 0. || pressure);
                Kind::Breakable {
                    touch,
                    pressure,
                    manual,
                    glass: e.flags() & 1 == 0 && health > 0 && e.int("material", 0) == 0,
                }
            }
            "logic_relay" => Kind::Relay,
            c if c.starts_with("func_") => Kind::Solid,
            c if c.starts_with("trigger_momentum_timer_") => Kind::Multi(repeat),
            _ => {
                map.stats.unsupported_triggers += 1;
                Kind::Other
            }
        };
        node.first = map.outputs.len() as u32;
        compile_outputs(&mut map, &index, &mut names, id, e)?;
        if let Kind::Mover(i) = node.kind
            && let Some(delay) = map.platforms[usize::from(i)]
                .hinge
                .as_ref()
                .and_then(|h| h.wait)
        {
            ensure!(map.outputs.len() < 131072, "excessive I/O expansion");
            map.outputs.push(Output {
                event: Event::Opened,
                delay,
                op: Op::Return(i),
                limit: -1,
            });
        }
        if let Kind::Breakable { pressure: true, .. } = node.kind {
            // Schedule once on first support. Reuse the normal ordered
            // queue so pending panels survive a prediction rewind.
            ensure!(map.outputs.len() < 131072, "excessive I/O expansion");
            map.outputs.push(Output {
                event: Event::Pressure,
                delay: e.number("pressuredelay", 0.).clamp(0., 86400.),
                op: Op::Break(id),
                limit: 1,
            });
        }
        node.end = map.outputs.len() as u32;
        map.nodes[id as usize] = node;
    }
    for (id, b) in blocks {
        // A classic block has an independent trigger in the pit underneath.
        // Look up that trigger once instead of moving a door for every runner.
        let mut found = (f32::INFINITY, NONE);
        let center = b.center().with_z(b.max.z);
        let end = b.center().with_z(b.min.z - 128.);
        map.collision
            .contacts(center, end, Bounds::point(Vec3::ZERO), |hit| {
                let other = map.node_id(hit.entity);
                if let Some(Node {
                    kind: Kind::Teleport(_),
                    enabled: true,
                    clients: true,
                    ..
                }) = map.nodes.get(other as usize)
                    && (hit.fraction, other) < found
                {
                    found = (hit.fraction, other);
                }
            });
        if found.1 != NONE {
            map.nodes[id as usize].kind = Kind::Block(found.1);
            map.stats.blocks += 1;
        } else {
            map.stats.unlinked_blocks += 1;
        }
    }
    if v2 && (map.stats.blocks > 0 || !walls.is_empty()) {
        map.brush_contacts = map
            .collision
            .brush_contacts(|id| map.block(id), |id| walls.binary_search(&id).is_ok())?;
    }
    map.names = names.names;
    map.stats.actions = map.outputs.len();
    Ok(map)
}

fn activator(raw: RawOutput<'_>, names: &mut Symbols) -> Result<Option<Op>> {
    let (key, value) = if raw.input.eq_ignore_ascii_case("AddOutput") {
        raw.parameter
            .split_once(char::is_whitespace)
            .unwrap_or((raw.parameter, ""))
    } else {
        (raw.input, raw.parameter)
    };
    let value = value.trim();
    Ok(match key.to_ascii_lowercase().as_str() {
        "targetname" | "classname" => Some(Op::Identity {
            class: key.eq_ignore_ascii_case("classname"),
            value: names.intern(value)?,
        }),
        "gravity" => value
            .parse::<f32>()
            .ok()
            .filter(|x| x.abs() <= 100.)
            .map(Op::Gravity),
        "basevelocity" => parse_vector(value).map(Op::Impulse),
        "origin" => parse_vector(value).map(Op::Move),
        _ => None,
    })
}

fn compile_outputs(
    map: &mut Map,
    index: &Index<'_>,
    names: &mut Symbols,
    id: Id,
    entity: Entity<'_>,
) -> Result<()> {
    for (field, value) in entity.pairs() {
        if !field.get(..2).is_some_and(|s| s.eq_ignore_ascii_case("On")) {
            continue;
        }
        map.stats.outputs += 1;
        let Some(raw) = RawOutput::parse(value) else {
            map.stats.malformed_outputs += 1;
            continue;
        };
        let event = match field.to_ascii_lowercase().as_str() {
            "onstarttouch" | "onstarttouchall" => Event::Start,
            "onendtouch" | "onendtouchall" => Event::End,
            "ontrigger" => Event::Trigger,
            "onfullyopen" if matches!(entity.class(), "func_movelinear" | "func_door_rotating") => {
                Event::Opened
            }
            "onfullyclosed"
                if matches!(entity.class(), "func_movelinear" | "func_door_rotating") =>
            {
                Event::Closed
            }
            "onclose" if entity.class() == "func_door_rotating" => Event::Closing,
            "onpressed" | "onopen" | "onbreak" => Event::Press,
            "ondamaged" if map.revision == crate::SimRevision::V2 => Event::Damaged,
            _ => {
                map.stats.unsupported_outputs += 1;
                continue;
            }
        };
        let output = |op| Output {
            event,
            op,
            limit: raw.fires,
            delay: raw.delay,
        };
        let before = map.outputs.len();
        if raw.target.eq_ignore_ascii_case("!activator")
            || raw.target.eq_ignore_ascii_case("!player")
        {
            if let Some(op) = activator(raw, names)? {
                map.outputs.push(output(op));
            } else {
                if raw.input.eq_ignore_ascii_case("AddOutput")
                    && raw
                        .parameter
                        .split_ascii_whitespace()
                        .next()
                        .is_some_and(|s| {
                            matches!(
                                s.to_ascii_lowercase().as_str(),
                                "basevelocity" | "gravity" | "origin"
                            )
                        })
                {
                    map.stats.malformed_outputs += 1;
                } else {
                    map.stats.unsupported_outputs += 1;
                }
                continue;
            }
        } else if map.revision == crate::SimRevision::V2
            && let Some(action) = SoundAction::parse(raw.input)
        {
            let targets = index.lookup(raw.target);
            ensure!(targets.len() <= 4096, "excessive I/O fan-out");
            for &entity in targets {
                if index
                    .entities
                    .get(entity)
                    .is_some_and(|e| e.class() == "ambient_generic")
                {
                    map.outputs.push(output(Op::Ambient(MapSound {
                        entity: u16::try_from(entity).context("sound entity out of range")?,
                        action,
                    })));
                }
            }
        } else if raw.input.eq_ignore_ascii_case("ModifySpeed") {
            use crate::buttons;
            let Ok(scale) = raw.parameter.trim().parse::<f32>() else {
                map.stats.malformed_outputs += 1;
                continue;
            };
            if !(0.0..=16.).contains(&scale) {
                map.stats.malformed_outputs += 1;
                continue;
            }
            let targets = index.lookup(raw.target);
            ensure!(targets.len() <= 4096, "excessive I/O fan-out");
            for &target in targets {
                let Some(e) = index
                    .entities
                    .get(target)
                    .filter(|e| e.class() == "player_speedmod")
                else {
                    continue;
                };
                let mut mask = 0;
                for (flag, button) in [
                    (4, buttons::JUMP),
                    (8, buttons::DUCK),
                    (16, buttons::USE),
                    (32, buttons::SPEED),
                ] {
                    if e.flags() & flag != 0 {
                        mask |= button;
                    }
                }
                map.outputs.push(output(Op::Speed { scale, mask }));
                map.stats.speed_modifiers += 1;
            }
        } else if map.revision == crate::SimRevision::V2
            && raw.input.eq_ignore_ascii_case("ForceSpawn")
        {
            // Re-arm the same runner's removed buttons and panels. No new
            // entity IDs or script/console execution, even for nested templates.
            let mut work = 4096usize;
            for &target in index.lookup(raw.target) {
                work = work.checked_sub(1).context("excessive template fan-out")?;
                let Some(e) = index
                    .entities
                    .get(target)
                    .filter(|e| e.class() == "point_template")
                else {
                    continue;
                };
                for (key, value) in e.pairs() {
                    work = work.checked_sub(1).context("excessive template fields")?;
                    if !key
                        .get(..8)
                        .is_some_and(|s| s.eq_ignore_ascii_case("Template"))
                        || value.is_empty()
                    {
                        continue;
                    }
                    for &item in index.lookup(value) {
                        work = work.checked_sub(1).context("excessive template targets")?;
                        let other = map.node_id(item);
                        if other != NONE
                            && index.entities.get(item).is_some_and(|e| {
                                matches!(e.class(), "func_button" | "func_breakable")
                            })
                        {
                            map.outputs.push(output(Op::Switch(other, Some(true))));
                        }
                    }
                }
            }
        } else {
            let input = raw.input.to_ascii_lowercase();
            let action = match input.as_str() {
                "enable" | "close" | "turnon" => Some(Some(true)),
                "disable" | "open" | "kill" | "break" | "turnoff" => Some(Some(false)),
                "toggle" => Some(None),
                "trigger" | "press" => None,
                _ => {
                    map.stats.unsupported_outputs += 1;
                    continue;
                }
            };
            let mut add = |other: Id| {
                if other != NONE {
                    map.outputs.push(output(match action {
                        Some(_) if input == "break" => Op::Break(other),
                        Some(_) if input == "close" || input == "open" => {
                            Op::Door(other, input == "open")
                        }
                        Some(set) => Op::Switch(other, set),
                        None => Op::Relay(other),
                    }));
                }
            };
            if raw.target.eq_ignore_ascii_case("!self")
                || raw.target.eq_ignore_ascii_case("!caller")
            {
                add(id);
            } else {
                let targets = index.lookup(raw.target);
                ensure!(targets.len() <= 4096, "excessive I/O fan-out");
                for &e in targets {
                    add(map.by_entity[e as usize]);
                }
            }
        }
        if before == map.outputs.len() {
            map.stats.unresolved_outputs += 1;
        } else if raw.delay > 0. {
            map.stats.delayed += 1;
        }
        ensure!(map.outputs.len() <= 131072, "excessive I/O expansion");
    }
    Ok(())
}
