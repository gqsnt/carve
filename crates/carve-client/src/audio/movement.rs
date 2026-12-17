//! One decision per accepted simulation tick. The second post-contact
//! command can still turn a stop into an immediate takeoff.
use super::{Avatar, Sound, Step, TickRate, View, Volume};
use crate::volume::MovementPreset;
use carve_sim::MoveMode;

pub(super) fn ticks(rate: TickRate, ms: u32) -> u32 {
    (ms * 1_000_000).div_ceil(rate.interval().subsec_nanos())
}
fn landing_gain(down: f32) -> f32 {
    let u = ((down - 180.) / 420.).clamp(0., 1.);
    0.72 * u * u * (3. - 2. * u)
}
fn hop(preset: MovementPreset) -> Option<Impact> {
    match preset {
        MovementPreset::Minimal => None,
        MovementPreset::Subtle => Some(Impact::Hop(0.80)),
        MovementPreset::Classic => Some(Impact::Hop(1.)),
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Impact {
    Hop(f32),
    Land(f32),
    Step,
}
impl Impact {
    pub fn cue(
        self,
        material: impl FnOnce() -> super::Semantic,
        step_gain: f32,
    ) -> (u8, Sound, f32) {
        match self {
            Self::Hop(gain) => (0, Sound::Hop, gain),
            Self::Land(gain) => (1, Sound::Land, gain),
            Self::Step => (2, Sound::Step(material()), step_gain),
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Walk {
    elapsed: u32,
}
impl Walk {
    fn next(&mut self, rate: TickRate, walking: bool) -> bool {
        if !walking {
            self.elapsed = 0;
            return false;
        }
        self.elapsed = self.elapsed.saturating_add(1);
        let start = ticks(rate, 90);
        self.elapsed >= start && (self.elapsed - start).is_multiple_of(rate.ticks(0.31))
    }
}
struct Pending {
    left: u8,
    down: f32,
}
pub(super) struct Movement {
    pub rate: TickRate,
    hard: u32,
    contact: u32,
    pending: Option<Pending>,
    walk: Walk,
}
impl Movement {
    pub fn new(rate: TickRate) -> Self {
        Self {
            rate,
            hard: ticks(rate, 260),
            contact: ticks(rate, 850),
            pending: None,
            walk: Walk::default(),
        }
    }
    pub fn advance(
        &mut self,
        before: &View,
        after: &View,
        step: &Step,
        levels: Volume,
    ) -> Option<Impact> {
        let p = &after.player;
        let m = &step.movement;
        let hard = self.hard > 0;
        self.hard = self.hard.saturating_sub(1);
        let first = self.contact > 0;
        self.contact = self.contact.saturating_sub(1);

        if m.jumped || m.ramp_touch || p.water_level != 0 {
            self.contact = 0;
        }
        if p.mode != MoveMode::Walk || m.ramp_touch {
            self.pending = None;
            self.walk = Walk::default();
            return None;
        }
        // A deliberate jump never waits for the landing decision.
        if m.jumped {
            self.pending = None;
            self.walk = Walk::default();
            return hop(levels.movement_preset);
        }

        if p.water_level != 0 {
            self.pending = None;
        }
        let touch = m.landed || (p.grounded() && !before.player.grounded());
        if touch {
            self.walk = Walk::default();
            self.contact = 0;
            if !first && !hard && p.water_level == 0 && self.pending.is_none() {
                let approach = if m.probe_velocity_z < 0. {
                    m.probe_velocity_z
                } else {
                    m.approach.map_or(before.player.velocity.z, |v| v.z)
                };
                self.pending = Some(Pending {
                    left: 2,
                    down: (-approach).max(0.),
                });
                return None;
            }
        }
        if let Some(pending) = &mut self.pending {
            pending.left -= 1;
            if pending.left != 0 {
                return None;
            }
            let down = pending.down;
            self.pending = None;
            if levels.movement_preset == MovementPreset::Minimal && down < 350. {
                return None;
            }
            let gain = landing_gain(down);
            return (gain > 0.).then_some(Impact::Land(gain));
        }
        self.walk
            .next(self.rate, !hard && p.grounded() && p.speed() > 70.)
            .then_some(Impact::Step)
    }
}

pub(super) fn discontinuity(before: &View, after: &View, s: &Step) -> bool {
    s.teleported
        || s.block_reset
        || s.died
        || s.reset_view
        || crate::game::changed_camera(before, after)
        || before
            .player
            .position
            .distance_squared(after.player.position)
            > 512. * 512.
}

/// Remote poses do not carry a trusted jump bit. Rising air alone can
/// mean a ramp, a moving brush or a correction. Require a flat approach
/// before inferring takeoff, and sustained coplanar motion for footsteps.
#[derive(Clone, Copy, Default)]
pub(super) struct Footing {
    last: Option<Avatar>,
    tick: u32,
    flat: bool,
    walk: Walk,
}
impl Footing {
    pub fn observe(
        &mut self,
        tick: u32,
        pose: Avatar,
        rate: TickRate,
        preset: MovementPreset,
    ) -> Option<Impact> {
        if self.last.is_some() && self.tick == tick {
            return None;
        }
        self.tick = tick;
        let old = self.last.replace(pose)?;
        let delta = pose.position - old.position;
        let flat = old.grounded && pose.grounded && old.cut == pose.cut && delta.z.abs() < 0.125;
        let jump = self.flat
            && old.grounded
            && !pose.grounded
            && old.cut == pose.cut
            && (180. ..=370.).contains(&(delta.z / rate.dt()));
        self.flat = flat;
        if self.walk.next(
            rate,
            flat && delta.truncate().length_squared() > (70. * rate.dt()).powi(2),
        ) {
            return Some(Impact::Step);
        }
        if jump { hop(preset) } else { None }
    }
}
