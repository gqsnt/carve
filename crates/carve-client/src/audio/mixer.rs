//! Original CC0 cues. No file I/O, heap traffic or waiting in the mixer.
use super::{Channel, Semantic, TimerTone, Volume, Weapon};
use std::f32::consts::TAU;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc::Receiver,
};

pub(super) const RATE: u32 = 48_000;
pub(super) const BLOCK: usize = 1024;
pub(super) type Music = (u32, [f32; BLOCK]);
pub(super) const QUEUE: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sound {
    Step(Semantic),
    Jump,
    Land,
    Fire(Weapon),
    Glass,
    Teleport,
    Water,
    Boost,
    Timer(TimerTone),
}
impl Sound {
    fn channel(self) -> Channel {
        match self {
            Self::Step(_) => Channel::Footsteps,
            Self::Timer(_) => Channel::Timer,
            _ => Channel::Movement,
        }
    }
    fn length(self) -> u32 {
        let ms = match self {
            Self::Step(_) => 108,
            Self::Land => 145,
            Self::Jump => 93,
            Self::Fire(Weapon::Knife) => 135,
            Self::Fire(Weapon::Scout) => 220,
            Self::Fire(_) => 128,
            Self::Glass => 335,
            Self::Water => 305,
            Self::Boost => 360,
            Self::Teleport => 320,
            Self::Timer(TimerTone::Start | TimerTone::Split) => 310,
            Self::Timer(_) => 780,
        };
        RATE / 1000 * ms
    }
}
#[derive(Clone, Copy)]
pub(super) struct Cue {
    pub sound: Sound,
    pub gain: f32,
    pub pan: f32,
    pub peer: bool,
}

pub(super) struct Control {
    pub stop: AtomicBool,
    pub muted: AtomicBool,
    pub speed: AtomicU32,
    pub reset: AtomicU32,
    pub scene: AtomicU32,
    pub opens: AtomicU32,
    #[cfg(test)]
    pub samples: AtomicU32,
    #[cfg(test)]
    pub sounding: AtomicU32,
    channels: [AtomicU32; 7],
}
impl Control {
    pub fn new(levels: Volume) -> Self {
        Self {
            stop: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            speed: AtomicU32::new(0),
            reset: AtomicU32::new(0),
            scene: AtomicU32::new(0),
            opens: AtomicU32::new(0),
            #[cfg(test)]
            samples: AtomicU32::new(0),
            #[cfg(test)]
            sounding: AtomicU32::new(0),
            channels: Channel::ALL.map(|c| AtomicU32::new(c.percent(levels).into())),
        }
    }
    pub fn levels(&self, v: Volume) {
        for c in Channel::ALL {
            self.channels[c as usize].store(c.percent(v).into(), Ordering::Relaxed);
        }
    }
    pub(super) fn music_gain(&self) -> f32 {
        if self.muted.load(Ordering::Relaxed) {
            0.
        } else {
            self.gain(Channel::Music)
        }
    }
    fn gain(&self, c: Channel) -> f32 {
        self.channels[c as usize].load(Ordering::Relaxed) as f32 * 0.01
    }
}
#[derive(Clone, Copy)]
struct Voice {
    sample: Option<u8>,
    kind: Sound,
    age: u32,
    len: u32,
    gain: [f32; 2],
    noise: u32,
    lp: f32,
    heel: f32,
    cloth: f32,
}
fn noise(r: &mut u32) -> f32 {
    *r = r.wrapping_mul(1664525).wrapping_add(1013904223);
    ((*r >> 8) as f32) * (2. / 16777216.) - 1.
}
fn bell(t: f32, f: f32) -> f32 {
    if t < 0. {
        return 0.;
    }
    let phase = TAU * f * t;
    (libm::sinf(phase) + 0.18 * libm::sinf(phase * 2.005))
        * (t * 400.).min(1.)
        * libm::expf(-8.4 * t)
}
impl Voice {
    fn sample(&mut self, bank: &super::effects::Bank) -> [f32; 2] {
        if let Some(index) = self.sample {
            let value = bank.at(index, self.age);
            self.age += 1;
            return self.gain.map(|g| g * value);
        }
        let t = self.age as f32 / RATE as f32;
        let x = self.age as f32 / self.len as f32;
        let phase = TAU * t;
        self.age += 1;
        let n = noise(&mut self.noise);
        self.lp += 0.12 * (n - self.lp);
        // A soft low band for the sole, a second band for fabric and grit.
        // No pitched oscillator at takeoff, even on repeated scroll jumps.
        self.heel += 0.019 * (self.lp - self.heel);
        self.cloth += 0.32 * (n - self.cloth);
        let sole = self.heel * 3.2;
        let scuff = self.cloth - self.lp;
        let y = match self.kind {
            Sound::Step(k) => {
                let (weight, grit, ring) = match k {
                    Semantic::Wood => (1., 0.26, 0.057 * libm::sinf(phase * 182.)),
                    Semantic::Metal => (0.72, 0.42, 0.065 * libm::sinf(phase * 705.)),
                    Semantic::Glass => (0.66, 0.29, 0.051 * libm::sinf(phase * 1340.)),
                    Semantic::Water => (0.48, 0.76, 0.12 * n),
                    _ => (0.84, 0.36, 0.),
                };
                weight * sole + (grit * scuff + ring) * (1. - x)
            }
            Sound::Jump => {
                let lift = (t * 58.).min(1.);
                0.48 * sole + 0.2 * self.lp + lift * (0.32 * scuff + 0.04 * n)
            }
            Sound::Land => 1.15 * sole + (0.28 * self.lp + 0.37 * scuff) * (1. - x),
            Sound::Fire(Weapon::Knife) => (0.86 * self.lp + 0.31 * scuff) * (t * 38.).min(1.),
            Sound::Fire(tool) => {
                let (body, crack) = match tool {
                    Weapon::Scout => (1.5, 0.88),
                    Weapon::Usp => (1.16, 0.39),
                    _ => (1., 0.65),
                };
                body * sole + 0.45 * self.lp + crack * n * (1. - t * 38.).max(0.)
            }
            Sound::Glass => {
                let shard = (t * 59.).fract();
                (0.56 * (n - self.cloth) + 0.11 * libm::sinf(phase * 2992.)) * (1. - shard)
            }
            Sound::Water => {
                0.34 * n + 0.78 * self.lp + 0.11 * libm::sinf(phase * (610. + 1800. * x))
            }
            Sound::Boost => {
                x.sqrt() * (0.47 * libm::sinf(phase * (168. + 292. * x)) + 0.24 * self.lp)
            }
            Sound::Teleport => 0.68 * self.lp + 0.19 * libm::sinf(phase * (622. - 296. * x)),
            Sound::Timer(k) => {
                let (a, b, c) = match k {
                    TimerTone::Start => (523.25, 659.26, 0.),
                    TimerTone::Split => (783.99, 1046.5, 0.),
                    TimerTone::SplitFaster => (587.33, 659.26, 0.),
                    TimerTone::SplitSlower => (587.33, 493.88, 0.),
                    TimerTone::GroupUp => (369.99, 440., 587.33),
                    TimerTone::Finish => (440., 523.25, 659.26),
                    TimerTone::PersonalBest => (659.26, 783.99, 987.77),
                    TimerTone::WorldRecord => (783.99, 987.77, 1174.66),
                };
                0.53 * (bell(t, a) + bell(t - 0.085, b) + bell(t - 0.17, c))
            }
        };
        let amplitude = y * (t * 600.).min(1.) * (1. - x) * (1. - x);
        self.gain.map(|g| g * amplitude)
    }
}
pub(super) struct Mixer {
    pub effects: super::effects::Bank,
    input: Receiver<Cue>,
    music: Receiver<Music>,
    block: [f32; BLOCK],
    at: usize,
    voices: [Option<Voice>; 20],
    control: Arc<Control>,
    reset: u32,
    seed: u32,
    wind: f32,
    air: f32,
}
impl Mixer {
    pub fn new(input: Receiver<Cue>, music: Receiver<Music>, control: Arc<Control>) -> Self {
        Self {
            effects: Default::default(),
            input,
            music,
            block: [0.; BLOCK],
            at: BLOCK,
            voices: [None; 20],
            control,
            reset: 0,
            seed: 54334,
            wind: 0.,
            air: 0.,
        }
    }
    fn add(&mut self, c: Cue) {
        let gain = c.gain
            * self.control.gain(if c.peer {
                Channel::Peers
            } else {
                c.sound.channel()
            });
        if gain <= 0. {
            return;
        }
        let idx = self.voices.iter().position(Option::is_none).or_else(|| {
            self.voices
                .iter()
                .position(|v| v.is_some_and(|x| !matches!(x.kind, Sound::Timer(_))))
        });
        if let Some(i) = idx {
            let loaded = self.effects.find(c.sound);
            self.voices[i] = Some(Voice {
                sample: loaded.map(|x| x.0),
                kind: c.sound,
                age: 0,
                len: loaded.map_or_else(|| c.sound.length(), |x| x.1),
                gain: [gain * (1. - c.pan.max(0.)), gain * (1. + c.pan.min(0.))],
                noise: self.seed,
                lp: 0.,
                heel: 0.,
                cloth: 0.,
            });
        }
    }
    pub fn render(&mut self, buffer: &mut [f32]) {
        let reset = self.control.reset.load(Ordering::Acquire);
        let cleared = self.reset != reset;
        if cleared {
            self.reset = reset;
            self.voices.fill(None);
            self.at = BLOCK;
            self.air = 0.;
        }
        for _ in 0..QUEUE {
            let Ok(c) = self.input.try_recv() else { break };
            if !cleared {
                self.add(c);
            }
        }
        let speed = self.control.speed.load(Ordering::Relaxed) as f32;
        let target =
            ((speed - 400.) / 1500.).clamp(0., 1.) * self.control.gain(Channel::Wind) * 0.45;
        let master = self.control.gain(Channel::Master);
        let music = self.control.music_gain();
        let mut available = music > 0.;
        let scene = self.control.scene.load(Ordering::Acquire);
        let (stereo, tail) = buffer.as_chunks_mut::<2>();
        tail.fill(0.);
        for frame in stereo {
            self.air += (target - self.air) * 0.0004;
            self.wind += (noise(&mut self.seed) - self.wind) * 0.028;
            frame.fill(self.wind * self.air);
            if available {
                if self.at == BLOCK {
                    // A previous map's decoder can race a switch. Never
                    // let its queued samples bleed into the new soundscape.
                    available = false;
                    for _ in 0..8 {
                        let Ok((id, data)) = self.music.try_recv() else {
                            break;
                        };
                        if id == scene {
                            self.block = data;
                            self.at = 0;
                            available = true;
                            break;
                        }
                    }
                }
                if available {
                    for channel in frame.iter_mut() {
                        *channel += music * self.block[self.at];
                        self.at += 1;
                    }
                }
            }
            for slot in &mut self.voices {
                if let Some(v) = slot {
                    let [l, r] = v.sample(&self.effects);
                    frame[0] += l;
                    frame[1] += r;
                    if v.age >= v.len {
                        *slot = None;
                    }
                }
            }
            for s in frame {
                let x = *s * master;
                *s = if x.is_finite() {
                    x / (1. + x.abs())
                } else {
                    0.
                };
            }
        }
        #[cfg(test)]
        {
            self.control
                .samples
                .fetch_add(buffer.len() as u32, Ordering::Relaxed);
            if buffer.iter().any(|v| v.abs() > 0.000001) {
                self.control.sounding.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}
