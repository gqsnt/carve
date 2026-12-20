use super::{ANCHOR, INTERVAL, Reader, decode, digest};
use anyhow::{Context, Result, ensure};
use carve_db::{ContentIdentity, incident::Pin};
use carve_sim::{
    Hash, Physics, Player, SimVersion,
    game::{CourseRules, Map, MapState},
};
use sha2::{Digest, Sha256};

pub struct Incident {
    pub pin: Pin,
    pub prefix: u32,
    pub visible: u32,
    pub checkpoints: u32,
    pub resets: u32,
    pub last_state: Hash,
}

/// Reconstruct the archived observation window. A reset is an explicit
/// discontinuity (restart, practice teleport etc.). Every other checkpoint
/// must match the preceding simulation bit for bit. No ranking is inferred.
pub fn inspect_incident(map: &Map, bytes: &[u8], expected: Pin) -> Result<Incident> {
    replay_incident(map, bytes, expected, |_, _, _, _| Ok(()))
}
pub(crate) fn replay_incident(
    map: &Map,
    bytes: &[u8],
    expected: Pin,
    mut frame: impl FnMut(carve_sim::TickRate, &Player, &MapState, bool) -> Result<()>,
) -> Result<Incident> {
    let raw = carve_db::blob::unpack_inputs(bytes)?;
    let mut r = Reader(&raw);
    ensure!(r.bytes(4)? == b"EVD1", "expected incident");
    let prefix = r.u32()?;
    let visible = r.u32()?;
    ensure!(
        r.bytes(4)? == b"PIN1",
        "archival incident lacks a simulation pin"
    );
    let content = ContentIdentity {
        map_sha256: r.array()?,
        supplement_sha256: r.array()?,
    };
    ensure!(
        content == map.collision.content && expected.content == content,
        "wrong incident map or supplement"
    );
    let header = r.0;
    let n = usize::from(r.u8()?);
    let version =
        SimVersion::parse(std::str::from_utf8(r.bytes(n)?)?).context("unknown incident profile")?;
    let physics = Physics::from_v1_v2_bytes(r.bytes(Physics::V1_V2_WIDTH)?)
        .context("invalid incident physics")?;
    ensure!(
        version == physics.sim_version() && expected.version == version,
        "incident profile mismatch"
    );
    let program = map.replay_program(physics.revision)?;
    let map = program.as_ref().unwrap_or(map);
    let window = (30_000_000_000 / physics.rate.interval().as_nanos()) as u32;
    ensure!(
        prefix < INTERVAL && (1..=window).contains(&visible),
        "bad incident range"
    );
    let end = prefix + visible;
    let count = u32::from(r.u16()?);
    ensure!((1..=end).contains(&count), "invalid course count");
    let mut layouts = Vec::new();
    let mut changes = Vec::new();
    for i in 0..count {
        let tick = r.u32()?;
        ensure!(
            tick < end
                && if i == 0 {
                    tick == 0
                } else {
                    changes.last().is_some_and(|&(prev, _)| prev < tick)
                },
            "invalid program offset"
        );
        let index = usize::from(r.u16()?);
        ensure!(index <= layouts.len(), "forward course reference");
        if index == layouts.len() {
            let size = r.u32()? as usize;
            ensure!(size <= 512 * 1024, "excessive course");
            let layout =
                CourseRules::decode(map, r.bytes(size)?).context("bad movement program")?;
            // This read-only format predates grounded circle prestrafing.
            layouts.push(layout.with_legacy_launch());
        }
        changes.push((tick, index));
    }
    let rules: Hash = Sha256::digest(&header[..header.len() - r.0.len()]).into();
    ensure!(
        rules == expected.rules && r.array::<32>()? == rules,
        "wrong incident rules"
    );
    let mut active = 0;
    let mut last = [0; 6];
    let mut p = Player::default();
    let mut io = MapState::default();
    let mut checkpoints = 0;
    let mut since = 0;
    let mut resets = 0;
    for tick in 0..end {
        let reset = r.0.first().copied() == Some(ANCHOR | 1);
        if changes.get(active + 1).is_some_and(|&(at, _)| at == tick) {
            ensure!(reset, "course changed without reset");
            active += 1;
        }
        if tick == 0 || reset || since == INTERVAL {
            let (q, other) = r.anchor(map, reset)?;
            if tick > 0 && !reset {
                ensure!(
                    p.words() == q.words() && io == other,
                    "incident diverged at {tick}"
                );
            }
            resets += u32::from(reset);
            checkpoints += 1;
            p = q;
            io = other;
            last = [0; 6];
            since = 0;
        }
        let cmd = decode(&mut r, &mut last, map.sim_revision())?;
        if tick == prefix {
            frame(physics.rate, &p, &io, false)?;
        }
        let outcome = map.step_course(
            &physics,
            Some(&layouts[changes[active].1]),
            &mut p,
            &mut io,
            cmd,
        );
        if tick >= prefix {
            frame(
                physics.rate,
                &p,
                &io,
                reset || outcome.teleported || outcome.reset_view || outcome.died,
            )?;
        }
        since += 1;
    }
    ensure!(r.0.is_empty(), "unexpected trailing incident data");
    Ok(Incident {
        pin: expected,
        prefix,
        visible,
        checkpoints,
        resets,
        last_state: digest(&p, &io)?,
    })
}
