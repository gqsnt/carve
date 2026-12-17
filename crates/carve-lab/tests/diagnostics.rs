//! Opt-in local map qualification. No discovery, downloads or writes.
use anyhow::{Context, Result, ensure};
use carve_bsp::{Bsp, Entity};
use carve_sim::{
    Body, Equip, MoveMode, PLAYER_SOLID, Physics, Player, TraceWorld, UserCmd, Vec3, buttons,
    game::{Map, MapState, SoundAction},
};
use std::path::PathBuf;

fn load(stem: &str) -> Result<(Map, u32)> {
    let dir = PathBuf::from(
        std::env::var_os("CARVE_DIAGNOSTIC_MAPS").context("set CARVE_DIAGNOSTIC_MAPS")?,
    );
    let path = dir.join(format!("{stem}.bsp"));
    let game = std::env::var_os("CARVE_GAME").map(PathBuf::from);
    let mut bsp = Bsp::open(&path)?;
    let hulls = carve_lab::import::read(&mut bsp, &path, game.as_deref())?;
    Ok((
        Map::compile(bsp.level_with_props(hulls)?)?,
        bsp.header().directory_id(),
    ))
}

fn press(map: &Map, e: Entity<'_>, initial: &MapState) -> Result<MapState> {
    let center = map.models[e.model().context("missing model")?]
        .bounds
        .center();
    let shoot = e.flags() & 512 != 0;
    let mut count = 0;
    let mut first = None;
    // Independent poses in an eye-height shell. Reject positions where
    // the actual 32 x 32 x 62 player hull would intersect a solid.
    for range in [90., 72., 54., if shoot { 160. } else { 38. }] {
        for elevation in [0_f32, 30., 55., 75., 90., -30., -55.] {
            for azimuth in (0..360).step_by(30) {
                let mut cmd = UserCmd::look(elevation, azimuth as f32);
                cmd.buttons = if shoot {
                    buttons::ATTACK | Equip::Glock.bits()
                } else {
                    buttons::USE
                };
                let mut io = initial.clone();
                let feet = center - cmd.axes().0 * range - Vec3::Z * 64.;
                if map
                    .world(&io)
                    .trace(feet, feet, Body::Css.hull(false), PLAYER_SOLID)
                    .hit()
                {
                    continue;
                }
                let mut p = Player {
                    position: feet,
                    velocity: Vec3::Z * 4.,
                    ..Default::default()
                };
                let r = map.step(&Physics::BHOP, &mut p, &mut io, cmd);
                if r.button_pressed == e.id {
                    ensure!(!r.overflow);
                    count += 1;
                    first.get_or_insert(io);
                }
            }
        }
    }
    println!(
        "{} {} flags={} accepted poses={count}",
        e.string("model"),
        e.string("targetname"),
        e.flags()
    );
    ensure!(count >= 2, "unreachable switch {}", e.string("model"));
    first.context("no accepted pose")
}

fn switched(map: &Map, io: &MapState, name: &str) -> bool {
    map.brush_changes(io).any(|(id, on)| {
        !on && map
            .entities
            .get(id)
            .is_some_and(|e| e.string("targetname") == name)
    })
}

#[test]
#[ignore = "local map supplied explicitly"]
fn monster_buttons_and_delayed_progression() -> Result<()> {
    let (map, _) = load("bhop_monster_jam")?;
    let mut n = 0;
    for e in map.entities.iter().filter(|e| e.class() == "func_button") {
        ensure!(!map.block(e.id), "progression switch became a block");
        let mut io = press(&map, e, &MapState::default())?;
        n += 1;
        let sequence: &[(u32, &str, bool)] = match e.string("model") {
            "*1" => &[(400, "mh", true), (4500, "mh", false)],
            "*51" => &[
                (1900, "dt", true),
                (2149, "md", false),
                (2150, "md", true),
                (2150, "md2", true),
                (4500, "md", false),
                (4500, "md2", false),
            ],
            "*60" => &[(100, "bw", true), (1400, "bw", false)],
            "*75" => &[
                (900, "m1", true),
                (900, "m2", true),
                (2050, "db", true),
                (4000, "m1", false),
                (5700, "db", false),
            ],
            "*81" => &[
                (1, "cu", true),
                (200, "ctm", true),
                (200, "lin", true),
                (200, "m3d", true),
            ],
            "*102" => &[(1500, "mb", true), (1600, "bd", true), (3400, "mb", false)],
            "*312" => &[(0, "d", true), (2000, "d", false)],
            _ => &[],
        };
        // Isolate only the event queue from further physical contacts.
        let mut observer = Player {
            mode: MoveMode::Noclip,
            ..Default::default()
        };
        let mut now = 0;
        for &(at, name, off) in sequence {
            while now < at {
                let s = map.step(&Physics::BHOP, &mut observer, &mut io, UserCmd::default());
                ensure!(!s.overflow);
                now += 1;
                if e.string("model") == "*51" && matches!(now, 500 | 800 | 4500) {
                    let expected = match now {
                        500 => ("jot", SoundAction::Play),
                        800 => ("ds", SoundAction::Stop),
                        _ => ("ds", SoundAction::Play),
                    };
                    let count = s
                        .sounds
                        .into_iter()
                        .flatten()
                        .filter(|sound| {
                            map.entities
                                .get(u32::from(sound.entity))
                                .is_some_and(|target| {
                                    (target.string("targetname"), sound.action) == expected
                                })
                        })
                        .count();
                    ensure!(count == 2, "sound {expected:?} tick {now}, got {count}");
                    println!("*51 +{now}t {expected:?} emitters={count}");
                }
            }
            ensure!(switched(&map, &io, name) == off, "{name} off={off} at {at}");
        }
    }
    ensure!(n == 10);
    Ok(())
}

#[test]
#[ignore = "local map supplied explicitly"]
fn monster_finish_room_has_a_clear_entry_and_supported_button_pad() -> Result<()> {
    use carve_plugins::courses::Courses;
    use carve_sim::game::ZoneKind;
    let (map, crc) = load("bhop_monster_jam")?;
    let courses = Courses::discover(&map, Physics::BHOP, "bhop_monster_jam", crc, 0, vec![])?;
    let race = courses.track(0).context("no main track")?;
    let end = race
        .zones
        .iter()
        .position(|z| z.kind == ZoneKind::Finish)
        .context("no finish")?;
    let named = |name: &str| {
        map.entities
            .iter()
            .find(|e| e.string("targetname") == name)
            .map(|e| e.origin())
            .context("missing target")
    };
    let from = named("ff")?;
    let mut io = MapState::default();
    let mut p = Player {
        position: from,
        ..Default::default()
    };
    let hull = Body::Css.hull(false);
    ensure!(!map.world(&io).trace(from, from, hull, PLAYER_SOLID).hit());
    ensure!(!race.contains(end, from, hull));
    for n in 1..=80 {
        let r = map.step(&Physics::BHOP, &mut p, &mut io, UserCmd::default());
        ensure!(!r.teleported && !r.died);
        if race.contains(end, p.position, hull) {
            println!(
                "room entry on tick {n} of a stationary drop from {from} at {}",
                p.position
            );
            break;
        }
    }
    ensure!(race.contains(end, p.position, hull));
    let button = named("endbut")?;
    for dir in [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y] {
        let at = button + dir * 30. + Vec3::Z * 64.;
        let hit = map
            .world(&io)
            .trace(at, at - Vec3::Z * 144., hull, PLAYER_SOLID);
        ensure!(hit.hit() && !hit.start_solid && hit.normal.z >= 0.7);
        ensure!(
            race.contains(end, hit.end, hull)
                && !map
                    .world(&io)
                    .trace(hit.end, hit.end, hull, PLAYER_SOLID)
                    .hit()
        );
        println!("clear finish support {} n={}", hit.end, hit.normal);
    }
    Ok(())
}

#[test]
#[ignore = "local map supplied explicitly"]
fn exocube_selector_uses_the_authored_brush_and_break_sequence() -> Result<()> {
    let (map, _) = load("surf_exocube")?;
    let content = map.collision.content;
    let mut io = MapState::default();
    let selector = map
        .entities
        .iter()
        .find(|e| e.model() == Some(180))
        .context("missing trigger")?;
    ensure!(selector.class() == "trigger_once");
    let glass = map
        .entities
        .iter()
        .find(|e| e.string("targetname") == "break_1lvl_ha_me")
        .context("missing glass")?;
    let easy = map
        .entities
        .iter()
        .find(|e| e.string("targetname") == "but_e")
        .context("missing button")?;
    let from = map.models[glass.model().context("missing glass model")?]
        .bounds
        .center()
        .with_z(-3700.);
    let glass_hit = |state: &MapState| {
        map.world(state)
            .trace(
                from,
                from - Vec3::Z * 660.,
                Body::Css.hull(false),
                PLAYER_SOLID,
            )
            .entity
            == glass.id
    };
    ensure!(glass_hit(&io), "no initial glass on main line");
    let mut p = Player {
        // The spawn walkway crosses the upper part of the trigger.
        position: map.models[180]
            .bounds
            .center()
            .with_z(map.spawns.first().context("missing spawn")?.position.z),
        ..Default::default()
    };
    ensure!(
        !map.world(&io)
            .trace(p.position, p.position, Body::Css.hull(false), PLAYER_SOLID)
            .hit()
    );
    let step = map.step(&Physics::SURF, &mut p, &mut io, UserCmd::default());
    ensure!(
        !step.overflow
            && step.fired > 0
            && io.targetname(&map) == "reset"
            && switched(&map, &io, "lvl1_ha_me_e")
    );
    ensure!(
        glass_hit(&io),
        "trigger alone must not break the second layer"
    );
    let repeat = map.step(&Physics::SURF, &mut p, &mut io, UserCmd::default());
    ensure!(repeat.fired == 0);
    let easy_io = press(&map, easy, &io)?;
    ensure!(switched(&map, &easy_io, "break_1lvl_ha_me") && !glass_hit(&easy_io));
    ensure!(glass_hit(&MapState::default()) && content == map.collision.content);
    println!(
        "selector trigger fired={} then {}, easy removes *{} for activating runner",
        step.fired,
        repeat.fired,
        glass.model().unwrap_or_default()
    );
    Ok(())
}
