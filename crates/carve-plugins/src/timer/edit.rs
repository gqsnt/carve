//! Parse the entire edit before changing the layout or the editor's run.
use super::*;
use carve_sim::{TraceWorld, game::ZoneMeta};
use std::str::SplitAsciiWhitespace;

fn point(words: &mut SplitAsciiWhitespace<'_>) -> Result<Vec3> {
    let mut next = || -> Result<f32> {
        let v = words.next().context("missing coordinate")?.parse::<f32>()?;
        ensure!(v.abs() < 1e6, "invalid coordinate");
        Ok(v)
    };
    Ok(Vec3::new(next()?, next()?, next()?))
}

fn volume(s: &Services<'_>, r: &Runner, args: &str) -> Result<(Zone, bool, bool)> {
    let mut words = args.split_ascii_whitespace();
    let action = words.next().context("missing zone kind")?;
    let delete = action == "delete";
    let boxed = action == "box";
    let kind = courses::zone_kind(if delete || boxed {
        words.next().context("missing zone kind")?
    } else {
        action
    })?;
    // Only the explicit grammar can name additional starts/finishes.
    // Count positional arguments so a legacy track can never become an ID.
    let numbered = kind.movement() || matches!(kind, ZoneKind::Stage | ZoneKind::Checkpoint);
    let extra = (delete || boxed)
        && words
            .clone()
            .take_while(|w| !matches!(*w, "spawn" | "limit" | "track"))
            .count()
            > if boxed { 6 } else { 0 };
    let (number, branch) = if numbered || extra {
        courses::gate_id(words.next().context("missing zone number")?)?
    } else {
        (0, 0)
    };
    ensure!(
        !numbered || number > 0 || !(delete || boxed),
        "zone numbers start at 1"
    );
    let pose = Pose::from_player(&r.player);
    let mut z = Zone {
        kind,
        number,
        branch,
        track: r.core.track,
        brush: 0,
        meta: ZoneMeta::default(),
        spawn: None,
        speed_limit: 0.,
        bounds: Bounds::point(pose.position + Vec3::Z * 48.).expand(Vec3::splat(64.)),
    };
    if kind == ZoneKind::Start {
        z.speed_limit = 350.;
        z.meta.phys_clamp = courses::start_cap(s.physics(), s.setup().mode, z.speed_limit);
    }
    let spawn = matches!(kind, ZoneKind::Start | ZoneKind::Stage);
    if boxed || delete {
        if boxed {
            let a = point(&mut words)?;
            let b = point(&mut words)?;
            z.bounds = Bounds::new(a.min(b), a.max(b));
            let size = z.bounds.max - z.bounds.min;
            ensure!(
                size.min_element() >= 16. && size.max_element() <= 32768.,
                "each zone side must be 16 to 32768 units"
            );
        }
        let mut track = false;
        let mut limited = false;
        while let Some(option) = words.next() {
            match option {
                "track" if !track => {
                    z.track = words.next().context("missing track")?.parse()?;
                    track = true;
                }
                "spawn" if boxed && z.spawn.is_none() && !kind.movement() => {
                    z.spawn = Some(Pose {
                        position: point(&mut words)?,
                        yaw: words.next().context("missing spawn yaw")?.parse()?,
                        pitch: 0.,
                    });
                }
                "limit"
                    if boxed
                        && !limited
                        && matches!(kind, ZoneKind::Start | ZoneKind::AntiPrespeed) =>
                {
                    (z.speed_limit, z.meta.phys_clamp) =
                        courses::limits(words.next().context("missing speed limit")?)?;
                    limited = true;
                }
                _ => bail!("unexpected or duplicate zone option {option}"),
            }
        }
        if delete {
            return Ok((z, true, false));
        }
        z.validate()?;
        if spawn && z.spawn.is_none() {
            let center = Pose {
                position: z.bounds.center(),
                pitch: 0.,
                yaw: pose.yaw,
            };
            let world = s.map.world(r.view_io());
            let initial_io = s.initial_io();
            let mut found =
                courses::floor_spawn(s.map, s.physics(), &initial_io, &world, z.bounds, center);
            // A floor trace can end one collision epsilon above the base.
            // Never install a fallback outside the box.
            if !z.bounds.contains(found.position) {
                found = center;
            }
            z.spawn = Some(found);
        }
    } else {
        if kind == ZoneKind::AntiPrespeed {
            (z.speed_limit, z.meta.phys_clamp) =
                courses::limits(words.next().context("expected timer_limit/phys_clamp")?)?;
        }
        if let Some(t) = words.next() {
            z.track = t.parse()?;
        }
        ensure!(
            words.next().is_none(),
            "!zone start|end|cp N|stage N [track]"
        );
        z.spawn = spawn.then_some(pose);
    }
    z.validate()?;
    if let Some(p) = z.spawn {
        let at = p.position;
        ensure!(z.bounds.contains(at), "spawn must be inside the zone");
        let hull = s.physics().body.hull(false);
        let clear = if boxed {
            !s.map
                .world(r.view_io())
                .trace(at, at, hull, carve_sim::PLAYER_SOLID)
                .hit()
                && !s
                    .map
                    .world(&MapState::default())
                    .trace(at, at, hull, carve_sim::PLAYER_SOLID)
                    .hit()
        } else {
            !s.map
                .collision
                .trace(at, at, hull, carve_sim::PLAYER_SOLID)
                .hit()
        };
        ensure!(clear, "choose a clear spawn");
    }
    Ok((z, false, boxed))
}

pub(super) fn apply(s: &mut Services<'_>, r: &mut Runner, args: &str) -> Result<()> {
    let (mut z, delete, boxed) = volume(s, r, args)?;
    let source = s.courses().source;
    let saved_course = matches!(source, courses::Source::Saved | courses::Source::Recovered);
    let mut zones = s.courses().zones();
    let prior = zones.len();
    if delete {
        zones.retain(|v| v.volume() != z.volume());
        ensure!(zones.len() < prior, "zone not found");
        if !saved_course && !z.kind.movement() {
            bail!("Cannot delete an inferred map zone directly; replace it with !zone box");
        }
        if !saved_course {
            zones.retain(|v| v.kind.movement());
        }
    } else {
        if boxed && let Some(existing) = zones.iter().find(|v| v.volume() == z.volume()) {
            z.meta.source_id = existing.meta.source_id;
            z.meta.target = existing.meta.target;
        }
        zones.retain(|v| v.volume() != z.volume());
        ensure!(zones.len() < carve_db::MAX_ZONES, "too many zones");
        zones.push(z);
    }
    let changed = s.change_zones(r.id, args.trim(), zones)?;
    if delete {
        ensure!(changed, "zone not found");
    }
    // A deleted final bonus has no board. Main always exists.
    if s.courses().track(r.core.track).is_none() {
        r.core.track = 0;
        r.core.board.track = 0;
    }
    // Let the editor move directly to the next mark. Their run is
    // invalid until an explicit restart, even if they are in a start.
    r.core.active = s.shared.courses.clone();
    r.core.competition = s.shared.competition.clone();
    r.core.pinned = false;
    r.core.layout = s.shared.epoch;
    r.core.inputs.restart();
    r.practice();
    r.practice.clear();
    r.replays.replay_bookmark = None;
    r.replays.pending_replay = None;
    r.replays.clear_comparisons();
    r.core.board.rules = s
        .course(r.core.track)?
        .board_rules(s.setup().mode, 0, r.core.board.style);
    r.core.board.stage = 0;
    r.core.branch = 0;
    r.standing.pr_ns = None;
    r.standing.lines = Default::default();
    r.standing.card.historical = false;
    r.standing.card.holder = None;
    let reverted = delete
        && !z.kind.movement()
        && !matches!(
            s.courses().source,
            courses::Source::Saved | courses::Source::Recovered
        )
        && s.courses().zones().iter().any(|v| !v.kind.movement());
    if reverted {
        r.notice(format_args!(
            "Deleted {:?} {} on track {} • reverted to map default course. Use !r when finished.",
            z.kind, z.number, z.track
        ));
    } else if !delete && !changed {
        r.notice(format_args!(
            "Unchanged {:?} {} on track {}. Use !r when finished.",
            z.kind, z.number, z.track
        ));
    } else {
        let verb = if delete { "Deleted" } else { "Saved" };
        r.notice(format_args!(
            "{verb} {:?} {} on track {}. Use !r when finished.",
            z.kind, z.number, z.track
        ));
    }
    Ok(())
}
