use anyhow::{Context, Result, ensure};
use carve_bsp::{Bsp, Vec3, collision::PLAYER_SOLID};
use carve_sim::{
    Body, Physics, TraceWorld, UserCmd, buttons,
    game::{Map, MapState, MapStats},
};
use std::{fs, path::Path};

#[derive(Default)]
struct Totals {
    v19: usize,
    v20: usize,
    compressed: usize,
    displaced: usize,
    broken_archive: usize,
    hull_triangles: usize,
    clear: usize,
    blocked: usize,
    steps: usize,
    stats: MapStats,
}

fn checkpoint(s: &MapState) -> Result<Vec<u8>> {
    let mut b = vec![];
    s.write_checkpoint(&mut b)?;
    Ok(b)
}
fn inspect(path: &Path, t: &mut Totals) -> Result<()> {
    let name = path
        .file_stem()
        .context("missing map name")?
        .to_string_lossy();
    let mut bsp = Bsp::open(path)?;
    use carve_bsp::collision::cooked::{Provenance, Source, cook, decode};
    let level = bsp.level()?;
    let source = Source {
        directory: bsp.header().directory_id(),
        gameplay: bsp.stats().gameplay_crc,
        supplement: 0,
    };
    let bytes = cook(&level, source, Provenance::LocalCache)?;
    let (decoded, info) = decode(&bytes)?;
    ensure!(info.source == source, "inconsistent cooked header");
    let map = Map::compile(level)?;
    let cooked = Map::compile(decoded)?;
    ensure!(
        map.stats == cooked.stats
            && map.collision.content == cooked.collision.content
            && map.spawns == cooked.spawns,
        "cooked identity or entity mismatch"
    );
    let header = bsp.header();
    let stats = map.stats;
    let geom = map.collision.stats;
    ensure!(!bsp.stats().read_assets(), "gameplay read graphics data");
    let broken = header.checked(carve_bsp::lump::PAK).is_err();
    let mut clear = 0;
    let mut count = 0;
    for body in [Body::Standard, Body::Css] {
        let cfg = Physics {
            body,
            ..Physics::for_map(&name)
        };
        let mut io = MapState::default();
        let mut at = None;
        for &spawn in &map.spawns {
            let p = spawn.position;
            let tr =
                map.world(&io)
                    .trace(p, p - Vec3::Z * 256., cfg.body.hull(false), PLAYER_SOLID);
            ensure!(
                tr.end.is_finite() && tr.normal.is_finite() && (0.0..=1.0).contains(&tr.fraction),
                "invalid spawn trace"
            );
            count += 1;
            if !tr.start_solid {
                clear += 1;
                at.get_or_insert(spawn);
            }
        }
        let mut player = at.context("no clear spawn")?.spawn();
        let mut replica = player;
        let mut other = io.clone();
        for n in 0..192 {
            let cmd = UserCmd {
                pitch: spawn_pitch(n),
                yaw: player.yaw + 0.3,
                forward: 400.,
                side: if n % 48 < 24 { 400. } else { -400. },
                buttons: buttons::JUMP
                    | if (64..90).contains(&n) {
                        buttons::DUCK
                    } else {
                        0
                    },
                up: 0.,
            };
            let a = map.step(&cfg, &mut player, &mut io, cmd);
            let b = cooked.step(&cfg, &mut replica, &mut other, cmd);
            ensure!(
                a == b
                    && player.words() == replica.words()
                    && player == replica
                    && io == other
                    && checkpoint(&io)? == checkpoint(&other)?,
                "nondeterministic tick {n}"
            );
            ensure!(
                player.position.is_finite() && player.velocity.is_finite() && !a.overflow,
                "invalid movement or map I/O tick {n}"
            );
            t.steps += 1;
        }
    }
    let s = &mut t.stats;
    macro_rules! total {
        ($($field:ident),+) => {$(s.$field+=stats.$field;)+};
    }
    total!(
        entities,
        triggers,
        teleports,
        missing_destinations,
        missing_landmarks,
        missing_filters,
        blocks,
        unlinked_blocks,
        outputs,
        malformed_outputs,
        unsupported_outputs,
        unresolved_outputs,
        actions,
        delayed,
        pushes,
        autohop_zones,
        speed_limits,
        fragile_panes,
        linear_movers,
        conveyors,
        contact_panels,
        rotating_doors,
        speed_modifiers,
        movement_zones,
        filters,
        unsupported_triggers
    );
    t.v19 += usize::from(header.version == 19);
    t.v20 += usize::from(header.version == 20);
    t.compressed += usize::from(header.compressed());
    t.displaced += usize::from(geom.grids > 0);
    t.hull_triangles += geom.hull_triangles;
    t.broken_archive += usize::from(broken);
    t.clear += clear;
    t.blocked += count - clear;
    println!(
        "{name},v{},{},{},{},{},{},{clear},{count},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
        header.version,
        u8::from(header.compressed()),
        bsp.stats().bytes,
        geom.solid_brushes,
        geom.grids,
        geom.hull_triangles,
        stats.entities,
        stats.triggers,
        stats.teleports,
        stats.pushes,
        stats.filters,
        stats.blocks,
        stats.unlinked_blocks,
        stats.outputs,
        stats.actions,
        stats.delayed,
        stats.malformed_outputs,
        stats.unsupported_outputs,
        stats.unresolved_outputs,
        stats.missing_destinations,
        stats.missing_landmarks,
        stats.missing_filters,
        stats.unsupported_triggers,
        u8::from(broken),
        bsp.stats().read_assets(),
        stats.autohop_zones,
        stats.speed_limits,
        stats.fragile_panes,
        stats.speed_modifiers,
        stats.movement_zones,
        stats.linear_movers,
        stats.conveyors,
        stats.contact_panels,
        stats.rotating_doors
    );
    Ok(())
}

fn spawn_pitch(tick: i32) -> f32 {
    (tick % 24 - 12) as f32
}

pub fn sweep(dir: &Path) -> Result<()> {
    let mut files = fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.retain(|p| p.extension().is_some_and(|s| s.eq_ignore_ascii_case("bsp")));
    files.sort();
    ensure!(!files.is_empty(), "no .bsp files");
    let mut t = Totals::default();
    let mut failed = 0;
    println!(
        "map,version,compressed,read_bytes,solids,grids,triangles,clear,spawns_both,entities,triggers,teleports,pushes,filters,blocks,unlinked,outputs,actions,delayed,malformed,unsupported,unresolved,missing_dest,missing_landmark,missing_filter,unsupported_triggers,broken_pak,asset_reads,autohop_zones,speed_limits,fragile_panes,speed_modifiers,movement_zones,linear_movers,conveyors,contact_panels,rotating_doors"
    );
    for path in &files {
        if let Err(e) = inspect(path, &mut t) {
            eprintln!("FAIL {} {e:#}", path.display());
            failed += 1;
        }
    }
    eprintln!(
        "pass={}/{} failed={failed} v19={} v20={} compressed={} displacement={} hull_triangles={} broken_pak={} spawns={}/{} paired_steps={} {:?}",
        files.len() - failed,
        files.len(),
        t.v19,
        t.v20,
        t.compressed,
        t.displaced,
        t.hull_triangles,
        t.broken_archive,
        t.clear,
        t.clear + t.blocked,
        t.steps,
        t.stats
    );
    ensure!(failed == 0, "{failed} maps failed");
    Ok(())
}
