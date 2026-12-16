//! Original CC0 cues. No file I/O, heap traffic or waiting in the mixer.
use super::{Channel, Semantic, TimerTone, Volume};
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
    Ramp,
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
            Self::Step(_) => 130,
            Self::Land => 185,
            Self::Jump => 135,
            Self::Ramp => 200,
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
    fn gain(&self, c: Channel) -> f32 {
        self.channels[c as usize].load(Ordering::Relaxed) as f32 * 0.01
    }
}
#[derive(Clone, Copy)]
struct Voice {
    kind: Sound,
    age: u32,
    len: u32,
    gain: [f32; 2],
    noise: u32,
    lp: f32,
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
    fn sample(&mut self) -> [f32; 2] {
        let t = self.age as f32 / RATE as f32;
        let x = self.age as f32 / self.len as f32;
        let phase = TAU * t;
        self.age += 1;
        let n = noise(&mut self.noise);
        self.lp += 0.12 * (n - self.lp);
        let y = match self.kind {
            Sound::Step(k) => {
                let (freq, rasp, ring) = match k {
                    Semantic::Wood => (173., 0.16, 0.12),
                    Semantic::Metal => (305., 0.29, 0.39),
                    Semantic::Glass => (530., 0.2, 0.32),
                    Semantic::Water => (103., 0.83, 0.03),
                    _ => (104., 0.36, 0.025),
                };
                let thud = libm::sinf(phase * freq * (1. - 0.32 * x));
                (0.32 * thud + rasp * (0.39 * n + 1.62 * self.lp)) * (1. - x)
                    + ring * libm::sinf(phase * freq * 3.37)
            }
            Sound::Jump => 0.32 * libm::sinf(phase * (206. + 126. * x)) + 0.38 * self.lp,
            Sound::Land => 0.57 * libm::sinf(phase * (115. - 38. * x)) + 0.55 * self.lp + 0.12 * n,
            Sound::Water => {
                0.34 * n + 0.78 * self.lp + 0.11 * libm::sinf(phase * (610. + 1800. * x))
            }
            Sound::Ramp => 0.20 * self.lp + 0.08 * n,
            Sound::Boost => {
                x.sqrt() * (0.47 * libm::sinf(phase * (168. + 292. * x)) + 0.24 * self.lp)
            }
            Sound::Teleport => 0.68 * self.lp + 0.19 * libm::sinf(phase * (622. - 296. * x)),
            Sound::Timer(k) => {
                let (a, b, c) = match k {
                    TimerTone::Start => (523.25, 659.26, 0.),
                    TimerTone::Split => (783.99, 1046.5, 0.),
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
            self.voices[i] = Some(Voice {
                kind: c.sound,
                age: 0,
                len: c.sound.length(),
                gain: [gain * (1. - c.pan.max(0.)), gain * (1. + c.pan.min(0.))],
                noise: self.seed,
                lp: 0.,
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
        let music = if self.control.muted.load(Ordering::Relaxed) {
            0.
        } else {
            self.control.gain(Channel::Music)
        };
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
                    let [l, r] = v.sample();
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
