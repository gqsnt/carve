//! Parse only the manifest and static looping subset of Source soundscapes.
//! Unknown blocks (including random waves and DSP) are skipped as a unit.
use crate::{keyvalues::Tokens, normalize};
use anyhow::{Result, ensure};
use std::collections::HashMap;

pub const MAX_SCRIPT: usize = 512 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Loop {
    pub path: String,
    pub volume: f32,
    pub radius: Option<f32>,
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
            let value = |x: &str| {
                x.trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|f| f.is_finite())
                    .unwrap_or(0.)
                    .clamp(0., 1.)
            };
            volume = v
                .split_once(',')
                .map_or_else(|| value(v), |(a, b)| (value(a) + value(b)) * 0.5);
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

pub fn definitions(bytes: &[u8]) -> Result<HashMap<String, Vec<Loop>>> {
    ensure!(bytes.len() <= MAX_SCRIPT, "oversize soundscape");
    let text = String::from_utf8_lossy(bytes);
    let mut t = Tokens::new(text.trim_end_matches('\0'));
    let mut result = HashMap::new();
    while let Some(name) = t.next()? {
        let value = t.value()?;
        if value != "{" {
            skip(&mut t, value)?;
            continue;
        }
        let mut loops = vec![];
        loop {
            let k = t.value()?;
            if k == "}" {
                break;
            }
            let v = t.value()?;
            if k.eq_ignore_ascii_case("playlooping") && v == "{" && loops.len() < 8 {
                if let Some(bed) = looping(&mut t)? {
                    loops.push(bed);
                }
            } else {
                skip(&mut t, v)?;
            }
        }
        if !loops.is_empty() && !name.is_empty() && name.len() <= 256 {
            result.entry(name.to_ascii_lowercase()).or_insert(loops);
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
}
