//! Prepare exact telemetry once for all viewers. Display poses still come
//! from CGH including the sub-tick endpoints. No authoritative step, even
//! for a random seek to the end of a checkpoint interval.
use super::*;

#[derive(Clone, Copy)]
pub(crate) struct Sample {
    pub speed: u32,
    pub buttons: u32,
    pub trainer: i16,
}

pub(crate) struct Table(Box<[Sample]>);
impl Table {
    pub fn build(map: &Map, raw: &[u8], expected: Run) -> Result<Arc<Self>> {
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
            if i + 1 >= skip {
                let event = observe(
                    i + 1,
                    manifest.physics,
                    &player,
                    &Movement {
                        before,
                        input,
                        result,
                    },
                );
                let sample = Sample {
                    speed: (event.after * 100.).round() as u32,
                    buttons: input.buttons,
                    trainer: carve_extensions::StrafeTrainer::readout(event.into())[0] as i16,
                };
                // No prestart command. Tick zero has always displayed the
                // first applied command in this case.
                if i == 0 && skip == 0 {
                    samples.push(sample);
                }
                samples.push(sample);
            }
        }
        ensure!(
            r.0.is_empty() && samples.len() == run.ticks as usize + 1,
            "invalid telemetry length"
        );
        Ok(Arc::new(Self(samples.into_boxed_slice())))
    }

    pub fn sample(&self, tick: u32) -> Option<Sample> {
        self.0.get(tick as usize).copied()
    }
}
