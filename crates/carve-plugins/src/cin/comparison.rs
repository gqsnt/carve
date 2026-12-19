//! Optional, read-only differential experiment. Verification runs first on
//! the declared profile, including all anchors, splits and the finish. The
//! second simulation has no timer, writer, or path back into verification.
use super::{Reader, applied_commands, digest, header};
use crate::{Monitor, Movement, SignalCounts};
use anyhow::{Context, Result, ensure};
use carve_sim::{
    Physics, SimRevision,
    game::{CourseRules, Map},
};

#[test]
#[ignore = "requires a closed legacy database with retained maps and an explicit list of run IDs"]
fn compare_legacy_movement() -> Result<()> {
    let path = std::env::var_os("CARVE_LEGACY_DB").context("CARVE_LEGACY_DB")?;
    for token in std::env::var("CARVE_LEGACY_RUNS")?.split(',') {
        let id = token.trim().parse()?;
        let recording = carve_db::Sqlite::immutable_recording(
            std::path::Path::new(&path),
            carve_db::RecordId(id),
        )?;
        let current = Map::compile(carve_bsp::collision::cooked::decode(&recording.revision)?.0)?;
        let (truth, commands) = applied_commands(&current, &recording.data)?;
        ensure!(
            truth.run == recording.run && truth.splits == recording.splits,
            "wrong record"
        );
        ensure!(
            truth.signals
                == SignalCounts {
                    samples: u64::from(truth.applied),
                    ..Default::default()
                },
            "missing or flagged legacy sample for run {id}"
        );
        let raw = carve_db::blob::unpack_inputs(&recording.data)?;
        let mut reader = Reader(&raw);
        let h = header(&current, &mut reader)?;
        let old = h.program.context("expected an archived program")?;
        let cfg = h.manifest.physics;
        ensure!(
            cfg.revision == SimRevision::V1 && current.sim_revision() == SimRevision::V2,
            "wrong profiles"
        );
        let (start, io) = reader.anchor(&old, true)?;
        // Node IDs for contacts/cooldowns follow the same entity order.
        // Never port indices into another version's action or name table.
        let mut state = Vec::new();
        io.write_checkpoint(&mut state)?;
        ensure!(
            u16::from_le_bytes([state[4], state[5]]) & !0x14 == 0,
            "incompatible initial entity state"
        );
        ensure!(
            start.base_velocity == Default::default(),
            "unobservable initial push flag"
        );
        let rules = CourseRules::decode(&current, h.encoded).context("incompatible course")?;
        ensure!(rules.digest() == h.manifest.course_sha256, "changed course");
        let mut caps = vec![cfg.max_velocity, h.manifest.mode.physics().max_velocity];
        caps.dedup();
        for max_velocity in caps {
            let v2 = Physics {
                revision: SimRevision::V2,
                max_velocity,
                ..cfg
            };
            let (mut a, mut x) = (start, io.clone());
            let (mut b, mut y) = (
                start,
                current
                    .read_checkpoint(&mut &state[..])
                    .context("bad state")?,
            );
            let mut first_motion = None;
            let mut first_change = None;
            let (mut pos, mut vel) = (0_f32, 0_f32);
            let mut signals = Monitor::default();
            let mut invalid = 0;
            let mut first_velocity = None;
            let mut first_signal = None;

            for (i, &input) in commands.iter().enumerate() {
                let n = 1 + i as u32;
                let before = b;
                old.step_course(&cfg, Some(&h.course), &mut a, &mut x, input);
                let result = current.step_course(&v2, Some(&rules), &mut b, &mut y, input);
                signals.record(
                    n,
                    v2,
                    &b,
                    &Movement {
                        before,
                        input,
                        result,
                    },
                    false,
                );
                if signals.counts.flags != [0; 3] {
                    first_signal.get_or_insert(n);
                }
                if a.velocity != b.velocity {
                    first_velocity.get_or_insert(n);
                }
                invalid += u32::from(result.died || result.overflow);
                if a.words() != b.words() || x != y {
                    first_change.get_or_insert(n);
                }
                if a.position != b.position || a.velocity != b.velocity {
                    first_motion.get_or_insert(n);
                }
                pos = pos.max(a.position.distance(b.position));
                vel = vel.max(a.velocity.distance(b.velocity));
            }
            ensure!(
                digest(&a, &x)? == truth.manifest.finish_sha256,
                "legacy control changed"
            );
            // After a divergence these inputs no longer describe human
            // play. Count all signals anyway and report the first one.
            ensure!(
                signals.counts.samples == truth.signals.samples,
                "incomplete comparison"
            );
            ensure!(
                first_signal.is_none_or(|n| first_motion.is_some_and(|m| n >= m)),
                "signal on compatible trajectory {id}"
            );
            println!(
                "counterfactual id={id} cap={max_velocity} first_state={first_change:?} first_motion={first_motion:?} first_velocity={first_velocity:?} first_signal={first_signal:?} max_pos={pos} max_vel={vel} invalid={invalid} {}",
                signals.counts
            );
        }
    }
    Ok(())
}
