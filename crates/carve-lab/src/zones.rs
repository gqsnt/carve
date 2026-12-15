//! Import box-shaped timing volumes. Read data exports only. SQL text and
//! server commands are never interpreted.
use anyhow::{Context, Result, bail, ensure};
use carve_bsp::{Bounds, Bsp, Vec3};
use carve_db::{MAX_ZONES, Sqlite, Storage, Zone, ZoneKind};
use carve_plugins::courses::{self, Courses, Source};
use carve_sim::{
    Physics,
    game::{Map, Pose},
};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

struct Row<'a> {
    keys: &'a csv::StringRecord,
    values: &'a csv::StringRecord,
}
impl Row<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.keys
            .iter()
            .position(|k| k.eq_ignore_ascii_case(key))
            .and_then(|i| self.values.get(i))
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("null"))
    }
    fn value(&self, key: &str) -> Result<&str> {
        self.get(key).with_context(|| format!("missing {key}"))
    }
    fn point(&self, key: &str) -> Result<Vec3> {
        let n = |axis| -> Result<f32> { Ok(self.value(&format!("{key}_{axis}"))?.parse()?) };
        let p = Vec3::new(n('x')?, n('y')?, n('z')?);
        ensure!(p.is_finite(), "non-finite point");
        Ok(p)
    }
}

fn boxes(text: &str, name: &str) -> Result<(Vec<Zone>, usize)> {
    use ZoneKind::*;
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .from_reader(text.as_bytes());
    let keys = reader.headers()?.clone();
    ensure!(keys.len() <= 128, "too many columns");
    for (i, key) in keys.iter().enumerate() {
        ensure!(
            !keys.iter().take(i).any(|s| s.eq_ignore_ascii_case(key)),
            "repeated column"
        );
    }
    let shavit = keys.iter().any(|k| k.eq_ignore_ascii_case("corner1_x"));
    let mut zones = vec![];
    let mut spawns = BTreeMap::new();
    let mut others = 0;
    for (i, v) in reader.records().enumerate() {
        let values = v?;
        let row = Row {
            keys: &keys,
            values: &values,
        };
        if !row
            .value(if shavit { "map" } else { "mapname" })?
            .eq_ignore_ascii_case(name)
        {
            continue;
        }
        let (track, kind, mut number, a, b, speed_limit, spawn) = if shavit {
            let track = row.get("track").unwrap_or("0").parse::<u16>()?;
            let ty = row.value("type")?.parse::<u16>()?;
            if ty == 8 {
                ensure!(
                    spawns.len() < MAX_ZONES
                        && spawns.insert(track, row.point("destination")?).is_none(),
                    "repeated or excessive custom spawn"
                );
                continue;
            }
            let (kind, number) = match ty {
                0 => (Start, 0),
                1 => (Finish, 0),
                12 => (Stage, row.value("data")?.parse::<u16>()?),
                _ => {
                    others += 1;
                    continue;
                }
            };
            ensure!(
                row.get("form").unwrap_or("0") == "0",
                "non-box timing zone on row {}",
                i + 2
            );
            let spawn = if kind == Stage && row.get("destination_x").is_some() {
                let p = row.point("destination")?;
                (p != Vec3::ZERO).then_some(Pose {
                    position: p,
                    ..Pose::default()
                })
            } else {
                None
            };
            (
                track,
                kind,
                number,
                row.point("corner1")?,
                row.point("corner2")?,
                if kind == Start { 350. } else { 0. },
                spawn,
            )
        } else {
            let track = row.get("zonegroup").unwrap_or("0").parse::<u16>()?;
            let ty = row.value("zonetype")?.parse::<u16>()?;
            let id = |offset| -> Result<u16> {
                row.value("zonetypeid")?
                    .parse::<u16>()?
                    .checked_add(offset)
                    .context("zone index overflow")
            };
            let (kind, number) = match ty {
                1 | 5 => (Start, 0),
                2 => (Finish, 0),
                3 => (Stage, id(2)?),
                4 => (Checkpoint, id(1)?),
                _ => {
                    others += 1;
                    continue;
                }
            };
            ensure!(
                row.get("hookname")
                    .is_none_or(|v| v.eq_ignore_ascii_case("none")),
                "hooked timing zone on row {}",
                i + 2
            );
            let speed = if ty == 1 {
                row.get("prespeed").unwrap_or("350").parse::<f32>()?
            } else {
                0.
            };
            (
                track,
                kind,
                number,
                row.point("pointa")?,
                row.point("pointb")?,
                speed,
                None,
            )
        };
        ensure!(zones.len() < MAX_ZONES, "too many zones");
        if matches!(kind, Start | Finish) {
            number = zones
                .iter()
                .filter(|z: &&Zone| z.track == track && z.kind == kind)
                .count() as u16;
        }
        let branch = zones
            .iter()
            .filter(|z| z.key() == (track, kind, number))
            .count() as u16;
        let z = Zone {
            brush: 0,
            branch,
            track,
            kind,
            number,
            bounds: Bounds::new(a.min(b), a.max(b)),
            speed_limit,
            spawn,
        };
        z.validate().with_context(|| format!("row {}", i + 2))?;
        ensure!(
            !zones
                .iter()
                .any(|other| other.key() == z.key() && z.bounds == other.bounds),
            "duplicate gate on row {}",
            i + 2
        );
        zones.push(z);
    }
    for (track, position) in spawns {
        let start = zones
            .iter_mut()
            .find(|z| z.track == track && z.kind == Start)
            .context("custom spawn without start")?;
        start.spawn = Some(Pose {
            position,
            ..Pose::default()
        });
        start.validate()?;
    }
    ensure!(!zones.is_empty(), "no matching timing rows for {name}");
    Ok((zones, others))
}

/// Validate against the same hull, BSP and zone ordering as a live server.
/// Without a database argument this is a read-only check.
pub fn import(path: &Path, source: &Path, out: Option<&Path>, replace: bool) -> Result<()> {
    let name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .context("invalid BSP file name")?;
    let mut text = String::new();
    const MAX: u64 = 16 * 1024 * 1024;
    File::open(source)?
        .take(MAX + 1)
        .read_to_string(&mut text)?;
    ensure!(text.len() <= MAX as usize, "zone export exceeds 16 MiB");
    let (zones, ignored) = match source.extension().and_then(|s| s.to_str()) {
        Some("zones") => (courses::parse(&text)?, 0),
        Some("csv") => boxes(&text, name)?,
        _ => bail!("expected .zones or .csv data file"),
    };
    ensure!(!zones.is_empty(), "empty zone file");
    let mut bsp = Bsp::open(path)?;
    let directory = bsp.header().directory_id();
    let map = Map::compile(bsp.level()?)?;
    let physics = Physics::for_map(name);
    let courses = Courses::compile(&map, physics, 0, Source::Saved, zones)?;
    let zones = courses.zones();
    println!(
        "{name}  {} timing volumes  {ignored} non-timing rows omitted",
        zones.len()
    );
    for course in &courses.tracks {
        println!(
            "track {}  complete={}  gates={}  spawn_in_start={}",
            course.track,
            course.complete,
            course.gates.len(),
            course.starting(course.spawn.position, physics.body.hull(false))
        );
    }
    if let Some(out) = out {
        let mut db = Sqlite::open(out)?;
        let map = db.map(name, directory)?;
        ensure!(
            replace || db.zones(map)?.is_empty(),
            "saved zones already exist, use --replace to change them"
        );
        db.replace_zones(map, &zones)?;
        ensure!(db.zones(map)? == zones, "stored zone mismatch");
        println!("saved and verified in {}", out.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shavit_headers_tracks_custom_spawn_and_unsupported_forms() -> Result<()> {
        let export = "map,type,track,form,data,corner1_x,corner1_y,corner1_z,corner2_x,corner2_y,corner2_z,destination_x,destination_y,destination_z\n\
        demo,0,1,0,0,30,40,50,0,0,0,0,0,0\n\
        demo,8,1,,0,0,0,0,0,0,0,4,5,6\n\
        demo,12,1,0,2,70,80,90,90,120,130,0,0,0\n\
        demo,3,1,0,0,0,0,0,0,0,0,0,0,0\n\
        other,1,0,1,0,0,0,0,0,0,0,0,0,0\n";
        let (z, n) = boxes(export, "demo")?;
        assert_eq!((z.len(), n), (2, 1));
        assert_eq!(z[0].track, 1);
        assert_eq!(z[0].bounds.min, Vec3::ZERO);
        assert_eq!(
            z[0].spawn.context("no spawn")?.position,
            Vec3::new(4., 5., 6.)
        );
        assert_eq!(z[1].number, 2);
        assert!(boxes(export, "other").is_err());
        assert!(boxes(export, "missing").is_err());
        Ok(())
    }
    #[test]
    fn surftimer_numbers_and_prespeed() -> Result<()> {
        let export = "mapname,zonetype,zonetypeid,zonegroup,pointa_x,pointa_y,pointa_z,pointb_x,pointb_y,pointb_z,prespeed\n\
         map,1,0,0,1,2,3,5,6,7,450\n\
         map,3,0,0,15,16,17,5,6,7,0\n";
        let (z, n) = boxes(export, "map")?;
        assert_eq!((z.len(), n), (2, 0));
        assert_eq!(z[0].speed_limit, 450.);
        assert_eq!(z[1].key(), (0, ZoneKind::Stage, 2));
        assert!(boxes(&export.replace("15,", "NaN,"), "map").is_err());
        let pair = format!("{export}map,3,0,0,25,26,27,15,16,17,0\n");
        assert_eq!(
            boxes(&pair, "map")?.0[2].volume(),
            (0, ZoneKind::Stage, 2, 1)
        );
        assert!(boxes(&format!("{export}map,3,0,0,15,16,17,5,6,7,0\n"), "map").is_err());
        Ok(())
    }
}
