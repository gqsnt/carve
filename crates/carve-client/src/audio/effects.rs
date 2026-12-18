//! Built once on the device worker. A missing, silent or invalid installed
//! slot falls back independently. Only finite mono PCM reaches the mixer.
use super::{
    Assets, Semantic, Sound, TimerTone, Weapon,
    driver::Song,
    mixer::{BLOCK, RATE},
};
use std::f32::consts::{PI, TAU};

pub(super) const FILES: &[(Sound, &str)] = &[
    (Sound::Hop, "sound/player/footsteps/concrete2.wav"),
    (Sound::Land, "sound/player/footsteps/concrete1.wav"),
    (
        Sound::Step(Semantic::Concrete),
        "sound/player/footsteps/concrete1.wav",
    ),
    (
        Sound::Step(Semantic::Glass),
        "sound/player/footsteps/tile1.wav",
    ),
    (
        Sound::Step(Semantic::Wood),
        "sound/player/footsteps/wood1.wav",
    ),
    (
        Sound::Step(Semantic::Metal),
        "sound/player/footsteps/metal1.wav",
    ),
    (
        Sound::Step(Semantic::Water),
        "sound/player/footsteps/slosh1.wav",
    ),
    (
        Sound::Fire(Weapon::Knife),
        "sound/weapons/knife/knife_slash1.wav",
    ),
    (
        Sound::Fire(Weapon::Glock),
        "sound/weapons/glock/glock18-1.wav",
    ),
    (Sound::Fire(Weapon::Usp), "sound/weapons/usp/usp1.wav"),
    (
        Sound::Fire(Weapon::Scout),
        "sound/weapons/scout/scout_fire-1.wav",
    ),
    (Sound::Glass, "sound/physics/glass/glass_sheet_break1.wav"),
];

const VARIATIONS: [f32; 4] = [0.985, 0.994, 1.003, 1.012];
const MS: usize = RATE as usize / 1000;
const HZ: f32 = RATE as f32;

struct Clip {
    kind: Sound,
    pcm: Box<[i16]>,
    #[cfg(test)]
    installed: bool,
}
pub(super) struct Bank(Vec<Clip>);
impl Bank {
    pub fn prepare(mut files: Option<Assets>) -> Self {
        let mut clips = Vec::with_capacity(48);
        // The concrete step is a shorter cut of the same installed
        // recording as the landing. Decode adjacent uses only once.
        let mut last = "";
        let mut source = None;
        for (sound, path) in FILES
            .iter()
            .copied()
            .chain(
                [
                    Sound::Water,
                    Sound::Boost,
                    Sound::Teleport,
                    Sound::Wind,
                    Sound::Save,
                    Sound::Load,
                    Sound::Rewind,
                ]
                .map(|s| (s, "")),
            )
            .chain(TimerTone::ALL.map(|t| (Sound::Timer(t), "")))
        {
            let limit = duration(sound, true);
            if path != last {
                last = path;
                source = files.as_mut().and_then(|f| {
                    if path.is_empty() || !matches!(f.byte_len(path), Some(1..=1_048_576)) {
                        return None;
                    }
                    decode(f.get(path).ok()??, limit)
                });
            }
            let input = source.as_deref().map(|s| &s[..s.len().min(limit * MS)]);
            let pitched = matches!(sound, Sound::Step(_) | Sound::Land | Sound::Hop);
            for &pitch in if pitched { &VARIATIONS[..] } else { &[1.][..] } {
                let mut pcm = if let Some(source) = input {
                    let mut raw = Vec::with_capacity(source.len());
                    for i in 0..source.len() {
                        let at = i as f32 * pitch;
                        let j = at as usize;
                        let a = source.get(j).copied().unwrap_or_default();
                        let b = source.get(j + 1).copied().unwrap_or_default();
                        raw.push(a + (b - a) * at.fract());
                    }
                    raw
                } else {
                    synth(sound, pitch)
                };
                condition(sound, &mut pcm, input.is_some());
                clips.push(Clip {
                    kind: sound,
                    pcm: pcm
                        .into_iter()
                        .map(|s| (s * 32767.).round() as i16)
                        .collect(),
                    #[cfg(test)]
                    installed: input.is_some(),
                });
            }
        }
        Self(clips)
    }

    // The sample-exact mixer test includes a retired four-note chord at
    // tick 201. Supply its PCM only to that fixture, never as a wire tone.
    #[cfg(test)]
    pub(super) fn install_archive_chord(&mut self) {
        let mut samples = vec![0.; (205 + 3 * 300) * MS];
        for (hz, onset) in [(369.99, 0), (440., 65), (587.33, 135), (659.26, 205)] {
            pluck(&mut samples[onset * MS..], hz, 7., 300., true);
        }
        let gain = libm::powf(10., -14. / 20.) / peak(&samples).max(1e-10);
        let slot = self.slot(Sound::Timer(TimerTone::Finish), 0).unwrap();
        self.0[slot].pcm = samples
            .into_iter()
            .map(|s| (s * gain * 32767.).round() as i16)
            .collect();
    }
    pub fn slot(&self, sound: Sound, variant: u8) -> Option<usize> {
        let sound = match sound {
            Sound::Step(Semantic::Wood | Semantic::Metal | Semantic::Glass | Semantic::Water) => {
                sound
            }
            Sound::Step(_) => Sound::Step(Semantic::Concrete),
            _ => sound,
        };
        let base = self.0.iter().position(|v| v.kind == sound)?;
        let offset = if matches!(sound, Sound::Land | Sound::Hop | Sound::Step(_)) {
            usize::from(variant % 4)
        } else {
            0
        };
        Some(base + offset)
    }
    pub fn pcm(&self, slot: usize) -> &[i16] {
        &self.0[slot].pcm
    }
    #[cfg(test)]
    pub fn installed(&self, sound: Sound) -> Option<usize> {
        self.slot(sound, 0).filter(|&i| self.0[i].installed)
    }
    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.0.iter().map(|s| std::mem::size_of_val(&*s.pcm)).sum()
    }
}

fn decode(bytes: Vec<u8>, ms: usize) -> Option<Vec<f32>> {
    let mut decoder = Song::new(bytes)?;
    let limit = ms * MS;
    let mut mono = Vec::with_capacity(limit);
    let mut data = [0.; BLOCK];
    while mono.len() < limit {
        let n = decoder.read(&mut data);
        if n == 0 {
            break;
        }
        for &[l, r] in data
            .as_chunks::<2>()
            .0
            .iter()
            .take(n.min(limit - mono.len()))
        {
            let v = 0.5 * (l + r);
            if !v.is_finite() {
                return None;
            }
            mono.push(v.clamp(-1., 1.));
        }
    }
    (mono.len() >= MS * 10 && peak(&mono) > 0.001).then_some(mono)
}

// (Hz, onset in milliseconds). Every completion is one polyphonic
// recording in the bank and occupies a single voice in the callback.
struct Score {
    notes: &'static [(f32, usize)],
    attack: f32,
    decay: usize,
    db: f32,
    glass: bool,
}
fn score(tone: TimerTone) -> Score {
    use TimerTone::*;
    let (notes, attack, decay, db): (&[(f32, usize)], _, _, _) = match tone {
        Start => (&[(587.33, 0)], 3., 72, -23.),
        SplitFaster => (&[(587.33, 0), (659.26, 48)], 4., 115, -18.),
        SplitSlower => (&[(587.33, 0), (493.88, 55)], 6., 110, -20.),
        Split => (&[(587.33, 0)], 5., 130, -20.),
        Finish => (&[(293.66, 0), (369.99, 8), (440., 16)], 9., 360, -15.),
        PersonalBest => (&[(440., 0), (587.33, 75), (739.99, 155)], 6., 320, -13.),
        WorldRecord => (
            &[
                (293.66, 0),
                (440., 60),
                (587.33, 125),
                (739.99, 195),
                (880., 275),
            ],
            7.,
            430,
            -12.,
        ),
    };
    Score {
        notes,
        attack,
        decay,
        db,
        glass: matches!(tone, Finish | PersonalBest | WorldRecord),
    }
}
fn duration(sound: Sound, installed: bool) -> usize {
    match sound {
        Sound::Hop => 58,
        Sound::Land if installed => 150,
        Sound::Land => 165,
        Sound::Step(_) => 78,
        Sound::Teleport => 110,
        Sound::Timer(t) => {
            let s = score(t);
            s.notes.last().map_or(0, |n| n.1) + s.decay * 3
        }
        Sound::Save | Sound::Load => 52,
        Sound::Rewind => 32,
        Sound::Water => 145,
        Sound::Boost => 165,
        Sound::Fire(Weapon::Knife) => 108,
        Sound::Fire(Weapon::Scout) => 220,
        Sound::Fire(_) => 128,
        Sound::Glass => 215,
        Sound::Wind => 500,
    }
}

fn cosine(t: f32) -> f32 {
    if t >= 1. {
        1.
    } else {
        0.5 - 0.5 * libm::cosf(PI * t)
    }
}
fn peak(pcm: &[f32]) -> f32 {
    pcm.iter().fold(0_f32, |p, x| p.max(x.abs()))
}
fn envelope(pcm: &mut [f32], attack: f32, decay: f32, fade: f32) {
    let end = pcm.len().saturating_sub(1);
    for (i, s) in pcm.iter_mut().enumerate() {
        let ms = i as f32 / MS as f32;
        let remaining = (end - i) as f32 / MS as f32;
        *s *= cosine(ms / attack) * libm::expf(-ms / decay) * cosine(remaining / fade);
    }
}
struct LowPass {
    a: f32,
    y: f32,
}
impl LowPass {
    fn new(hz: f32) -> Self {
        Self {
            a: 1. - libm::expf(-TAU * hz / HZ),
            y: 0.,
        }
    }
    fn sample(&mut self, v: f32) -> f32 {
        self.y += self.a * (v - self.y);
        self.y
    }
}
fn condition(kind: Sound, pcm: &mut [f32], installed: bool) {
    let db = match kind {
        Sound::Land => {
            let mut hp = LowPass::new(35.);
            // Two identical poles give the installed transient a steeper
            // roll-off above 2 kHz. Set each pole to fc / sqrt(sqrt(2)-1)
            // so their combined -3 dB point stays at 650 Hz.
            let mut lp = LowPass::new(if installed { 650. * 1.553_774 } else { 720. });
            let mut second = LowPass::new(650. * 1.553_774);
            for s in pcm.iter_mut() {
                let v = lp.sample(*s - hp.sample(*s));
                *s = if installed { second.sample(v) } else { v };
            }
            if installed {
                envelope(pcm, 5., 48., 18.);
            } else {
                envelope(pcm, 6., 43., 15.);
            }
            -12.
        }
        Sound::Hop => {
            let mut lp = LowPass::new(1650.);
            for s in pcm.iter_mut() {
                *s = lp.sample(*s);
            }
            if installed {
                envelope(pcm, 3., 16., 10.);
            } else {
                envelope(pcm, 2.8, 16., 8.);
            }
            // Avoid a second tap from a late footstep transient. Taper
            // continuously down to the quiet tail before the 35 ms mark.
            let (body, tail) = pcm.split_at_mut((35 * MS).min(pcm.len()));
            let attenuation = (0.12 * peak(body) / peak(tail).max(1e-10)).min(1.);
            if attenuation < 1. {
                for (i, x) in body.iter_mut().skip(23 * MS).enumerate() {
                    *x *= 1. + (attenuation - 1.) * cosine(i as f32 / (12 * MS) as f32);
                }
                for x in tail {
                    *x *= attenuation;
                }
            }
            -17.
        }
        Sound::Timer(t) => score(t).db,
        Sound::Save => -21.,
        Sound::Load => -22.,
        Sound::Rewind => -29.,
        Sound::Step(_) => {
            envelope(pcm, 3., 27., 12.);
            -16.
        }
        Sound::Water => {
            envelope(pcm, 7., 60., 20.);
            -15.
        }
        Sound::Boost => {
            envelope(pcm, 14., 64., 22.);
            -19.
        }
        Sound::Teleport => {
            envelope(pcm, 19., 44., 32.);
            -22.
        }
        Sound::Fire(_) => {
            envelope(pcm, 1.5, 80., 12.);
            -9.
        }
        Sound::Glass => {
            envelope(pcm, 2., 73., 20.);
            -12.
        }
        Sound::Wind => -10.,
    };
    let mut gain = libm::powf(10., db / 20.) / peak(pcm).max(1e-10);
    if installed && kind == Sound::Land {
        gain = gain.min(2.);
    }
    for s in pcm {
        *s *= gain;
    }
}

fn pluck(pcm: &mut [f32], hz: f32, attack: f32, decay: f32, glass: bool) {
    let [two, three] = if glass { [0.14, 0.035] } else { [0.09, 0.018] };
    let last = pcm.len() - 1;
    for (i, s) in pcm.iter_mut().enumerate() {
        let ms = i as f32 / MS as f32;
        let phase = TAU * hz * (i as f32 / HZ);
        let ring =
            libm::sinf(phase) + two * libm::sinf(phase * 2.) + three * libm::sinf(phase * 3.);
        let tail = cosine((last - i) as f32 / (MS * 5) as f32);
        *s += ring * cosine(ms / attack) * libm::expf(-ms / decay) * tail;
    }
}

fn synth(kind: Sound, pitch: f32) -> Vec<f32> {
    let length = duration(kind, false) * MS;
    let mut samples = vec![0.; length];
    if let Sound::Timer(t) = kind {
        let s = score(t);
        for &(hz, onset) in s.notes {
            pluck(
                &mut samples[onset * MS..],
                hz,
                s.attack,
                s.decay as f32,
                s.glass,
            );
        }
        return samples;
    }
    if let Some(hz) = match kind {
        Sound::Save => Some(740.),
        Sound::Load => Some(494.),
        Sound::Rewind => Some(320.),
        _ => None,
    } {
        pluck(&mut samples, hz, 2., 12., false);
        return samples;
    }
    let mut seed = 0x65b3_11a3u32 ^ pitch.to_bits();
    let (low, high) = match kind {
        Sound::Land => (240., 850.),
        Sound::Hop => (310., 1450.),
        Sound::Wind => (120., 500.),
        Sound::Teleport => (210., 720.),
        _ => (190., 1150.),
    };
    let mut a = LowPass::new(low * pitch);
    let mut b = LowPass::new(high * pitch);
    for (i, s) in samples.iter_mut().enumerate() {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let noise = (seed >> 8) as f32 * (2. / 16777216.) - 1.;
        let t = i as f32 / HZ;
        let phase = TAU * t * pitch;
        let l = a.sample(noise);
        let h = b.sample(noise);
        let grit = h - l;
        *s = match kind {
            Sound::Land => {
                libm::sinf(92. * phase) + 0.2 * libm::sinf(138. * phase) + 1.2 * l + 0.38 * h
            }
            Sound::Hop => 0.65 * l + 0.35 * h,
            Sound::Step(k) => match k {
                Semantic::Wood => l + 0.26 * grit + 0.057 * libm::sinf(182. * phase),
                Semantic::Metal => 0.72 * l + 0.42 * grit + 0.065 * libm::sinf(705. * phase),
                Semantic::Glass => 0.66 * l + 0.29 * grit + 0.051 * libm::sinf(1340. * phase),
                Semantic::Water => 0.48 * l + 0.76 * grit + 0.12 * noise,
                _ => 0.84 * l + 0.36 * grit,
            },
            Sound::Fire(Weapon::Knife) => 0.62 * grit + 0.42 * h,
            Sound::Fire(w) => {
                let hz = match w {
                    Weapon::Scout => 70.,
                    Weapon::Usp => 115.,
                    _ => 146.,
                };
                0.46 * libm::sinf(phase * hz) + 0.38 * noise + h
            }
            Sound::Water => grit + noise * 0.08,
            Sound::Glass => 0.34 * noise + 0.78 * h + 0.11 * libm::sinf(phase * (610. + 8000. * t)),
            Sound::Boost => 0.32 * libm::sinf(phase * (168. + 850. * t)) + h,
            Sound::Teleport => h - l * 0.72,
            Sound::Wind => l + grit * 0.15,
            _ => 0.,
        };
    }
    if kind == Sound::Wind {
        // Crossfade the loop boundary once, without an oscillator or
        // per-frame random generator on the callback.
        let overlap = 30 * MS;
        let end = length - overlap;
        for i in 0..overlap {
            let a = cosine(i as f32 / overlap as f32);
            samples[i] = a * samples[i] + (1. - a) * samples[end + i];
        }
        samples.truncate(end);
    }
    samples
}
