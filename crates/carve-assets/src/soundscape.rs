//! Parse only the manifest and static looping subset of Source soundscapes.
//! Unknown blocks (including random waves and DSP) are skipped as a unit.
use crate::{keyvalues::Tokens, normalize};
use anyhow::{Result, ensure};
use std::collections::{BTreeMap, HashMap};

pub const MAX_SCRIPT: usize = 512 * 1024;
const MAX_LOOPS: usize = 8;
const MAX_INCLUDES: usize = 8;
const MAX_NESTING: u8 = 4;
const MAX_ENTRIES: usize = 2048;

#[derive(Clone, Debug, PartialEq)]
pub struct Loop {
    pub path: String,
    pub volume: f32,
    pub radius: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Include {
    pub name: String,
    pub volume: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Definition {
    pub loops: Vec<Loop>,
    pub includes: Vec<Include>,
}

pub fn wave_path(raw: &str) -> Option<String> {
    let raw = raw
        .trim()
        .trim_start_matches(['*', '#', '@', '^', '>', '<', '~', ')', '(', '!']);
    let mut path = normalize(raw)?;
    if !path.ends_with(".mp3") && !path.ends_with(".wav") {
        return None;
    }
    if !path.starts_with("sound/") {
        path.insert_str(0, "sound/");
    }
    Some(path)
}

fn skip(t: &mut Tokens<'_>, value: &str) -> Result<()> {
    ensure!(value != "}", "missing soundscape value");
    if value != "{" {
        return Ok(());
    }
    let mut depth = 1;
    while depth > 0 {
        match t.value()? {
            "{" => depth += 1,
            "}" => depth -= 1,
            _ => {}
        }
        ensure!(depth <= 16, "deep soundscape");
    }
    Ok(())
}

pub fn manifest(bytes: &[u8]) -> Result<Vec<String>> {
    ensure!(bytes.len() <= MAX_SCRIPT, "oversize soundscape manifest");
    let text = String::from_utf8_lossy(bytes);
    let mut t = Tokens::new(text.trim_end_matches('\0'));
    let mut files = vec![];
    while let Some(group) = t.next()? {
        let v = t.value()?;
        if !group.eq_ignore_ascii_case("soundscapes_manifest") || v != "{" {
            skip(&mut t, v)?;
            continue;
        }
        loop {
            let k = t.value()?;
            if k == "}" {
                break;
            }
            let v = t.value()?;
            if k.eq_ignore_ascii_case("file")
                && files.len() < 128
                && let Some(file) = normalize(v)
                && file.starts_with("scripts/")
                && file.ends_with(".txt")
                && !files.contains(&file)
            {
                files.push(file);
            }
            skip(&mut t, v)?;
        }
    }
    Ok(files)
}

fn parse_volume(v: &str) -> f32 {
    let value = |x: &str| {
        x.trim()
            .parse::<f32>()
            .ok()
            .filter(|f| f.is_finite())
            .unwrap_or(0.)
            .clamp(0., 1.)
    };
    v.split_once(',')
        .map_or_else(|| value(v), |(a, b)| (value(a) + value(b)) * 0.5)
}

fn looping(t: &mut Tokens<'_>) -> Result<Option<Loop>> {
    let (mut path, mut volume, mut radius) = (None, 1., None);
    loop {
        let k = t.value()?;
        if k == "}" {
            break;
        }
        let v = t.value()?;
        if k.eq_ignore_ascii_case("wave") {
            path = wave_path(v);
        } else if k.eq_ignore_ascii_case("volume") {
            volume = parse_volume(v);
        } else if k.eq_ignore_ascii_case("radius") {
            radius = v
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.)
                .map(|r| r.min(65536.));
        }
        skip(t, v)?;
    }
    Ok(path.filter(|_| volume > 0.).map(|path| Loop {
        path,
        volume,
        radius,
    }))
}

fn reference(t: &mut Tokens<'_>) -> Result<Option<Include>> {
    let (mut name, mut volume) = (None, 1.);
    loop {
        let k = t.value()?;
        if k == "}" {
            break;
        }
        let v = t.value()?;
        if k.eq_ignore_ascii_case("name") {
            let trimmed = v.trim();
            if !trimmed.is_empty() && trimmed.len() <= 256 {
                name = Some(trimmed.to_ascii_lowercase());
            }
        } else if k.eq_ignore_ascii_case("volume") {
            volume = parse_volume(v);
        }
        skip(t, v)?;
    }
    Ok(name
        .filter(|_| volume > 0.)
        .map(|name| Include { name, volume }))
}

pub fn parse_definitions(bytes: &[u8]) -> Result<BTreeMap<String, Definition>> {
    ensure!(bytes.len() <= MAX_SCRIPT, "oversize soundscape");
    let text = String::from_utf8_lossy(bytes);
    let mut t = Tokens::new(text.trim_end_matches('\0'));
    let mut result = BTreeMap::new();
    while let Some(name) = t.next()? {
        let value = t.value()?;
        if value != "{" {
            skip(&mut t, value)?;
            continue;
        }
        let mut loops = vec![];
        let mut includes = vec![];
        loop {
            let k = t.value()?;
            if k == "}" {
                break;
            }
            let v = t.value()?;
            if k.eq_ignore_ascii_case("playlooping") && v == "{" && loops.len() < MAX_LOOPS {
                if let Some(bed) = looping(&mut t)? {
                    loops.push(bed);
                }
            } else if k.eq_ignore_ascii_case("playsoundscape")
                && v == "{"
                && includes.len() < MAX_INCLUDES
            {
                if let Some(inc) = reference(&mut t)? {
                    includes.push(inc);
                }
            } else {
                skip(&mut t, v)?;
            }
        }
        if (!loops.is_empty() || !includes.is_empty())
            && !name.is_empty()
            && name.len() <= 256
            && result.len() < MAX_ENTRIES
        {
            result
                .entry(name.to_ascii_lowercase())
                .or_insert(Definition { loops, includes });
        }
    }
    Ok(result)
}

/// Expand `playsoundscape` references with bounded depth (`<= 4`) and a cycle
/// guard, preserving loop caps and multiplicative volume scaling.
pub fn resolve(table: &BTreeMap<String, Definition>, name: &str) -> Vec<Loop> {
    fn expand<'a>(
        table: &'a BTreeMap<String, Definition>,
        name: &'a str,
        gain: f32,
        depth: u8,
        stack: &mut Vec<&'a str>,
        out: &mut Vec<Loop>,
    ) {
        if out.len() >= MAX_LOOPS || stack.contains(&name) {
            return;
        }
        let Some(def) = table.get(name) else {
            return;
        };
        stack.push(name);
        for bed in &def.loops {
            if out.len() >= MAX_LOOPS {
                break;
            }
            let volume = (bed.volume * gain).clamp(0., 1.);
            if volume > 0. {
                out.push(Loop {
                    path: bed.path.clone(),
                    volume,
                    radius: bed.radius,
                });
            }
        }
        if depth < MAX_NESTING {
            for inc in &def.includes {
                if out.len() >= MAX_LOOPS {
                    break;
                }
                expand(table, &inc.name, gain * inc.volume, depth + 1, stack, out);
            }
        }
        stack.pop();
    }
    let mut out = vec![];
    let mut stack = vec![];
    expand(table, name, 1., 0, &mut stack, &mut out);
    out
}

pub fn definitions(bytes: &[u8]) -> Result<HashMap<String, Vec<Loop>>> {
    let table = parse_definitions(bytes)?;
    let mut result = HashMap::new();
    for name in table.keys() {
        let loops = resolve(&table, name);
        if !loops.is_empty() {
            result.insert(name.clone(), loops);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn manifest_and_loops_keep_order_and_exclude_nested_or_unsafe_paths() -> Result<()> {
        assert_eq!(
            manifest(
                br#"soundscapes_manifest {
            file "scripts\wind.txt" file "scripts/../outside.txt"
            file "scripts/map.txt" file scripts/wind.txt }"#
            )?,
            ["scripts/wind.txt", "scripts/map.txt"]
        );
        let map = definitions(
            br##"
            "Outside" {
                playrandom { rndwave { wave "wrong.wav" } }
                PlayLooping { volume "0.2,0.6" wave "#wind\loop.wav" }
                playlooping { radius "240" wave "sound/rain.mp3" }
                playlooping { wave "../outside.wav" }
                playlooping { wave "s.wav" volume "NaN" } // invalid
            }
        "##,
        )?;
        let loops = &map["outside"];
        assert_eq!(loops.len(), 2);
        assert_eq!(loops[0].volume, 0.4);
        assert_eq!(loops[0].path, "sound/wind/loop.wav");
        assert_eq!(loops[1].radius, Some(240.));
        assert_eq!(loops[1].path, "sound/rain.mp3");
        assert!(definitions(b"room { playlooping { wave file.wav }").is_err());
        assert!(manifest(&vec![0; MAX_SCRIPT + 1]).is_err());
        assert!(definitions(format!("room {{ other {}", "{".repeat(17)).as_bytes()).is_err());
        Ok(())
    }

    #[test]
    fn playsoundscape_follows_bounded_nesting_and_breaks_cycles() -> Result<()> {
        let map = definitions(
            br#"
            "d0" { playsoundscape { name "d1" volume "0.5" } }
            "d1" {
                playlooping { wave "a.wav" volume "0.8" }
                playsoundscape { name "d2" }
            }
            "d2" { playsoundscape { name "d3" } }
            "d3" { playsoundscape { name "d4" } }
            "d4" {
                playlooping { wave "at4.wav" volume "0.4" }
                playsoundscape { name "d5" }
            }
            "d5" { playlooping { wave "too_deep.wav" volume "1.0" } }
            "cyc_a" {
                playlooping { wave "ca.wav" volume "0.5" }
                playsoundscape { name "cyc_b" }
            }
            "cyc_b" {
                playlooping { wave "cb.wav" volume "0.5" }
                playsoundscape { name "cyc_a" }
            }
            "#,
        )?;
        let d0 = &map["d0"];
        assert_eq!(d0.len(), 2);
        assert_eq!(d0[0].path, "sound/a.wav");
        assert!((d0[0].volume - 0.4).abs() < 1e-6);
        assert_eq!(d0[1].path, "sound/at4.wav");
        assert!((d0[1].volume - 0.2).abs() < 1e-6);

        let cyc = &map["cyc_a"];
        assert_eq!(cyc.len(), 2);
        assert_eq!(cyc[0].path, "sound/ca.wav");
        assert_eq!(cyc[1].path, "sound/cb.wav");
        Ok(())
    }
}
