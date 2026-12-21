//! Prepare exact telemetry once for all viewers. Display poses still come
//! from CGH including the sub-tick endpoints. A seek never simulates.
//! Only a deliberate branch into unranked practice reconstructs state.
use super::{Header, INTERVAL, Reader, decode, header};
use crate::{
    Movement,
    detect::{self, AirTick, AirTotals},
};
use anyhow::{Context, Result, ensure};
use carve_db::Run;
use carve_sim::{
    Physics, Player,
    game::{CourseRules, Map, MapState},
};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) struct Sample {
    pub(crate) buttons: u32,
    pub(crate) motion: AirTick,
}

pub(crate) struct Table {
    raw: Arc<[u8]>,
    anchors: Box<[usize]>,
    skip: u32,
    applied: u32,
    physics: Physics,
    course: Arc<CourseRules>,
    // Streams place an anchor *before* each command block. At an exact
    // block end no next command exists to carry the final checkpoint.
    aligned_finish: Option<Box<(Player, MapState)>>,
    samples: Box<[Sample]>,
    pub(crate) launch: Option<AirTotals>,
}
impl Table {
    pub(crate) fn build(map: &Map, raw: Arc<[u8]>, expected: Run) -> Result<Arc<Self>> {
        let mut r = Reader(&raw);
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
        let mut anchors = Vec::with_capacity(applied.div_ceil(INTERVAL) as usize);
        anchors.push(raw.len() - r.0.len());
        let (mut player, mut io) = r.anchor(map, true)?;
        ensure!(player.style == run.board.style, "wrong playback style");
        // Every command has at least one mask byte. Check this necessary
        // bound before trusting the header's (also capped) sample count.
        ensure!(r.0.len() >= applied as usize, "short input stream");
        let mut samples = Vec::with_capacity(run.ticks as usize + 1);
        let mut previous = [0.; 2];
        let mut launch = None;
        for i in 0..applied {
            if i != 0 && i.is_multiple_of(INTERVAL) {
                anchors.push(raw.len() - r.0.len());
                last = [0; 6];
                let (p, state) = r.anchor(map, false)?;
                ensure!(
                    p.words() == player.words() && state.bit_eq(&io),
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
        ensure!(
            super::digest(&player, &io)? == manifest.finish_sha256,
            "wrong playback finish"
        );
        Ok(Arc::new(Self {
            raw,
            anchors: anchors.into_boxed_slice(),
            skip,
            applied,
            physics: manifest.physics,
            course: course.rules,
            aligned_finish: applied
                .is_multiple_of(INTERVAL)
                .then(|| Box::new((player, io))),
            samples: samples.into_boxed_slice(),
            launch,
        }))
    }

    /// Frame zero names the state after the launch prefix. The final
    /// fractional CGH crossing belongs to the last complete applied step.
    pub(crate) fn branch(
        &self,
        map: &Map,
        cfg: Physics,
        frame: u32,
    ) -> Result<Option<(Player, MapState)>> {
        if map.sim_revision() != self.physics.revision || cfg.revision != self.physics.revision {
            return Ok(None);
        }
        let target = self.skip.saturating_add(frame).min(self.applied);
        if target == self.applied
            && let Some(state) = self.aligned_finish.as_deref()
        {
            return Ok(Some(state.clone()));
        }
        let block = target / INTERVAL;
        let offset = *self
            .anchors
            .get(block as usize)
            .context("missing replay anchor")?;
        let mut r = Reader(self.raw.get(offset..).context("bad replay offset")?);
        let (mut player, mut io) = r.anchor(map, block == 0)?;
        let mut last = [0; 6];
        for _ in 0..target % INTERVAL {
            let cmd = decode(&mut r, &mut last, self.physics.revision)?;
            let step =
                map.step_course(&self.physics, Some(&self.course), &mut player, &mut io, cmd);
            ensure!(!step.died && !step.overflow, "invalid practice branch");
        }
        Ok(Some((player, io)))
    }

    pub(crate) fn sample(&self, tick: u32) -> Option<Sample> {
        self.samples.get(tick as usize).copied()
    }
}
