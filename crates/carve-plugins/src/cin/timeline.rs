//! Prepare exact telemetry once for all viewers. Display poses still come
//! from CGH including the sub-tick endpoints. No authoritative step, even
//! for a random seek to the end of a checkpoint interval.
use super::{Header, INTERVAL, Reader, decode, header};
use crate::{
    Movement,
    detect::{self, AirTick, AirTotals},
};
use anyhow::{Result, ensure};
use carve_db::Run;
use carve_sim::game::Map;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) struct Sample {
    pub(crate) buttons: u32,
    pub(crate) motion: AirTick,
}

pub(crate) struct Table {
    samples: Box<[Sample]>,
    pub(crate) launch: Option<AirTotals>,
}
impl Table {
    pub(crate) fn build(map: &Map, raw: &[u8], expected: Run) -> Result<Arc<Self>> {
        let mut r = Reader(raw);
        let Header {
            program,
            manifest,
            course,
            run,
            applied,
            ..
        } = header(map, &mut r)?;
        ensure!(run == expected, "input stream belongs to a different run");
        let map = program.as_ref().unwrap_or(map);
        let skip = applied - run.ticks;
        let mut last = [0; 6];
        let (mut player, mut io) = r.anchor(map, true)?;
        // Every command has at least one mask byte. Check this necessary
        // bound before trusting the header's (also capped) sample count.
        ensure!(r.0.len() >= applied as usize, "short input stream");
        let mut samples = Vec::with_capacity(run.ticks as usize + 1);
        let mut previous = [0.; 2];
        let mut launch = None;
        for i in 0..applied {
            if i != 0 && i.is_multiple_of(INTERVAL) {
                last = [0; 6];
                let (p, state) = r.anchor(map, false)?;
                ensure!(
                    p.words() == player.words() && state == io,
                    "replay anchor divergence"
                );
            }
            let input = decode(&mut r, &mut last, map.sim_revision())?;
            let before = player;
            let result = map.step_course(
                &manifest.physics,
                Some(&course),
                &mut player,
                &mut io,
                input,
            );
            ensure!(
                !result.died && !result.overflow,
                "invalid movement in capture"
            );
            let m = Movement {
                before,
                input,
                result,
            };
            let t = detect::sample(i, manifest.physics, &player, &m, &mut previous);
            let motion = AirTick::from_sample(t, &player, &m);
            if i + 1 < skip {
                if motion.has(detect::GROUND) || motion.has(detect::TELEPORT) {
                    launch = None;
                } else if motion.air() {
                    if motion.has(detect::JUMP) {
                        launch = Some(AirTotals::launch(motion.after, motion.z));
                    }
                    if let Some(totals) = &mut launch {
                        totals.airborne(
                            motion.before,
                            motion.after,
                            motion.air_cap,
                            motion.z,
                            motion.strafing(),
                            motion.has(detect::STRAFE),
                        );
                    }
                }
            } else {
                if samples.is_empty()
                    && (motion.has(detect::GROUND)
                        || motion.has(detect::TELEPORT)
                        || motion.has(detect::JUMP))
                {
                    launch = None;
                }
                // With no pre-start command, frame zero displays the first
                // command's buttons and speed. Only frame one applied it.
                if i == 0 && skip == 0 {
                    let mut idle = AirTick::default();
                    idle.after = motion.after;
                    samples.push(Sample {
                        buttons: input.buttons,
                        motion: idle,
                    });
                }
                samples.push(Sample {
                    buttons: input.buttons,
                    motion,
                });
            }
        }
        ensure!(
            r.0.is_empty() && samples.len() == run.ticks as usize + 1,
            "invalid telemetry length"
        );
        Ok(Arc::new(Self {
            samples: samples.into_boxed_slice(),
            launch,
        }))
    }

    pub(crate) fn sample(&self, tick: u32) -> Option<Sample> {
        self.samples.get(tick as usize).copied()
    }
}
