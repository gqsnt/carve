//! Short samples from an optional installation. The local synth takes each
//! missing or malformed slot independently. No archive data goes into proofs.
use super::{
    Assets, Semantic, Sound, Weapon,
    driver::Song,
    mixer::{BLOCK, RATE},
};

pub(super) const FILES: &[(Sound, &str)] = &[
    (Sound::Jump, "sound/player/footsteps/concrete2.wav"),
    (Sound::Land, "sound/player/footsteps/concrete3.wav"),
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

#[derive(Default)]
pub(super) struct Bank(Vec<(Sound, Box<[f32]>)>);
impl Bank {
    pub fn load(mut files: Assets) -> Self {
        let mut samples = Vec::new();
        for &(kind, path) in FILES {
            if matches!(files.byte_len(path), Some(1..=1_048_576))
                && let Ok(Some(bytes)) = files.get(path)
                && let Some(pcm) = decode(kind, bytes)
            {
                samples.push((kind, pcm));
            }
        }
        Self(samples)
    }

    pub fn find(&self, sound: Sound) -> Option<(u8, u32)> {
        self.0
            .iter()
            .enumerate()
            .find_map(|(i, (kind, v))| (*kind == sound).then_some((i as u8, v.len() as u32)))
    }

    pub fn at(&self, slot: u8, frame: u32) -> f32 {
        self.0[slot as usize].1[frame as usize]
    }
}

fn decode(kind: Sound, bytes: Vec<u8>) -> Option<Box<[f32]>> {
    let mut decoder = Song::new(bytes)?;
    let (ms, peak) = match kind {
        Sound::Jump => (115, 0.31),
        Sound::Step(_) => (175, 0.48),
        Sound::Land => (215, 0.64),
        Sound::Fire(Weapon::Knife) => (170, 0.58),
        _ => (420, 0.76),
    };
    let limit = (RATE / 1000 * ms) as usize;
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
    let level = mono.iter().fold(0.0_f32, |p, v| p.max(v.abs()));
    if level < 0.001 {
        return None;
    }
    let length = mono.len();
    let gain = (peak / level).min(2.);
    for (i, s) in mono.iter_mut().enumerate() {
        let release = ((length - i) as f32 / (RATE / 50) as f32).min(1.);
        *s *= gain * release;
    }
    Some(mono.into_boxed_slice())
}
