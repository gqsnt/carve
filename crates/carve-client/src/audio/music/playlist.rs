//! Collect only bounded emitter metadata at load. All script reads, archive
//! lookups, and decoder setup happen on the existing music worker.
use super::{MAX_EMITTERS, Track, sources};
use carve_assets::{Assets, normalize, soundscape};
use carve_bsp::{Entities, Vec3};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

const MANIFEST: &str = "scripts/soundscapes_manifest.txt";
const SCRIPT_BYTES: usize = 2 * 1024 * 1024;
struct Emitter {
    name: String,
    id: u16,
    origin: Vec3,
    radius: Option<f32>,
}

#[derive(Default)]
pub(crate) struct Playlist {
    tracks: Vec<Track>,
    emitters: Vec<Emitter>,
    script: Option<String>,
    game: Option<PathBuf>,
}

fn read(assets: &mut Assets, file: &str, budget: &mut usize) -> Option<Vec<u8>> {
    let n = assets.byte_len(file)?;
    if n > soundscape::MAX_SCRIPT {
        return None;
    }
    *budget = budget.checked_sub(n)?;
    assets.get(file).ok()?
}

impl Playlist {
    pub fn new(entities: &Entities, map: &str, game: Option<&Path>) -> Self {
        let tracks = sources(entities);
        let emitters = entities
            .iter()
            .filter_map(|e| {
                if e.class() != "env_soundscape" || e.disabled() {
                    return None;
                }
                let name = e.string("soundscape").trim();
                let radius = e.number("radius", -1.);
                if name.is_empty() || name.len() > 256 || radius == 0. {
                    return None;
                }
                Some(Emitter {
                    name: name.to_ascii_lowercase(),
                    id: u16::try_from(e.id).ok()?,
                    origin: e.origin(),
                    radius: (radius > 0.).then_some(radius.min(65536.)),
                })
            })
            .take(MAX_EMITTERS - tracks.len())
            .collect();
        Self {
            tracks,
            emitters,
            script: normalize(map)
                .filter(|m| !m.contains('/'))
                .map(|m| format!("scripts/soundscapes_{m}.txt")),
            game: game.map(Path::to_owned),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.emitters.is_empty()
    }

    pub(super) fn resolve(self, assets: &mut Assets) -> Vec<Track> {
        let Self {
            mut tracks,
            emitters,
            script,
            game,
        } = self;
        if emitters.is_empty() {
            return tracks;
        }
        // A cooked scene may have a filtered installation index. Add only
        // unresolved script and wave names while preserving map priority.
        let mount = |assets: &mut Assets, paths: &[String]| {
            if let Some(game) = game.as_deref()
                && let Err(e) = assets.mount_references(game, paths.iter().map(String::as_str))
            {
                eprintln!("Soundscape archive unavailable ({e})");
            }
        };
        let mut budget = SCRIPT_BYTES;
        let mut scripts: Vec<_> = script.into_iter().collect();
        scripts.push(MANIFEST.into());
        mount(assets, &scripts);
        scripts.pop();
        if let Some(bytes) = read(assets, MANIFEST, &mut budget)
            && let Ok(files) = soundscape::manifest(&bytes)
        {
            mount(assets, &files);
            scripts.extend(files);
        }
        let mut definitions = HashMap::new();
        for path in scripts {
            let Some(data) = read(assets, &path, &mut budget) else {
                continue;
            };
            let Ok(mut beds) = soundscape::definitions(&data) else {
                continue;
            };
            // The map script wins over the installation on duplicate names.
            for e in &emitters {
                if let Some(loops) = beds.remove(&e.name) {
                    definitions.entry(e.name.as_str()).or_insert(loops);
                }
            }
            if emitters
                .iter()
                .all(|e| definitions.contains_key(e.name.as_str()))
            {
                break;
            }
        }
        let mut waves = vec![];
        for e in &emitters {
            let Some(loops) = definitions.get(e.name.as_str()) else {
                continue;
            };
            for bed in loops {
                if tracks.len() == MAX_EMITTERS {
                    break;
                }
                let radius = match (e.radius, bed.radius) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                waves.push(bed.path.clone());
                tracks.push(Track {
                    path: bed.path.clone(),
                    id: e.id,
                    gain: bed.volume,
                    area: radius.map(|r| (e.origin, r)),
                    repeat: true,
                    playing: true,
                    soundscape: true,
                    startup: Vec::new(),
                });
            }
        }
        mount(assets, &waves);
        tracks
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Listener, Room};
    use super::*;
    use crate::audio::{
        Audio, Contacts, Volume,
        mixer::{BLOCK, RATE},
    };
    use anyhow::{Context, Result};
    use carve_assets::test_support::archive;
    use carve_sim::TickRate;
    use std::time::Duration;

    fn signal() -> Vec<u8> {
        // 97 stereo frames, deliberately shorter than and coprime to a block.
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + 97 * 4u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(RATE.to_le_bytes());
        wav.extend((RATE * 4).to_le_bytes());
        wav.extend(4u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((97 * 4u32).to_le_bytes());
        for _ in 0..194 {
            wav.extend(8192i16.to_le_bytes());
        }
        wav
    }
    fn listener(at: Vec3) -> Listener {
        Listener {
            at,
            sounds: [None; 8],
        }
    }

    #[test]
    fn loop_manifest_map_priority_room_boundaries_and_callback_allocations() -> Result<()> {
        let map = br#"
            { "classname" "ambient_generic" "message" "pulse.wav" "spawnflags" "1" "health" "2" }
            { "classname" "env_soundscape" "soundscape" "STATION" "radius" "80" "origin" "20 0 0" }
            { "classname" "env_soundscape" "soundscape" "valley" "radius" "32" "origin" "200 0 0" }
            { "classname" "env_soundscape" "soundscape" "valley" "StartDisabled" "1" }
            { "classname" "env_soundscape" "soundscape" "station" "origin" "21 0 0" "radius" "80" }
        "#;
        let (mut assets, file) = archive(&[
            (
                MANIFEST,
                br#"soundscapes_manifest { file "scripts/areas.txt" }"#,
            ),
            (
                "scripts/areas.txt",
                br#"
                station { playlooping { wave "wrong.wav" } }
                valley { playlooping { volume "0.5" wave "pulse.wav" } }
            "#,
            ),
            (
                "scripts/soundscapes_hill.txt",
                br#"
                station {
                    playlooping { volume "0.3" wave "pulse.wav" }
                    playlooping { volume "0.1" wave "pulse.wav" radius "40" }
                    playrandom { wave "random.wav" }
                }"#,
            ),
            ("sound/pulse.wav", &signal()),
        ])?;
        let playlist = Playlist::new(&Entities::parse(map.to_vec())?, "Hill", None);
        let tracks = playlist.resolve(&mut assets);
        assert_eq!(tracks.len(), 6);
        assert!(tracks.iter().all(|t| t.path == "sound/pulse.wav"));
        let mut room = Room::new(assets, tracks);
        let (audio, mut mixer, input) =
            Audio::channel(TickRate::Hundred, Volume::default(), Contacts::default());
        let mut frame = [0.; BLOCK];
        for (x, expected) in [(0., 0.475), (20., 0.6), (200., 0.7), (232., 0.2)] {
            room.listen(listener(Vec3::X * x));
            let samples = room.next(Duration::ZERO).context("bed")?;
            assert!(
                samples.iter().all(|s| (s - expected * 0.25).abs() < 1e-5),
                "at {x} min={} max={}",
                samples.iter().copied().fold(1., f32::min),
                samples.iter().copied().fold(0., f32::max)
            );
            input
                .lock()
                .map_err(|_| anyhow::anyhow!("music feed"))?
                .push((0, samples))
                .map_err(|_| anyhow::anyhow!("full"))?;
            let counts = allocation_counter::measure(|| mixer.render(&mut frame));
            assert_eq!(counts.count_total, 0);
            assert!(frame.iter().any(|s| *s > 0.));
        }
        drop((audio, room));
        std::fs::remove_file(file)?;
        Ok(())
    }

    #[test]
    fn expansion_respects_combined_emitter_budget() -> Result<()> {
        let e = r#"{"classname" "env_soundscape" "soundscape" "hill" "radius" "-1"}"#;
        let entities = Entities::parse(e.repeat(512).into_bytes())?;
        let (mut assets, file) = archive(&[(
            "scripts/soundscapes_test.txt",
            br#"hill { playlooping { wave "a.wav" } playlooping { wave "b.wav" } }"#,
        )])?;
        let tracks = Playlist::new(&entities, "test", None).resolve(&mut assets);
        assert_eq!(tracks.len(), MAX_EMITTERS);
        assert!(
            tracks
                .iter()
                .all(|t| t.area.is_none() && t.repeat && t.playing)
        );
        drop(assets);
        std::fs::remove_file(file)?;
        Ok(())
    }

    #[test]
    #[ignore = "read-only map and installed audio archives"]
    fn installed_map_soundscape() -> Result<()> {
        let name = std::env::var("CARVE_AUDIO_MAP")?;
        let path =
            PathBuf::from(std::env::var_os("MAPS").context("MAPS")?).join(format!("{name}.bsp"));
        let game = PathBuf::from(std::env::var_os("CSS").context("CSS")?);
        let entities = carve_bsp::Bsp::open(&path)?.entities()?;
        let mut assets = Assets::default();
        assets.mount_bsp(&path)?;
        assets.mount_vpk(&game.join("hl2/hl2_sound_misc_dir.vpk"))?;
        let tracks = Playlist::new(&entities, &name, Some(&game)).resolve(&mut assets);
        let loops: Vec<_> = tracks.into_iter().filter(|t| t.soundscape).collect();
        let wanted = loops.len();
        let mut measured = 0;
        for t in loops {
            let at = t.area.map_or(Vec3::ZERO, |(p, _)| p);
            let mut room = Room::new(assets.fork(), vec![t]);
            room.listen(listener(at));
            let peak = (0..100)
                .filter_map(|_| room.next(Duration::ZERO))
                .flatten()
                .map(f32::abs)
                .fold(0., f32::max);
            measured += usize::from(peak > 0.00001);
        }
        println!("Map {name} looping tracks={wanted} non-silent={measured}");
        assert!(wanted > 0 && measured == wanted);
        Ok(())
    }
}
