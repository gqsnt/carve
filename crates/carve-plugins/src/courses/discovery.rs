//! Interpret timing tags from Hammer and Momentum map entities at load time.
use super::*;

pub(super) fn brush_name(raw: &str) -> Option<(u16, ZoneKind, u16)> {
    use ZoneKind::*;
    // Known Hammer naming families. Do not match arbitrary "start"
    // substrings such as music, damage or autobhop-zone triggers.
    let clean = raw.replace(['_', '-', ' '], "");
    let mut name = clean.as_str();
    for prefix in ["tm", "timerzone", "zone", "map", "main", "timer"] {
        name = name.strip_prefix(prefix).unwrap_or(name);
    }
    for suffix in ["left", "right", "zone", "map", "main", "timer"] {
        name = name.strip_suffix(suffix).unwrap_or(name);
    }
    let mut edge = None;
    for (word, kind) in [
        ("start", Start),
        ("begin", Start),
        ("finish", Finish),
        ("end", Finish),
    ] {
        if let Some(tag) = name.strip_prefix(word).or_else(|| name.strip_suffix(word)) {
            edge = Some(kind);
            name = tag;
            break;
        }
    }
    if name.is_empty() || name == "m" {
        return Some((0, edge?, 0));
    }
    if name == "b" || name == "bonus" {
        return Some((1, edge.unwrap_or(Start), 0));
    }
    if edge.is_none()
        && let Some(n) = name.strip_suffix('z').and_then(|v| v.parse::<u16>().ok())
    {
        return match n {
            0 => None,
            1 => Some((0, Start, 0)),
            _ => Some((0, Stage, n)),
        };
    }
    let prefix = ["stage", "s", "bonus", "b", "checkpoint", "cp"]
        .into_iter()
        .find(|p| name.starts_with(p))?;
    let rest = name.strip_prefix(prefix)?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let n = rest.get(..digits)?.parse::<u16>().ok()?;
    if n == 0 {
        return None;
    }
    let suffix = rest.get(digits..)?;
    if matches!(prefix, "checkpoint" | "cp") {
        return suffix.is_empty().then_some((0, Checkpoint, n));
    }
    let kind = match (edge, suffix) {
        (Some(k), "") => k,
        (Some(Start), "a" | "b") if matches!(prefix, "s" | "stage") => Start,
        (None, "s" | "" | "z") => Start,
        (None, "e") => Finish,
        _ => return None,
    };
    Some(if matches!(prefix, "b" | "bonus") {
        (n, kind, 0)
    } else if kind == Finish {
        (0, Finish, n)
    } else if n == 1 {
        (0, Start, 0)
    } else {
        (0, Stage, n)
    })
}

fn within_volume<'a>(map: &'a Map, m: &Marker) -> Option<&'a Marker> {
    map.markers
        .iter()
        .filter(|d| d.kind == MarkerKind::Destination && m.bounds.contains(d.pose.position))
        .min_by(|a, b| {
            let at = m.bounds.center();
            a.pose
                .position
                .distance_squared(at)
                .total_cmp(&b.pose.position.distance_squared(at))
        })
}

/// A destination outside the volume is an orientation hint only. Starting
/// outside would skip arming the timer. Match whole names, with bounds to
/// avoid borrowing an orientation from another room.
fn orient(map: &Map, m: &Marker, track: u16, number: u16) -> Pose {
    let mut at = m.pose;
    if at.pitch != 0. || at.yaw != 0. {
        return at;
    }
    let n = number.max(1);
    let names = if track == 0 {
        [
            format!("s{n}"),
            format!("stage{n}"),
            format!("s_{n}"),
            format!("stage_{n}"),
        ]
    } else {
        [
            format!("b{track}"),
            format!("bonus{track}"),
            format!("bonus_{track}"),
            format!("b_{track}"),
        ]
    };
    let extent = if m.name.ends_with("_left") || m.name.ends_with("_right") {
        6144.
    } else {
        1536.
    };
    let distance = |d: &Marker| d.pose.position.distance_squared(at.position);
    let hint = map
        .markers
        .iter()
        .filter(|d| d.kind == MarkerKind::Destination && distance(d) <= extent * extent)
        .filter(|d| {
            let name = d
                .name
                .strip_prefix("td_")
                .or_else(|| d.name.strip_prefix("spawn_"))
                .unwrap_or(&d.name);
            let name = name.strip_suffix("_start").unwrap_or(name);
            names.iter().any(|k| k == name)
        })
        .min_by(|a, b| distance(a).total_cmp(&distance(b)));
    if let Some(d) = hint {
        at.yaw = d.pose.yaw;
        at.pitch = d.pose.pitch;
    }
    at
}

fn named_bonus(name: &str) -> Option<(&str, ZoneKind)> {
    use ZoneKind::*;
    // Quirky uses zone_bName and zone_bName_end with numbered ends
    // for distinct physical routes. Only complete pairs become courses.
    if let Some(tag) = name.strip_prefix("zone_b") {
        let (id, kind) = if let Some((id, suffix)) = tag.rsplit_once("_end") {
            if !suffix.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (id, Finish)
        } else {
            (tag, Start)
        };
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphabetic()) {
            return Some((id, kind));
        }
    }
    let (id, kind) = match name {
        "vaybonus" => ("vaybonus", Start),
        "vaybonusend" => ("vaybonus", Finish),
        _ => {
            let (id, part) = name.rsplit_once('_')?;
            if !id.contains("bonus") && id != "juxb" {
                return None;
            }
            (
                id,
                match part {
                    "start" | "startzone" => Start,
                    "end" | "endzone" => Finish,
                    _ => return None,
                },
            )
        }
    };
    Some((id, kind))
}

/// Keep explicit bonus numbers. A complete named pair may use the first
/// free slot, in a stable order independent of the order of its two halves.
fn extra_bonuses(map: &Map) -> BTreeMap<&str, u16> {
    let mut taken = std::collections::BTreeSet::new();
    let mut pairs = BTreeMap::<&str, u8>::new();
    for m in &map.markers {
        if let Some((track, _, _)) = authored(m) {
            taken.insert(track);
        } else if m.kind != MarkerKind::Trigger {
            continue;
        } else if let Some((track, _, _)) = brush_name(&m.name) {
            taken.insert(track);
        } else if let Some((name, kind)) = named_bonus(&m.name) {
            *pairs.entry(name).or_default() |= if kind == ZoneKind::Start { 1 } else { 2 };
        }
    }
    pairs
        .into_iter()
        .filter(|(_, bits)| *bits == 3)
        .map(|(name, _)| name)
        .zip((1..=u16::MAX).filter(|n| !taken.contains(n)))
        .collect()
}

fn authored(m: &Marker) -> Option<(u16, ZoneKind, u16)> {
    let (kind, number) = match m.kind {
        MarkerKind::Start => (ZoneKind::Start, 0),
        MarkerKind::Finish => (ZoneKind::Finish, 0),
        MarkerKind::Stage => (ZoneKind::Stage, m.number),
        MarkerKind::Checkpoint => (ZoneKind::Checkpoint, m.number),
        _ => return None,
    };
    // Some early Momentum exports omitted track_number but retained the
    // matching Hammer target name. Keep those bonus finishes out of main.
    let track = if m.track == 0
        && let Some((track, tag, _)) = brush_name(&m.name)
        && tag == kind
    {
        track
    } else {
        m.track
    };
    Some((track, kind, number))
}

pub(super) struct Discovery<'a> {
    pub zones: Vec<Zone>,
    pub bonuses: BTreeMap<&'a str, u16>,
}

pub(super) fn discover(map: &Map) -> Result<Discovery<'_>> {
    use MarkerKind as M;
    let mut zones = vec![];
    let native: std::collections::BTreeSet<_> = map
        .markers
        .iter()
        .filter_map(authored)
        .map(|(track, kind, _)| (track, kind))
        .collect();
    let bonuses = extra_bonuses(map);
    let has = |name| {
        map.markers
            .iter()
            .any(|m| m.kind == M::Trigger && m.name.as_ref() == name)
    };
    let fork = has("checkpoint_center") && has("checkpoint_left") && has("checkpoint_right");
    let mut stage_end = vec![];
    for m in &map.markers {
        let (track, kind, mut number) = if let Some(tag) = authored(m) {
            tag
        } else if m.kind == M::Trigger {
            let Some(t) = brush_name(&m.name).or_else(|| {
                if fork {
                    match m.name.as_ref() {
                        "checkpoint_center" => return Some((0, ZoneKind::Checkpoint, 1)),
                        "checkpoint_left" | "checkpoint_right" => {
                            return Some((0, ZoneKind::Checkpoint, 2));
                        }
                        _ => {}
                    }
                }

                let (name, kind) = named_bonus(&m.name)?;
                Some((*bonuses.get(name)?, kind, 0))
            }) else {
                continue;
            };
            if native.contains(&(t.0, t.1)) {
                continue;
            }
            t
        } else {
            continue;
        };
        ensure!(
            zones.len() + stage_end.len() < MAX_ZONES,
            "too many discovered zones"
        );
        if m.bounds.half_size().min_element() <= 0. {
            continue;
        }
        let spawn = if matches!(kind, ZoneKind::Start | ZoneKind::Stage) {
            Some(
                if m.kind != M::Trigger && m.pose.position != m.bounds.center() {
                    m.pose
                } else if let Some(dest) = within_volume(map, m) {
                    // A duplicated Hammer name can be a copy/paste error.
                    // Only repair it if an enclosed td_stageN fills a genuine
                    // hole. Otherwise the two volumes are alternate paths.
                    if kind == ZoneKind::Stage
                        && m.kind == M::Trigger
                        && let Some(n) = dest
                            .name
                            .strip_prefix("td_stage")
                            .and_then(|s| s.parse::<u16>().ok())
                        && n > 1
                        && n != number
                        && map.markers.iter().any(|d| {
                            d.kind == M::Trigger && d.name == m.name && d.entity != m.entity
                        })
                        && !map.markers.iter().any(|d| {
                            d.kind == M::Trigger && brush_name(&d.name) == Some((track, kind, n))
                        })
                    {
                        number = n;
                    }
                    dest.pose
                } else {
                    orient(map, m, track, number)
                },
            )
        } else {
            None
        };
        let speed_limit = if kind == ZoneKind::Start && m.kind == M::Trigger {
            350.
        } else {
            m.speed_limit
        };
        let z = Zone {
            meta: Default::default(),
            brush: u16::try_from(m.entity)?,
            branch: u16::from(
                matches!(kind, ZoneKind::Stage | ZoneKind::Checkpoint)
                    && (m.name.ends_with("_right") || m.name.contains("b_startzone")),
            ),
            track,
            kind,
            number,
            bounds: m.bounds,
            spawn,
            speed_limit,
        };
        z.validate()?;
        if kind == ZoneKind::Finish && number > 0 {
            stage_end.push(z);
        } else {
            zones.push(z);
        }
    }

    if !zones
        .iter()
        .any(|z| z.track == 0 && z.kind == ZoneKind::Finish)
        && let Some(n) = stage_end.iter().map(|z| z.number).max()
    {
        zones.extend(
            stage_end
                .into_iter()
                .filter(|z| z.number == n)
                .map(|z| Zone { number: 0, ..z }),
        );
    }
    // Resolve the primary path before a specifically labeled right/B path.
    zones.sort_by_key(|z| z.branch);
    let mut result = Vec::<Zone>::with_capacity(zones.len());
    for mut z in zones {
        if z.kind == ZoneKind::Finish || z.kind == ZoneKind::Start {
            z.number = result
                .iter()
                .filter(|x| x.track == z.track && x.kind == z.kind)
                .count() as u16;
        }
        if result
            .iter()
            .any(|other| other.key() == z.key() && other.bounds == z.bounds)
        {
            continue;
        }
        z.branch = result.iter().filter(|other| other.key() == z.key()).count() as u16;
        result.push(z);
    }
    Ok(Discovery {
        zones: result,
        bonuses,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_matching_explicit_branch_is_accepted() {
        use ZoneKind::*;
        for (name, kind, number) in [
            ("tm_stage3b_startzone", Stage, 3),
            ("start_s5_right", Stage, 5),
            ("5z", Stage, 5),
            ("timerzone_cp1", Checkpoint, 1),
            ("zone_cp1_left", Checkpoint, 1),
        ] {
            assert_eq!(brush_name(name), Some((0, kind, number)));
        }
        for name in ["s3b", "s1startx", "0z", "alarm_startzone"] {
            assert_eq!(brush_name(name), None);
        }
        assert_eq!(
            named_bonus("disres_bonus_startzone"),
            Some(("disres_bonus", Start))
        );
        assert_eq!(named_bonus("bonus_late_end"), Some(("bonus_late", Finish)));
        assert_eq!(named_bonus("bonus_late_sound"), None);
        assert_eq!(named_bonus("zone_bjunichi"), Some(("junichi", Start)));
        assert_eq!(named_bonus("zone_bjunichi_end2"), Some(("junichi", Finish)));
        assert_eq!(named_bonus("zone_bjunichi_endbell"), None);
    }
}
