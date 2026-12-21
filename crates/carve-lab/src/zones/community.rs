//! Two pinned, data-only exports. Source IDs need not be unique, even
//! within a single file. Keep them separate from Carve's volume keys.
use super::*;
use carve_sim::game::ZoneMeta;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
mod pool;
pub use pool::seed_pool;

const PINS: [(&str, &str, &str); 2] = [
    (
        "wrldspawn/surf-zones",
        "51025635e19b833c00bb69c88559cea087434e0d",
        "08e87e1adf762189cdca87eaec92bd3656ba4b064c810fe0494260a1772ae18c",
    ),
    (
        "srcwr/zones-cstrike",
        "8bb4dfcfab35a14edd33aa53b047273b3fd27a00",
        "ab274942bb07cac0ed44e424e8d48e73e2cf27351c01ffd05cb7b394ea4edd86",
    ),
];

#[derive(Deserialize)]
struct BoxRow {
    id: u32,
    point_a: [f32; 3],
    point_b: [f32; 3],
    track: u16,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    target: String,
    #[serde(default)]
    form: u32,
    #[serde(default)]
    flags: u32,
    #[serde(default)]
    data: u32,
    dest: Option<[f32; 3]>,
}

pub(super) fn boxes_json(text: &str, mode: Mode) -> Result<(Vec<Zone>, usize)> {
    use ZoneKind::*;
    let rows: Vec<BoxRow> = serde_json::from_str(text)?;
    ensure!(
        !rows.is_empty() && rows.len() <= MAX_ZONES,
        "invalid export size"
    );
    let mut zones = Vec::<Zone>::new();
    let mut counts = BTreeMap::<_, u16>::new();
    let mut spawns = BTreeMap::new();
    let mut unsupported = 0;
    for r in rows {
        if r.form > 1 || r.flags != 0 || (r.form == 1 && r.target.is_empty()) {
            unsupported += 1;
            continue;
        }
        let kind = match r.kind.as_str() {
            "start" => Start,
            "stage" => Stage,
            "checkpoint" => Checkpoint,
            "end" => Finish,
            "autobhop" => AutoBhop,
            "nobhop" => NoBhop,
            "antiprespeed" if r.data > 0 => AntiPrespeed,
            "customspawn" => {
                let at = Vec3::from(r.dest.context("missing spawn position")?);
                ensure!(
                    spawns.insert(r.track, at).is_none(),
                    "ambiguous custom spawn"
                );
                continue;
            }
            _ => {
                unsupported += 1;
                continue;
            }
        };
        let track = r.track;
        let ordinal = counts.entry((track, kind)).or_default();
        let number = match kind {
            Stage | Checkpoint => {
                ensure!(r.data > 0, "ambiguous gate with no order");
                u16::try_from(r.data)?
            }
            Start | Finish => *ordinal,
            _ => *ordinal + 1,
        };
        *ordinal += 1;
        let a = Vec3::from(r.point_a);
        let b = Vec3::from(r.point_b);
        ensure!(a.is_finite() && b.is_finite(), "non-finite point");
        let bounds = Bounds::new(a.min(b), a.max(b));
        let speed_limit = match kind {
            Start => 350.,
            AntiPrespeed => r.data as f32,
            _ => 0.,
        };
        let meta = ZoneMeta {
            source_id: r.id,
            target: r
                .target
                .as_str()
                .try_into()
                .map_err(|_| anyhow::anyhow!("target too long"))?,
            // Only new starts acquire a ceiling. Never reinterpret saved course bytes.
            phys_clamp: if kind == Start {
                courses::start_cap(mode.physics(), mode, speed_limit)
            } else {
                0.
            },
        };
        let spawn = r
            .dest
            .map(Vec3::from)
            .filter(|p| *p != Vec3::ZERO && matches!(kind, Start | Stage))
            .map(|position| Pose {
                position,
                ..Pose::default()
            });
        let branch = zones
            .iter()
            .filter(|z| z.key() == (track, kind, number))
            .count() as u16;
        ensure!(
            !zones
                .iter()
                .any(|z| z.kind == kind && z.track == track && z.bounds == bounds),
            "ambiguous duplicate zone"
        );
        let z = Zone {
            track,
            kind,
            number,
            branch,
            bounds,
            meta,
            brush: 0,
            spawn,
            speed_limit,
        };
        z.validate()?;
        zones.push(z);
    }
    for (track, position) in spawns {
        let start = zones
            .iter_mut()
            .find(|z| z.kind == Start && z.track == track && z.bounds.contains(position))
            .context("custom spawn outside start")?;
        start.spawn = Some(Pose {
            position,
            ..Pose::default()
        });
        start.validate()?;
    }
    Ok((zones, unsupported))
}

pub(super) struct World {
    map: Map,
    directory: u32,
    extent: Bounds,
    props: usize,
}
impl World {
    pub(super) fn read(path: &Path, name: &str) -> Result<Self> {
        let p = std::env::var_os("CARVE_PROPS")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "props".into())
            .join(format!("{name}.cvp"));
        Self::read_with_props(path, Some(&p))
    }

    fn read_with_props(path: &Path, props: Option<&Path>) -> Result<Self> {
        let mut file = Bsp::open(path)?;
        let directory = file.header().directory_id();
        let hulls = match props {
            Some(p) if p.try_exists()? => {
                carve_bsp::collision::read_hulls(file.header(), File::open(p)?)?
            }
            _ => vec![],
        };
        let props = hulls.len();
        let level = file.level_with_props(hulls)?;
        let extent = level
            .models
            .first()
            .context("missing world model")?
            .bounds
            .expand(Vec3::splat(1.));
        let map = Map::compile(level)?;
        Ok(Self {
            map,
            directory,
            extent,
            props,
        })
    }

    /// Reject bad spawn poses without requiring ground under airborne
    /// checkpoints, movement volumes or finish beams.
    fn validate(&self, mode: carve_sim::Mode, zones: Vec<Zone>) -> Result<Courses> {
        let cfg = mode.physics();
        for z in &zones {
            ensure!(self.extent.overlaps(z.bounds), "outside world bounds");
            if let Some(p) = z.spawn {
                ensure!(
                    courses::supported(&self.map, cfg, p),
                    "unsupported explicit spawn on {}",
                    z.track
                );
            }
        }
        let courses = Courses::compile(&self.map, cfg, mode, 0, Source::Saved, zones)?;
        for c in &courses.tracks {
            if c.zones.iter().any(|z| z.kind == ZoneKind::Start) {
                ensure!(
                    courses::supported(&self.map, cfg, c.spawn),
                    "no supported start on track {} {:?} {:?}",
                    c.track,
                    c.spawn,
                    c.spawn_tier
                );
            }
        }
        Ok(courses)
    }

    pub(super) fn apply(
        &self,
        name: &str,
        mut zones: Vec<Zone>,
        db: Option<&mut Sqlite>,
        replace: bool,
    ) -> Result<Courses> {
        ensure!(!zones.is_empty(), "no supported zones");
        let mut output = None;
        let mut existing = Vec::new();
        if let Some(db) = db {
            let key =
                db.map_gameplay(name, self.directory, self.map.collision.content.map_sha256)?;
            existing = db.zones(key)?;
            output = Some((db, key));
        }
        let validated = self.validate(carve_sim::Mode::for_map(name), zones.clone())?;
        let mut retained = BTreeSet::new();
        if zones.iter().any(|z| z.kind.movement()) {
            let old = Courses::discover(
                &self.map,
                Physics::for_map(name),
                name,
                self.directory,
                0,
                existing.clone(),
            )?;
            for track in old.tracks.iter().filter(|t| t.complete) {
                if !replace || validated.track(track.track).is_none_or(|t| !t.complete) {
                    retained.insert(track.track);
                    zones.retain(|z| z.track != track.track || z.kind.movement());
                    zones.extend(track.zones.iter().copied().filter(|z| !z.kind.movement()));
                }
            }
        }
        if !replace {
            for z in existing {
                if retained.contains(&z.track) && !z.kind.movement() {
                    continue;
                }
                if let Some(other) = zones.iter().find(|o| o.volume() == z.volume()) {
                    ensure!(
                        *other == z,
                        "ambiguous conflict with saved zone, use --replace"
                    );
                } else {
                    zones.push(z);
                }
            }
        }
        let courses = self.validate(carve_sim::Mode::for_map(name), zones)?;
        if let Some((db, key)) = output {
            let list = courses.zones();
            db.replace_zones(key, &list)?;
            ensure!(db.zones(key)? == list, "stored zone mismatch");
        }
        Ok(courses)
    }
}

pub(super) fn read(path: &Path) -> Result<String> {
    let mut text = String::new();
    const MAX: u64 = 16 * 1024 * 1024;
    File::open(path)?.take(MAX + 1).read_to_string(&mut text)?;
    ensure!(text.len() <= MAX as usize, "zone export exceeds 16 MiB");
    Ok(text)
}

pub fn bulk(maps: &Path, root: &Path, out: Option<&Path>) -> Result<()> {
    let mut db = out.map(Sqlite::open).transpose()?;
    let mut sources = vec![];
    for (repo, rev, sha) in PINS {
        let stem = format!("{}-{rev}", repo.split('/').next_back().context("repo")?);
        let mut hash = Sha256::new();
        std::io::copy(
            &mut File::open(root.join(format!("{stem}.tar.gz")))?,
            &mut hash,
        )?;
        ensure!(
            format!("{:x}", hash.finalize()) == sha,
            "archive digest mismatch for {repo}"
        );
        println!("source={repo} revision={rev} archive_sha256={sha}");
        let dir = root.join(stem).join("z");
        ensure!(dir.is_dir(), "missing staged z/ directory");
        sources.push((repo, dir));
    }
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(maps)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("bsp"))
        {
            paths.push(path);
        }
    }
    paths.sort();
    let mut totals = [[0usize; 5]; 2];
    let mut failures = 0;
    let mut covered = 0;
    let mut rows = 0;
    for path in &paths {
        let name = path
            .file_stem()
            .and_then(|n| n.to_str())
            .context("bad BSP name")?;
        let world = match World::read(path, name) {
            Ok(w) => w,
            Err(e) => {
                failures += 1;
                println!("{name} bsp_error={e:#}");
                continue;
            }
        };
        println!(
            "map={name} directory={:08x} hulls={}",
            world.directory, world.props
        );
        let mut matched = false;
        for (i, (repo, dir)) in sources.iter().enumerate() {
            let src = dir.join(format!("{}.json", name.to_ascii_lowercase()));
            if !src.try_exists()? {
                totals[i][4] += 1;
                continue;
            }
            matched = true;
            let mut checksum = String::new();
            let result = (|| -> Result<_> {
                let text = read(&src)?;
                checksum = format!("{:x}", Sha256::digest(text.as_bytes()));
                let (zones, skipped) = boxes_json(&text, Mode::for_map(name))?;
                rows += skipped;
                ensure!(skipped == 0, "unsupported rows={skipped}");
                for track in zones
                    .iter()
                    .filter(|z| !z.kind.movement())
                    .map(|z| z.track)
                    .collect::<BTreeSet<_>>()
                {
                    ensure!(
                        [ZoneKind::Start, ZoneKind::Finish]
                            .iter()
                            .all(|kind| zones.iter().any(|z| z.track == track && z.kind == *kind)),
                        "ambiguous incomplete track {track}"
                    );
                }
                let count = zones.len();
                let c = world.apply(name, zones, db.as_mut(), false)?;
                Ok(format!(
                    "rows={count} tracks={} movement={}",
                    c.tracks.len(),
                    c.zones().iter().filter(|z| z.kind.movement()).count()
                ))
            })();
            let (index, reason) = match result {
                Ok(detail) => (0, detail),
                Err(e) => {
                    let msg = format!("{e:#}");
                    let index = if msg.starts_with("ambiguous") {
                        2
                    } else if msg.starts_with("unsupported rows") {
                        3
                    } else {
                        1
                    };
                    (index, msg)
                }
            };
            totals[i][index] += 1;
            println!(
                "{name} {repo} {} {reason} json_sha256={checksum}",
                ["accepted", "rejected", "ambiguous", "unsupported"][index]
            );
        }
        covered += usize::from(matched);
    }
    for ((repo, _), [accepted, rejected, ambiguous, unsupported, missing]) in
        sources.iter().zip(totals)
    {
        println!(
            "summary {repo} accepted={accepted} rejected={rejected} ambiguous={ambiguous} unsupported={unsupported} missing={missing}"
        );
    }
    println!(
        "maps={} bsp_failures={failures} matched_maps={covered} unsupported_rows={rows}",
        paths.len()
    );
    ensure!(failures == 0, "BSP failures");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use carve_plugins::{Host, courses::SpawnTier};
    use carve_sim::{
        PLAYER_SOLID, Player, Style, TraceWorld, UserCmd, buttons,
        game::{CourseRules, MapState},
    };

    /// Read-only pool audit. Distinguish the volume height from headroom
    /// above the floor, especially for boxes extending below the map.
    #[test]
    #[ignore = "set MAPS and STAGED_BHOP to the read-only BSP and JSON directories"]
    fn start_headroom() -> Result<()> {
        let maps = std::path::PathBuf::from(std::env::var_os("MAPS").context("MAPS")?);
        let staged =
            std::path::PathBuf::from(std::env::var_os("STAGED_BHOP").context("STAGED_BHOP")?);
        let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("../carve-plugins/courses");
        let hull = Physics::BHOP.body.hull(false);
        for (pool, dir, ext) in [("bundled", bundled, "zones"), ("staged", staged, "json")] {
            let mut rows = 0;
            let mut paths = std::fs::read_dir(dir)?
                .map(|e| e.map(|e| e.path()))
                .collect::<std::io::Result<Vec<_>>>()?;
            paths.sort();
            for path in paths {
                let name = path.file_stem().and_then(|v| v.to_str()).context("name")?;
                if !name.starts_with("bhop_") || !path.extension().is_some_and(|s| s == ext) {
                    continue;
                }
                let text = std::fs::read_to_string(&path)?;
                let zones = if ext == "json" {
                    boxes_json(&text, Mode::Bhop)?.0
                } else {
                    courses::parse(&text)?
                };
                let world = World::read(&maps.join(format!("{name}.bsp")), name)?;
                let layout = Courses::compile(
                    &world.map,
                    Physics::BHOP,
                    carve_sim::Mode::Bhop,
                    0,
                    if ext == "json" {
                        Source::Saved
                    } else {
                        Source::Local
                    },
                    zones,
                )
                .with_context(|| name.to_owned())?;
                let io = MapState::default();
                let solid = world.map.world(&io);
                for c in &layout.tracks {
                    for (i, z) in c
                        .zones
                        .iter()
                        .enumerate()
                        .filter(|(_, z)| z.kind == ZoneKind::Start)
                    {
                        let b = z.bounds;
                        let origin = z.spawn.unwrap_or(c.spawn).position;
                        let origin = if c.contains(i, origin, hull) {
                            origin
                        } else {
                            b.center()
                        };
                        let probe = |start: Vec3| {
                            let ground = solid.trace(
                                start,
                                start.with_z(b.min.z - hull.max.z - 2.),
                                hull,
                                PLAYER_SOLID,
                            );
                            (ground.hit()
                                && !ground.start_solid
                                && ground.normal.z >= 0.7
                                && b.overlaps(hull.translated(ground.end)))
                            .then_some(ground.end.z)
                        };
                        let at = probe(origin);
                        let mut floor = at;
                        for x in 1..=5 {
                            for y in 1..=5 {
                                for n in 1..=3 {
                                    let p = b.min
                                        + (b.max - b.min)
                                            * Vec3::new(
                                                x as f32 / 6.,
                                                y as f32 / 6.,
                                                n as f32 / 4.,
                                            );
                                    floor = floor.or_else(|| probe(p));
                                }
                            }
                        }
                        rows += 1;
                        println!(
                            "start {pool} {name} {} {} height={:.3} headroom={:.3} floorless={} origin_floor={} compiled_floorless={} policy={:?} booster={}",
                            z.track,
                            z.number,
                            b.max.z - b.min.z,
                            floor.map_or(-1., |v| b.max.z - v),
                            floor.is_none(),
                            at.is_some(),
                            c.floorless(i),
                            c.start_policy(i),
                            world.map.launch_at(b, hull)
                        );
                    }
                }
            }
            ensure!(rows > 0, "empty audit");
            println!("{pool} starts={rows}");
        }
        Ok(())
    }

    #[test]
    fn source_identity_is_not_the_volume_key() -> Result<()> {
        let sample = r#"[{"id":55,"point_a":[1,1,1],"point_b":[0,0,0],"track":0,"type":"start"},
                       {"id":55,"point_a":[0,2,0],"point_b":[1,3,1],"track":0,"type":"start"},
                       {"id":55,"point_a":[0,0,0],"point_b":[1,1,1],"track":0,"type":"autobhop","target":"test"},
                       {"id":55,"point_a":[0,0,0],"point_b":[1,1,1],"track":0,"type":"nojump"}]"#;
        let (z, n) = boxes_json(sample, Mode::Surf)?;
        assert_eq!(n, 1);
        assert_eq!(z[0].number, 0);
        assert_eq!(z[1].number, 1);
        assert_eq!(z[2].bounds, z[0].bounds);
        assert_eq!(z[2].meta.source_id, 55);
        assert_eq!(z[2].meta.target.as_str(), "test");
        assert!(boxes_json(&sample.replace("[1,3,1]", "[1,2,1]"), Mode::Surf).is_err());
        assert!(boxes_json(&sample.replace("test", &"a".repeat(65)), Mode::Surf).is_err());
        Ok(())
    }

    #[test]
    fn imported_starts_keep_their_mode_specific_launch_policy() -> Result<()> {
        use carve_bsp::{
            Entities,
            collision::{CollisionBuilder, Level, SOLID},
        };
        use carve_sim::game::StartPolicy;
        let mut b = CollisionBuilder::default();
        b.cuboid(
            Bounds::new(Vec3::splat(-2000.), Vec3::new(2000., 2000., 0.)),
            SOLID,
            0,
        )?;
        let map = Map::compile(Level {
            collision: b.finish(),
            entities: Entities::parse(
                br#"{ "classname" "worldspawn" }
                { "classname" "info_player_terrorist" "origin" "0 0 1" }"#
                    .to_vec(),
            )?,
            models: vec![carve_bsp::Model {
                bounds: Bounds::new(Vec3::splat(-2000.), Vec3::splat(2000.)),
                entity: Some(0),
                origin: Vec3::ZERO,
                rotation: carve_bsp::Mat3::IDENTITY,
                head: 0,
                faces: 0..0,
            }],
        })?;
        let json = r#"[
            {"id":1,"point_a":[-500,-500,-2],"point_b":[500,500,130],"track":0,"type":"start","dest":[0,0,1]},
            {"id":2,"point_a":[900,-500,-2],"point_b":[910,500,130],"track":0,"type":"end"}
        ]"#;
        for (mode, name, clamp) in [
            (Mode::Surf, "surf_test", 350.),
            (Mode::Bhop, "bhop_test", 0.),
        ] {
            let (zones, _) = boxes_json(json, mode)?;
            let cfg = mode.physics();
            let mut db = Sqlite::memory()?;
            let id = db.map(name, 42)?;
            db.replace_zones(id, &zones)?;
            let mut host = Host::new(&map, cfg, Box::new(db), name, 42, 0)?;
            assert_eq!(host.courses().source, Source::Saved);
            let course = host.courses().track(0).context("main")?;
            assert_eq!(course.zones[0].speed_limit, 350.);
            assert_eq!(course.zones[0].meta.phys_clamp, clamp);
            if mode == Mode::Bhop {
                assert_eq!(course.start_policy(0), StartPolicy::SingleLaunchNoBhop);
            }
            let mut r = host.join(&map, "fixture", false)?;
            host.command(&map, &mut r, "!r")?;
            for _ in 0..20 {
                let cmd = r.player.look();
                host.step(&map, &mut r, cmd)?;
                if r.player.grounded() {
                    break;
                }
            }
            assert!(r.player.grounded());
            if mode == Mode::Surf {
                let cmd = UserCmd {
                    buttons: buttons::JUMP,
                    ..r.player.look()
                };
                assert!(host.step(&map, &mut r, cmd)?.movement.jumped);
            } else {
                assert!(r.io.start_land_lock);
            }
            for _ in 0..if mode == Mode::Surf { 20 } else { 50 } {
                let mut cmd = UserCmd {
                    forward: 400.,
                    buttons: buttons::FORWARD,
                    ..r.player.look()
                };
                if mode == Mode::Surf {
                    cmd.buttons |= buttons::JUMP;
                    r.player.velocity.x = 450.;
                }
                host.step(&map, &mut r, cmd)?;
                assert_eq!(r.phase(), carve_plugins::Phase::Ready);
                assert!(!r.context().invalid_prespeed);
                if mode == Mode::Surf {
                    assert!(
                        (349.99..=350.).contains(&r.player.speed()),
                        "{:?}",
                        r.player
                    );
                } else {
                    assert!(r.player.grounded() && !r.io.start_land_lock);
                    assert!(r.player.speed() <= r.player.style.ground_start_cap(cfg.run_speed));
                }
            }
            if mode == Mode::Bhop {
                assert!(r.player.speed() >= cfg.run_speed - 1., "{:?}", r.player);
            }
        }
        Ok(())
    }

    fn inject(map: &Map, course: &CourseRules, pad: &Zone) -> Result<Player> {
        let cfg = Physics::SURF;
        let hull = cfg.body.hull(false);
        let state = MapState::default();
        for f in [0., -0.5, 0.5, -0.8, 0.8] {
            for g in [0., -0.5, 0.5] {
                let top = pad.bounds.center() + pad.bounds.half_size() * Vec3::new(f, g, 0.8);
                let floor = map.world(&state).trace(
                    top,
                    top.with_z(pad.bounds.min.z - hull.max.z),
                    hull,
                    PLAYER_SOLID,
                );
                if floor.start_solid
                    || !floor.hit()
                    || floor.normal.z < 0.7
                    || !pad.bounds.overlaps(hull.translated(floor.end))
                {
                    continue;
                }
                let mut p = Player {
                    position: floor.end,
                    ground: Some(floor.entity),
                    velocity: Vec3::X * 650.,
                    old_buttons: buttons::JUMP,
                    ..Default::default()
                };
                let start = p;
                let r = map.step_course(
                    &cfg,
                    Some(course),
                    &mut p,
                    &mut state.clone(),
                    UserCmd {
                        buttons: buttons::JUMP,
                        ..Default::default()
                    },
                );
                if !r.died && !r.teleported && !r.block_reset {
                    ensure!(
                        r.movement.jumped && p.speed() == 650.,
                        "failed held takeoff for {}",
                        pad.meta.target
                    );
                    return Ok(start);
                }
            }
        }
        bail!("no supported pose in {}", pad.meta.target)
    }

    #[test]
    #[ignore = "requires local BSPs, staged exports and optional CVPs"]
    fn real_restarts_and_seven_imported_pads() -> Result<()> {
        let maps = std::path::PathBuf::from(std::env::var_os("MAPS").context("set MAPS")?);
        for (name, tier) in [
            ("surf_ace", SpawnTier::Authored),
            ("surf_boring", SpawnTier::FailureReturn),
            ("surf_aether", SpawnTier::FailureReturn),
        ] {
            let world = World::read(&maps.join(format!("{name}.bsp")), name)?;
            let map = &world.map;
            let cfg = Physics::SURF;
            let mut host = Host::new(
                map,
                cfg,
                Box::new(Sqlite::memory()?),
                name,
                world.directory,
                0,
            )?;
            let mut r = host.join(map, "fixture", false)?;
            r.player.position = map.spawns.first().context("missing lobby")?.position;
            let lobby = r.player.position;
            host.command(map, &mut r, "!r")?;
            let first = host.courses().track(0).context("track")?;
            assert_eq!(first.spawn_tier, tier, "{name}");
            assert_ne!(lobby, r.player.position);
            assert_eq!(r.player.position, first.spawn.position);
            assert!(courses::supported(map, cfg, first.spawn));
            println!("{name} {:?} {:?}", tier, first.spawn.position);
            if name != "surf_ace" {
                continue;
            }
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scratch/ref_zones");
            let file = root.join(format!("surf-zones-{}/z/{name}.json", PINS[0].1));
            let (zones, skipped) = boxes_json(&read(&file)?, Mode::Surf)?;
            assert_eq!(skipped, 0);
            let mut db = Sqlite::memory()?;
            let courses = world.apply(name, zones.clone(), Some(&mut db), false)?;
            let main = courses.track(0).context("main")?;
            assert!(main.complete);
            assert_eq!(first.gates.len(), main.gates.len());
            assert_eq!(first.spawn, main.spawn);
            let bonus = courses.track(1).context("bonus")?;
            assert_eq!(
                bonus
                    .zones
                    .iter()
                    .filter(|z| z.kind == ZoneKind::Start)
                    .count(),
                2
            );
            let pads: Vec<_> = main
                .zones
                .iter()
                .filter(|z| z.kind == ZoneKind::AutoBhop)
                .collect();
            assert_eq!(pads.len(), 7);
            assert!(main.zones.iter().any(|z| z.kind == ZoneKind::Stage
                && z.number == 2
                && z.bounds.overlaps(pads[0].bounds)));
            let mut poses = vec![];
            for (index, pad) in pads.into_iter().enumerate() {
                assert_eq!(pad.meta.target.as_str(), format!("a{}", index + 1));
                assert!(zones.contains(pad));
                let at = inject(map, main, pad)?;
                poses.push(at);
                for (rules, style) in [
                    (None, Style::Normal),
                    (Some(main.rules.as_ref()), Style::Scroll),
                ] {
                    let mut p = Player { style, ..at };
                    let step = map.step_course(
                        &cfg,
                        rules,
                        &mut p,
                        &mut MapState::default(),
                        UserCmd {
                            buttons: buttons::JUMP,
                            ..Default::default()
                        },
                    );
                    assert!(!step.movement.jumped);
                }
                println!(
                    "{} supported, held takeoff, controls grounded",
                    pad.meta.target
                );
            }
            let movement = zones.into_iter().filter(|z| z.kind.movement()).collect();
            let edited = world.apply(name, movement, Some(&mut db), true)?;
            assert_eq!(edited.track(0).context("main")?.digest(), main.digest());
            super::super::udp::exercise(&maps.join(format!("{name}.bsp")), db, &poses)?;
        }
        Ok(())
    }
}
