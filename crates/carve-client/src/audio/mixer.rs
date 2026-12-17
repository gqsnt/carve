//! The device callback owns both consumers, the immutable PCM bank and
//! twenty voices. No shared decoder state, locking or waveform generation.
use super::{Channel, Semantic, TimerTone, Volume, Weapon, effects::Bank};
use rtrb::Consumer;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
};

pub(super) const RATE: u32 = 48_000;
pub(super) const BLOCK: usize = 1024;
pub(super) type Music = (u32, [f32; BLOCK]);
pub(super) const QUEUE: usize = 64;
const SMOOTH: u16 = (RATE / 100) as u16;
const RELEASE: u16 = (RATE / 200) as u16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sound {
    Step(Semantic),
    Hop,
    Land,
    Fire(Weapon),
    Glass,
    Teleport,
    Water,
    Boost,
    Wind,
    Timer(TimerTone),
    Save,
    Load,
    Rewind,
}
impl Sound {
    fn channel(self) -> Channel {
        match self {
            Self::Timer(_) => Channel::Timer,
            Self::Fire(_) | Self::Glass => Channel::Weapons,
            Self::Save | Self::Load | Self::Rewind => Channel::Ui,
            Self::Wind => Channel::Wind,
            _ => Channel::Movement,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Cue {
    pub sound: Sound,
    pub gain: f32,
    pub pan: f32,
    pub peer: bool,
}
impl Cue {
    pub fn channel(self) -> Channel {
        if self.peer {
            Channel::Peers
        } else {
            self.sound.channel()
        }
    }
}
pub(super) struct Queued {
    cue: Cue,
    reset: u32,
    cut: u32,
}

pub(super) struct Control {
    pub stop: AtomicBool,
    pub muted: AtomicBool,
    pub speed: AtomicU32,
    pub reset: AtomicU32,
    pub cut: AtomicU32,
    pub scene: AtomicU32,
    pub opens: AtomicU32,
    #[cfg(test)]
    pub samples: AtomicU32,
    #[cfg(test)]
    pub sounding: AtomicU32,
    channels: AtomicU64,
    mutes: AtomicU32,
}

impl Control {
    pub fn new(levels: Volume) -> Self {
        Self {
            stop: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            speed: AtomicU32::new(0),
            reset: AtomicU32::new(0),
            cut: AtomicU32::new(0),
            scene: AtomicU32::new(0),
            opens: AtomicU32::new(0),
            #[cfg(test)]
            samples: AtomicU32::new(0),
            #[cfg(test)]
            sounding: AtomicU32::new(0),
            channels: AtomicU64::new(u64::from_le_bytes(Channel::ALL.map(|c| c.percent(levels)))),
            mutes: AtomicU32::new(levels.mute_mask.into()),
        }
    }
    pub fn levels(&self, v: Volume) {
        let levels = Channel::ALL.map(|c| c.percent(v));
        self.channels
            .store(u64::from_le_bytes(levels), Ordering::Relaxed);
        self.mutes.store(v.mute_mask.into(), Ordering::Release);
    }
    pub fn stamp(&self, cue: Cue) -> Queued {
        Queued {
            cue,
            reset: self.reset.load(Ordering::Relaxed),
            cut: self.cut.load(Ordering::Relaxed),
        }
    }
    fn muted_mask(&self) -> u32 {
        self.mutes.load(Ordering::Acquire)
            | (u32::from(self.muted.load(Ordering::Relaxed)) << Channel::Ambient as u8)
    }
    fn gains(&self) -> [f32; 8] {
        self.channels
            .load(Ordering::Relaxed)
            .to_le_bytes()
            .map(|n| f32::from(n) * 0.01)
    }
    pub fn music_gain(&self) -> f32 {
        if self.muted_mask() & (1 << Channel::Ambient as u8) != 0 {
            0.
        } else {
            self.gains()[Channel::Ambient as usize]
        }
    }
}

#[derive(Clone, Copy)]
struct Fader {
    value: f32,
    target: f32,
    step: f32,
    left: u16,
}
impl Fader {
    fn fixed(value: f32) -> Self {
        Self {
            value,
            target: value,
            step: 0.,
            left: 0,
        }
    }
    fn set(&mut self, level: f32, mute: bool) {
        if mute {
            *self = Self::fixed(0.);
        } else if self.target != level {
            self.target = level;
            self.step = (level - self.value) / f32::from(SMOOTH);
            self.left = SMOOTH;
        }
    }
    fn sample(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            self.value = if self.left == 0 {
                self.target
            } else {
                self.value + self.step
            };
        }
        self.value
    }
}

#[derive(Clone, Copy)]
struct Voice {
    slot: usize,
    bus: Channel,
    age: usize,
    gains: [f32; 2],
    release: u16,
}
impl Voice {
    fn release(&mut self) {
        if self.release == 0 {
            self.release = RELEASE;
        }
    }
}

pub(super) struct Mixer {
    pub effects: Bank,
    input: Consumer<Queued>,
    music: Consumer<Music>,
    block: [f32; BLOCK],
    at: usize,
    voices: [Option<Voice>; 20],
    control: Arc<Control>,
    gains: [Fader; 8],
    reset: u32,
    cut: u32,
    variation: u8,
    wind: usize,
    cursor: usize,
    air: Fader,
}
impl Mixer {
    pub fn new(
        input: Consumer<Queued>,
        music: Consumer<Music>,
        control: Arc<Control>,
        effects: Bank,
    ) -> Self {
        let gains = control.gains().map(Fader::fixed);
        let wind = effects.slot(Sound::Wind, 0).unwrap_or_default();
        Self {
            effects,
            input,
            music,
            block: [0.; BLOCK],
            at: BLOCK,
            voices: [None; 20],
            control,
            gains,
            reset: 0,
            cut: 0,
            variation: 0,
            wind,
            cursor: 0,
            air: Fader::fixed(0.),
        }
    }
    #[cfg(test)]
    pub fn take_cue(&mut self) -> Option<Cue> {
        self.input.pop().ok().map(|s| s.cue)
    }

    fn interrupt(&mut self, peers: bool) {
        for v in self.voices.iter_mut().flatten() {
            if v.bus == Channel::Movement || (peers && v.bus == Channel::Peers) {
                v.release();
            }
        }
    }
    fn add(&mut self, c: Cue) {
        let bus = c.channel();
        if self.gains[bus as usize].target == 0.
            || self.gains[Channel::Master as usize].target == 0.
        {
            return;
        }
        let Some(slot) = self.effects.slot(c.sound, self.variation) else {
            return;
        };
        if matches!(c.sound, Sound::Step(_) | Sound::Land | Sound::Hop) {
            self.variation = self.variation.wrapping_add(1);
            if !c.peer {
                self.interrupt(false);
            }
        }
        let idx = self.voices.iter().position(Option::is_none).or_else(|| {
            self.voices
                .iter()
                .enumerate()
                .filter_map(|(i, v)| {
                    let voice = (*v)?;
                    (voice.bus != Channel::Timer).then_some((
                        i,
                        voice.bus == Channel::Peers,
                        voice.age,
                    ))
                })
                .max_by_key(|&(_, peer, age)| (peer, age))
                .map(|(i, _, _)| i)
        });
        if let Some(i) = idx {
            let gain = c.gain / 32767.;
            self.voices[i] = Some(Voice {
                slot,
                bus,
                age: 0,
                release: 0,
                gains: [gain * (1. - c.pan.max(0.)), gain * (1. + c.pan.min(0.))],
            });
        }
    }

    pub fn render(&mut self, buffer: &mut [f32]) {
        let reset = self.control.reset.load(Ordering::Acquire);
        if self.reset != reset {
            self.reset = reset;
            self.voices.fill(None);
            self.at = BLOCK;
            self.air = Fader::fixed(0.);
        }
        let cut = self.control.cut.load(Ordering::Acquire);
        if self.cut != cut {
            self.cut = cut;
            self.interrupt(true);
        }
        let mutes = self.control.muted_mask();
        let levels = self.control.gains();
        for (i, bus) in self.gains.iter_mut().enumerate() {
            bus.set(levels[i], mutes & (1 << i) != 0);
        }
        for _ in 0..QUEUE {
            let Ok(item) = self.input.pop() else {
                break;
            };
            if item.reset != reset
                || (item.cut != cut
                    && matches!(item.cue.channel(), Channel::Movement | Channel::Peers))
            {
                continue;
            }
            self.add(item.cue);
        }
        let speed = self.control.speed.load(Ordering::Relaxed) as f32;
        self.air.set(
            ((speed - 400.) / 1500.).clamp(0., 1.) * 0.45 / 32767.,
            false,
        );
        let wind = self.effects.pcm(self.wind);
        let scene = self.control.scene.load(Ordering::Acquire);
        let mut available = mutes & (1 << Channel::Ambient as usize) == 0;
        let (stereo, tail) = buffer.as_chunks_mut::<2>();
        tail.fill(0.);
        for frame in stereo {
            let gain = self.gains.each_mut().map(Fader::sample);
            let wind_gain = self.air.sample() * gain[Channel::Wind as usize];
            frame.fill(f32::from(wind[self.cursor]) * wind_gain);
            self.cursor += 1;
            if self.cursor == wind.len() {
                self.cursor = 0;
            }
            if available && gain[Channel::Ambient as usize] > 0. {
                if self.at == BLOCK {
                    available = false;
                    for _ in 0..3 {
                        let Ok((id, data)) = self.music.pop() else {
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
                        *channel += gain[Channel::Ambient as usize] * self.block[self.at];
                        self.at += 1;
                    }
                }
            }
            for slot in &mut self.voices {
                if let Some(v) = slot {
                    let pcm = self.effects.pcm(v.slot);
                    let mut sample = f32::from(pcm[v.age]) * gain[v.bus as usize];
                    v.age += 1;
                    let mut finished = v.age == pcm.len();
                    if v.release != 0 {
                        v.release -= 1;
                        sample *= f32::from(v.release) / f32::from(RELEASE);
                        finished |= v.release == 0;
                    }
                    frame[0] += sample * v.gains[0];
                    frame[1] += sample * v.gains[1];
                    if finished {
                        *slot = None;
                    }
                }
            }
            for s in frame {
                *s = limit(*s * gain[Channel::Master as usize]);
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

// Unit slope up to the knee preserves prepared cue levels. Finite even on
// non-finite decoder input or an overdriven mix of all twenty voices.
fn limit(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.;
    }
    let excess = x.abs() - 0.88;
    if excess <= 0. {
        x
    } else {
        (0.88 + 0.12 * (excess / (excess + 0.12))).copysign(x)
    }
}
