use super::*;
use anyhow::{Context, Result};
use mixer::{BLOCK, RATE};
use std::time::Instant;

fn render_wav(duplicates: bool) -> Vec<u8> {
    let (mut audio, mut mixer, _) = Audio::channel(
        TickRate::Hundred,
        Volume {
            wind: 17,
            ..Default::default()
        },
        Contacts::default(),
    );
    mixer.effects.install_archive_chord();
    let mut wav = Vec::with_capacity(44 + RATE as usize * 4 * 3);
    wav.extend(b"RIFF");
    wav.extend((36 + RATE * 4 * 3).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 4).to_le_bytes());
    wav.extend(4u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((RATE * 4 * 3).to_le_bytes());
    let mut before = View::default();
    let mut buf = [0.; 960];
    for tick in 1..=300u32 {
        let mut after = before;
        after.tick = tick;
        after.player.ground = (tick <= 40 || tick > 80).then_some(0);
        after.player.velocity.x = if tick < 155 { 240. } else { 950. };
        after.player.water_level = u8::from((87..102).contains(&tick));
        let tone = match tick {
            8 => Some(TimerTone::Start),
            100 => Some(TimerTone::Split),
            132 => Some(TimerTone::SplitSlower),
            146 => Some(TimerTone::PersonalBest),
            179 => Some(TimerTone::SplitFaster),
            201 => Some(TimerTone::Finish),
            220 => Some(TimerTone::WorldRecord),
            _ => None,
        };
        if let Some(t) = tone {
            after.timer_tone = Some((tick, t));
        }
        let mut step = Step::default();
        step.movement.jumped = tick == 41;
        step.movement.landed = tick == 81;
        if step.movement.landed {
            step.movement.approach = Some(Vec3::NEG_Z * 480.);
        }
        step.movement.ramp_touch = tick == 62;
        step.movement.attack = match tick {
            13 => Weapon::Knife,
            68 => Weapon::Glock,
            110 => Weapon::Usp,
            197 => Weapon::Scout,
            _ => Weapon::Empty,
        };
        step.glass_broken = tick == 68;
        step.teleported = tick == 122;
        if tick == 140 {
            step.impulse_gain = 280.;
        }
        audio.step(tick, before, after, step, None);
        if tick == 35 {
            assert_ne!(audio.history.lanes[35].1 & (1 << 2), 0);
        }
        if duplicates {
            for _ in 0..3 {
                audio.step(tick, before, after, step, None);
                audio.timer(before.timer_tone);
                if tick >= 50 {
                    audio.local(41, 0, Sound::Hop, 0.9);
                }
                if tick >= 42 {
                    audio.local(35, 2, Sound::Step(Semantic::Wood), 0.9);
                }
            }
        }
        mixer.render(&mut buf);
        for s in buf {
            assert!(s.is_finite() && s.abs() <= 1.);
            wav.extend(((s * 32767.) as i16).to_le_bytes());
        }
        before = after;
    }
    wav
}

#[test]
fn synthesized_wav_and_rollback_are_sample_exact() -> Result<()> {
    let bytes = render_wav(false);
    use sha2::{Digest, Sha256};
    assert_eq!(bytes, render_wav(true));
    let digest = format!("{:x}", Sha256::digest(&bytes));
    assert_eq!(
        digest,
        "4d2ef6e4c2592066402877acb935f242cacfffd291730f8213974534224c031c"
    );
    if let Some(path) = std::env::var_os("CARVE_AUDIO_DIR") {
        std::fs::write(std::path::Path::new(&path).join("synthetic.wav"), &bytes)?;
    }
    println!("WAV SHA-256={digest} rollback=sample-exact");
    assert_eq!(bytes.len(), 44 + RATE as usize * 12);
    assert_eq!(&bytes[..4], b"RIFF");
    assert!(bytes[44..].iter().any(|&v| v > 0));
    let samples = bytes[44..].as_chunks::<2>().0;
    let peak = samples
        .iter()
        .map(|&s| i16::from_le_bytes(s).unsigned_abs())
        .max()
        .context("samples")?;
    assert!((2000..32000).contains(&peak));
    for t in TimerTone::ALL {
        let (mut output, mut mix, _) =
            Audio::channel(TickRate::Source, Default::default(), Contacts::default());
        let mut frames = [0.; BLOCK];
        output.timer(Some((97, t)));
        mix.render(&mut frames);
        assert!(frames.iter().any(|&x| x != 0.));
    }
    Ok(())
}

#[test]
fn seq_ids_survive_wrap_late_receipts_and_wrong_world() {
    let mut h = History::new(7, 4);
    let mut k = Key {
        session: 7,
        world_gen: 4,
        tick: u32::MAX - 2,
        event_seq: 6,
    };
    assert!(h.claim(k));
    assert!(h.claim(Key { tick: 3, ..k }));
    assert!(!h.claim(k));
    k.event_seq += 1;
    assert!(h.claim(k));
    assert!(!h.claim(Key {
        session: 3,
        tick: 4,
        ..k
    }));
    assert!(!h.claim(Key {
        world_gen: 3,
        tick: 5,
        ..k
    }));
    assert!(h.claim(Key { tick: 1050, ..k }));
    assert!(!h.claim(k));
    assert!(History::new(7, 5).claim(Key { world_gen: 5, ..k }));
}

#[test]
fn surface_timbres_music_mute_and_spectator_focus() -> Result<()> {
    let sample = |s| {
        let (mut output, mut mix, _) =
            Audio::channel(TickRate::Source, Default::default(), Contacts::default());
        let mut frames = [0.; BLOCK];
        output.local(1, 2, Sound::Step(s), 1.);
        mix.render(&mut frames);
        frames
    };
    assert_ne!(sample(Semantic::Wood), sample(Semantic::Metal));
    assert_ne!(sample(Semantic::Glass), sample(Semantic::Water));
    let (mut output, mut mix, tx) =
        Audio::channel(TickRate::Hundred, Default::default(), Contacts::default());
    assert!(!output.peers());
    let mut frames = [0.; BLOCK];
    output.emit(
        1,
        16,
        Cue {
            sound: Sound::Hop,
            gain: 1.,
            pan: 0.,
            peer: true,
        },
    );
    mix.render(&mut frames);
    assert_eq!(frames, [0.; BLOCK]);
    let pose = Avatar {
        position: Vec3::ZERO,
        pitch: 0.,
        yaw: 0.,
        ducked: false,
        grounded: false,
        cut: 1,
    };
    output.focused(2, pose, 0.);
    output.focused(
        3,
        Avatar {
            position: Vec3::Z * 2.,
            ..pose
        },
        150.,
    );
    mix.render(&mut frames);
    assert_eq!(frames, [0.; BLOCK], "rising air is not a takeoff");
    let floor = Avatar {
        grounded: true,
        ..pose
    };
    output.focused(4, floor, 150.);
    output.focused(5, floor, 150.);
    output.focused(
        6,
        Avatar {
            position: Vec3::Z * 3.,
            ..pose
        },
        150.,
    );
    mix.render(&mut frames);
    assert!(frames.iter().any(|&s| s != 0.));
    assert!(output.command("!stopsound"));
    tx.lock()
        .unwrap()
        .push((0, [0.6; BLOCK]))
        .map_err(|_| anyhow::anyhow!("music input"))?;
    mix.render(&mut frames);
    assert_eq!(frames, [0.; BLOCK]);
    assert!(output.command("!music on"));
    mix.render(&mut frames);
    assert!(frames.iter().all(|&s| s > 0.));
    Ok(())
}

#[test]
fn map_music_uses_only_valid_ambient_references() -> Result<()> {
    let entities = carve_bsp::Entities::parse(
        br##"
        {"classname" "ambient_generic" "message" "#Music/Run.MP3" "spawnflags" "1"}
        {"classname" "ambient_generic" "message" "../other.wav" "spawnflags" "1"}
        {"classname" "ambient_generic" "message" "Sound/Sleep.wav" "spawnflags" "17"}
        {"classname" "ambient_generic" "message" "sound/local.wav" "spawnflags" "32"}
        {"classname" "ambient_generic" "message" "reporters_2.wav"}
        {"classname" "ambient_generic" "message" "file.bin" "spawnflags" "1"}
    "##
        .to_vec(),
    )?;
    let tracks = music::tracks(&entities);
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].path, "sound/music/run.mp3");
    let all = music::sources(&entities);
    assert_eq!(all.len(), 4);
    assert_eq!(all[2].path, "sound/local.wav");
    Ok(())
}

#[test]
#[ignore = "Row 9 offline WAV diagnostic only"]
fn measure_wave_file() -> Result<()> {
    let mut samples = [0u128; 31];
    let mut output = vec![];
    for slot in &mut samples {
        let start = Instant::now();
        let data = std::hint::black_box(render_wav(false));
        *slot = start.elapsed().as_nanos();
        output = data;
    }
    samples.sort_unstable();
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../artifacts/wave1_5/audio");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("cues.wav"), &output)?;
    println!(
        "Row 9 diagnostic WAV 3 s stereo PCM16 48000 Hz 300 ticks at 100 Hz bytes={} samples=31 p50={} p95={} max={} ns, disk excluded",
        output.len(),
        samples[15],
        samples[29],
        samples[30]
    );
    Ok(())
}

pub(super) fn virtual_archive() -> Result<(Assets, std::path::PathBuf)> {
    use std::{fs, path::Path};
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    fs::create_dir_all(&root)?;
    let mut tag = 0u32;
    let (path, mut file) = loop {
        let path = root.join(format!("music-{}-{tag}_dir.vpk", std::process::id()));
        match fs::File::create_new(&path) {
            Ok(f) => break (path, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => tag += 1,
            Err(e) => return Err(e.into()),
        }
    };
    let wave = render_wav(false);
    let mut index = b"wav\0sound\0example\0".to_vec();
    index.extend(crc32fast::hash(&wave).to_le_bytes());
    index.extend(0u16.to_le_bytes());
    index.extend(0x7fffu16.to_le_bytes());
    index.extend(0u32.to_le_bytes());
    index.extend((wave.len() as u32).to_le_bytes());
    index.extend([255, 255, 0, 0, 0]);
    let mut vpk = vec![];
    for v in [0x55aa1234, 1, index.len() as u32] {
        vpk.extend(v.to_le_bytes());
    }
    vpk.extend(index);
    vpk.extend(wave);
    std::io::Write::write_all(&mut file, &vpk)?;
    drop(file);
    let mut assets = Assets::default();
    assets.mount_vpk(&path)?;
    Ok((assets, path))
}

#[test]
fn ambient_from_virtual_archive_decodes_into_music_bus() -> Result<()> {
    use std::fs;
    let (assets, path) = virtual_archive()?;
    let entities = carve_bsp::Entities::parse(
        br#"{"classname" "ambient_generic" "message" "example.wav" "spawnflags" "33"}"#.to_vec(),
    )?;
    let control = Arc::new(Control::new(Volume::default()));
    let (tx, mut rx) = rtrb::RingBuffer::new(2);
    let tx = Arc::new(std::sync::Mutex::new(tx));
    let shared = control.clone();
    let (_sender, events) = mpsc::sync_channel(4);
    let worker =
        thread::spawn(move || music::run(assets, music::tracks(&entities), events, tx, shared, 0));
    let mut audible = 0;
    for _ in 0..110 {
        let limit = Instant::now() + std::time::Duration::from_secs(2);
        let (scene, chunk) = loop {
            if let Ok(block) = rx.pop() {
                break block;
            }
            anyhow::ensure!(Instant::now() < limit, "music decoder timed out");
            thread::yield_now();
        };
        assert_eq!(scene, 0);
        audible += chunk.iter().filter(|v| v.abs() > 0.001).count();
    }
    control.stop.store(true, Ordering::Release);
    drop(rx);
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("music worker failed"))?;
    assert!(audible > 10000);
    fs::remove_file(path)?;
    Ok(())
}

#[test]
fn movement_and_mix_no_steady_allocations() {
    let (mut output, mut mix, _) =
        Audio::channel(TickRate::Hundred, Volume::default(), Contacts::default());
    let mut buf = [0.; 512];
    let mut step = Step::default();
    step.movement.jumped = true;
    let v = View::default();
    output.step(0, v, v, step, None);
    mix.render(&mut buf);
    let counts = allocation_counter::measure(|| {
        for tick in 1..=128 {
            output.step(tick, v, v, step, None);
            output.step(tick, v, v, step, None);
            mix.render(&mut buf);
        }
    });
    assert_eq!(counts.count_total, 0);
    println!(
        "movement_and_mix ticks=128 replay_calls=128 allocations={}",
        counts.count_total
    );
}

#[test]
fn commit_retargets_soundscape_without_reopening_the_device() -> Result<()> {
    let empty = || Soundscape {
        contacts: Contacts::default(),
        tracks: Vec::new(),
        assets: None,
    };
    let mut audio = Audio::with_sink(empty(), TickRate::Source, Volume::default(), true)
        .context("null device supervisor")?;
    let limit = Instant::now() + std::time::Duration::from_secs(2);
    while audio.device_opens() == 0 && Instant::now() < limit {
        thread::yield_now();
    }
    assert_eq!(audio.device_opens(), 1);
    let worker = audio.worker.as_ref().unwrap().id();
    audio.bind(77, 1);
    for epoch in 2..=151 {
        audio.retarget(empty(), TickRate::Hundred);
        audio.bind(77, epoch);
        assert_eq!(audio.history.session, 77);
        assert_eq!(audio.history.world_gen, epoch);
        assert_eq!(audio.worker.as_ref().unwrap().id(), worker);
    }
    assert_eq!(audio.device_opens(), 1);
    println!(
        "soundscape_switches=150 device_opens={}",
        audio.device_opens()
    );
    Ok(())
}

#[test]
fn transfer_silences_queued_old_map_music() -> Result<()> {
    let (mut audio, mut mixer, tx) =
        Audio::channel(TickRate::Source, Volume::default(), Contacts::default());
    tx.lock()
        .unwrap()
        .push((0, [0.7; BLOCK]))
        .map_err(|_| anyhow::anyhow!("old track"))?;
    let mut frames = [0.; 128];
    mixer.render(&mut frames);
    assert!(frames.iter().all(|&v| v > 0.));
    audio.retarget(
        Soundscape {
            contacts: Contacts::default(),
            assets: None,
            tracks: Vec::new(),
        },
        TickRate::Hundred,
    );
    tx.lock()
        .unwrap()
        .push((0, [0.9; BLOCK]))
        .map_err(|_| anyhow::anyhow!("stale track"))?;
    mixer.render(&mut frames);
    assert_eq!(frames, [0.; 128]);
    tx.lock()
        .unwrap()
        .push((1, [-0.7; BLOCK]))
        .map_err(|_| anyhow::anyhow!("new track"))?;
    mixer.render(&mut frames);
    assert!(frames.iter().all(|&v| v < 0.));
    Ok(())
}

#[test]
fn silent_ramp_on_prediction_focus_and_peer_lanes() {
    for rate in TickRate::ALL {
        let levels = Volume {
            peers: 80,
            ..Default::default()
        };
        assert_eq!(levels.wind, 0);
        let (mut output, mut mix, _) = Audio::channel(rate, levels, Contacts::default());
        let mut v = View::default();
        v.player.velocity.x = 920.;
        let mut step = Step::default();
        step.movement.ramp_touch = true;
        let mut peers = [None; VISIBLE_PEERS];
        let mut frames = [0.; BLOCK];
        for tick in 1u32..=240 {
            let old = v;
            v.player.position.x += 8.;
            // Even horizontal travel or a single support probe on a seam
            // must never turn a surf contact into a walking cadence.
            v.player.ground = tick.is_multiple_of(rate.ticks(0.31)).then_some(0);
            let pose = Avatar {
                position: v.player.position + Vec3::Y,
                grounded: v.player.grounded(),
                ..Default::default()
            };
            peers[0] = Some(pose);
            output.step(tick, old, v, step, Some(peers));
            output.focused(
                tick,
                Avatar {
                    position: pose.position - Vec3::X,
                    ..pose
                },
                920.,
            );
            output.focused(tick, pose, 920.);
            mix.render(&mut frames);
            assert_eq!(frames, [0.; BLOCK]);
        }
        v.player.ground = Some(0);
        let start = movement::ticks(rate, 90);
        for i in 1..=start {
            output.step(240 + i, v, v, Step::default(), None);
            mix.render(&mut frames);
            assert_eq!(frames.iter().any(|s| *s != 0.), i == start);
        }
    }
}

#[test]
#[ignore = "read-only installed sound packs"]
fn installed_cues_and_fallback_per_slot() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var_os("CARVE_GAME").context("CARVE_GAME")?);
    let mut files = Assets::default();
    files.mount_references(&root, effects::FILES.iter().map(|v| v.1))?;
    files.mount_vpk(&root.join("hl2/hl2_sound_misc_dir.vpk"))?;
    let (mut a, mut mix, _) =
        Audio::channel(TickRate::Hundred, Volume::default(), Contacts::default());
    mix.effects = effects::Bank::prepare(Some(files.installed()));
    let mut frames = [0.; BLOCK];
    let mut samples = 0;
    for (i, &(s, path)) in effects::FILES.iter().enumerate() {
        let slot = mix.effects.installed(s).context(path)?;
        let n = mix.effects.pcm(slot).len() as u32;
        assert!((1..=RATE * 42 / 100).contains(&n));
        samples += n;
        a.local(i as u32, 0, s, 1.);
        let mut peak = 0.0_f32;
        for _ in 0..(n as usize).div_ceil(BLOCK / 2) {
            mix.render(&mut frames);
            for &v in &frames {
                assert!(v.is_finite());
                peak = peak.max(v.abs());
            }
        }
        assert!(peak > 0.0001, "{path}");
    }
    assert!(mix.effects.installed(Sound::Teleport).is_none());
    assert!(mix.effects.slot(Sound::Teleport, 0).is_some());
    let fallback = effects::Bank::prepare(Some(Default::default()));
    assert!(fallback.installed(Sound::Hop).is_none());
    let hop = fallback.slot(Sound::Hop, 0).context("fallback")?;
    assert!(fallback.pcm(hop).iter().any(|v| *v != 0));
    super::qualification::movement_pcm(&mix.effects, true);
    println!(
        "installed effects={} mono_frames={samples}",
        effects::FILES.len()
    );
    Ok(())
}
