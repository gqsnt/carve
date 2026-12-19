//! Collect only bounded emitter metadata at load. All script reads, archive
//! lookups, and decoder setup happen on the existing music worker.
use super::{MAX_EMITTERS, Track, sources};
use carve_assets::{Assets, normalize, soundscape};
use carve_bsp::{Entities, Vec3};
use std::{
    collections::BTreeMap,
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
        // A cooked scene may have a filtered installation index. Mount cstrike
        // references BEFORE appending hl2/hl2_sound_misc_dir.vpk so CS:S waves
        // always override HL2 waves consistently across raw and cooked loads.
        let mount = |assets: &mut Assets, paths: &[String]| {
            if let Some(game) = game.as_deref()
                && let Err(e) = assets.mount_references(game, paths.iter().map(String::as_str))
            {
                eprintln!("Soundscape archive unavailable ({e})");
            }
        };
        let mount_hl2_sound = |assets: &mut Assets| {
            if let Some(game) = game.as_deref() {
                let sound = game.join("hl2/hl2_sound_misc_dir.vpk");
                if sound.is_file()
                    && let Err(e) = assets.mount_vpk(&sound)
                {
                    eprintln!("Base audio archive unavailable ({e})");
                }
            }
        };
        if emitters.is_empty() {
            let ambient: Vec<_> = tracks.iter().map(|t| t.path.clone()).collect();
            mount(assets, &ambient);
            mount_hl2_sound(assets);
            return tracks;
        }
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
        let mut table: BTreeMap<String, soundscape::Definition> = BTreeMap::new();
        for path in scripts {
            let Some(data) = read(assets, &path, &mut budget) else {
                continue;
            };
            let Ok(defs) = soundscape::parse_definitions(&data) else {
                continue;
            };
            // The map script wins over the installation on duplicate names.
            for (name, def) in defs {
                if table.len() >= 4096 {
                    break;
                }
                table.entry(name).or_insert(def);
            }
        }
        let mut waves: Vec<String> = tracks.iter().map(|t| t.path.clone()).collect();
        for e in &emitters {
            let loops = soundscape::resolve(&table, &e.name);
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
                    path: bed.path,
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
        mount_hl2_sound(assets);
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
        // Before entering any soundscape, only the global ambient plays (0.2).
        // Entering `station` plays both beds (0.3 + 0.1 + 0.2 = 0.6), and leaving
        // every radius persists the last active soundscape until another takes over.
        for (x, expected) in [
            (500., 0.2),
            (0., 0.6),
            (20., 0.6),
            (120., 0.6),
            (200., 0.7),
            (232., 0.7),
        ] {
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
    fn cross_file_playsoundscape_and_cstrike_over_hl2_mount_priority() -> Result<()> {
        let wav = |sample: i16| -> Vec<u8> {
            let mut out = b"RIFF".to_vec();
            out.extend((36 + 97 * 4u32).to_le_bytes());
            out.extend(b"WAVEfmt ");
            out.extend(16u32.to_le_bytes());
            out.extend(1u16.to_le_bytes());
            out.extend(2u16.to_le_bytes());
            out.extend(RATE.to_le_bytes());
            out.extend((RATE * 4).to_le_bytes());
            out.extend(4u16.to_le_bytes());
            out.extend(16u16.to_le_bytes());
            out.extend(b"data");
            out.extend((97 * 4u32).to_le_bytes());
            for _ in 0..194 {
                out.extend(sample.to_le_bytes());
            }
            out
        };
        let css_wav = wav(16384);
        let hl2_wav = wav(4096);
        let hl2_only = wav(2048);

        let dir =
            std::env::temp_dir().join(format!("carve-soundscape-prio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("cstrike"))?;
        std::fs::create_dir_all(dir.join("hl2"))?;

        let (a_css, p_css) = archive(&[
            (
                MANIFEST,
                br#"soundscapes_manifest { file "scripts/soundscapes_base.txt" }"#,
            ),
            (
                "scripts/soundscapes_base.txt",
                br#"
                base.wind {
                    playlooping { volume "0.5" wave "shared.wav" }
                    playlooping { volume "0.5" wave "hl2_only.wav" }
                }
                room.nested {
                    playsoundscape { name "base.wind" volume "1.0" }
                }
                "#,
            ),
            ("sound/shared.wav", &css_wav),
        ])?;
        drop(a_css);
        std::fs::rename(&p_css, dir.join("cstrike/cstrike_pak_dir.vpk"))?;

        let (a_hl2, p_hl2) = archive(&[
            ("sound/shared.wav", &hl2_wav),
            ("sound/hl2_only.wav", &hl2_only),
        ])?;
        drop(a_hl2);
        std::fs::rename(&p_hl2, dir.join("hl2/hl2_sound_misc_dir.vpk"))?;

        let entities = Entities::parse(
            br#"{ "classname" "env_soundscape" "soundscape" "room.nested" "radius" "-1" }"#
                .to_vec(),
        )?;
        // Simulate a cooked scene load where Assets starts with no game VPKs mounted yet.
        let mut assets = Assets::default();
        let tracks = Playlist::new(&entities, "nested", Some(&dir)).resolve(&mut assets);
        assert_eq!(tracks.len(), 2);
        assert_eq!(
            assets.get("sound/shared.wav")?.as_deref(),
            Some(css_wav.as_slice()),
            "cstrike wave must override hl2_sound_misc on cooked load"
        );
        assert_eq!(
            assets.get("sound/hl2_only.wav")?.as_deref(),
            Some(hl2_only.as_slice()),
            "hl2_sound_misc fallback wave must still resolve"
        );
        drop(assets);
        let _ = std::fs::remove_dir_all(&dir);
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
