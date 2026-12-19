//! The decoder owns the map soundscape. Only listener poses, typed inputs
//! and a small bounded FIFO of mixed stereo blocks cross thread boundaries.
mod playlist;
use super::driver::Song;
use super::mixer::{BLOCK, Control, Music};
use carve_assets::Assets;
use carve_bsp::{Entities, Entity, Output};
use carve_sim::{
    Vec3,
    game::{MapSound, SoundAction},
};
pub(super) use playlist::Playlist;
use std::{
    sync::{Arc, atomic::Ordering, mpsc::Receiver},
    thread,
    time::{Duration, Instant},
};

const EVERYWHERE: u32 = 1;
const SILENT: u32 = 16;
const ONCE: u32 = 32;
const MAX_EMITTERS: usize = 128;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const VOICES: usize = 8;

pub(super) struct Listener {
    pub at: Vec3,
    pub sounds: [Option<MapSound>; 8],
}

pub(super) struct Track {
    pub path: String,
    id: u16,
    gain: f32,
    area: Option<(Vec3, f32)>,
    repeat: bool,
    playing: bool,
    soundscape: bool,
    startup: Vec<(Duration, SoundAction)>,
}

fn global(e: Entity<'_>) -> bool {
    e.flags() & (EVERYWHERE | SILENT) == EVERYWHERE
}

fn track(e: Entity<'_>) -> Option<Track> {
    let path = carve_assets::soundscape::wave_path(e.string("message"))?;
    let repeat = e.flags() & ONCE == 0;
    let area = (e.flags() & EVERYWHERE == 0)
        .then(|| (e.origin(), e.number("radius", 1250.).clamp(1., 65536.)));
    Some(Track {
        id: u16::try_from(e.id).ok()?,
        path,
        area,
        repeat,
        soundscape: false,
        gain: (e.number("health", 10.) / 10.).clamp(0., 1.),
        playing: global(e) || (area.is_some() && repeat && e.flags() & SILENT == 0),
        startup: Vec::new(),
    })
}

/// The only sounds allowed to autoplay across the entire map.
pub(super) fn tracks(entities: &Entities) -> Vec<Track> {
    entities
        .iter()
        .filter(|e| e.class() == "ambient_generic" && global(*e))
        .filter_map(track)
        .take(24)
        .collect()
}

pub(super) fn sources(entities: &Entities) -> Vec<Track> {
    let mut all = tracks(entities);
    let room = MAX_EMITTERS - all.len();
    all.extend(
        entities
            .iter()
            .filter(|e| e.class() == "ambient_generic" && !global(*e))
            .filter_map(track)
            .take(room),
    );
    // Map startup happens once per soundscape, independent of player
    // restarts. Accept only ambient operations here, never server commands.
    let startup = entities
        .iter()
        .filter(|e| e.class() == "logic_auto" && !e.disabled())
        .flat_map(|e| e.pairs())
        .filter(|(k, _)| k.eq_ignore_ascii_case("OnMapSpawn"))
        .filter_map(|(_, v)| Output::parse(v))
        .filter(|raw| raw.fires != 0 && !raw.target.is_empty())
        .filter_map(|raw| Some((raw, SoundAction::parse(raw.input)?)))
        .take(256);
    for (raw, op) in startup {
        for t in &mut all {
            if t.startup.len() < 32
                && entities
                    .get(u32::from(t.id))
                    .is_some_and(|e| e.string("targetname").eq_ignore_ascii_case(raw.target))
            {
                t.startup.push((Duration::from_secs_f32(raw.delay), op));
            }
        }
    }
    for t in &mut all {
        t.startup.sort_by_key(|(when, _)| *when);
    }
    all
}

impl Track {
    fn volume(&self, at: Option<Vec3>) -> f32 {
        match self.area {
            None => self.gain,
            Some((origin, radius)) => {
                self.gain * at.map_or(0., |p| (1. - origin.distance(p) / radius).clamp(0., 1.))
            }
        }
    }
}

struct Stream {
    track: Track,
    bytes: usize,
    song: Option<Song>,
    started: bool,
}
impl Stream {
    fn set(&mut self, op: SoundAction) {
        self.track.playing = match op {
            SoundAction::Play => true,
            SoundAction::Stop => false,
            SoundAction::Toggle => !self.track.playing,
        };
        self.song = None;
        self.started = false;
    }

    fn mix(&mut self, assets: &mut Assets, gain: f32, block: &mut [f32; BLOCK]) -> bool {
        if self.song.is_none() {
            // A missing archive entry is silent, and never retried per block.
            self.song = assets
                .get(&self.track.path)
                .ok()
                .flatten()
                .and_then(Song::new);
            self.started = false;
        }
        let Some(song) = &mut self.song else {
            self.track.playing = false;
            return false;
        };
        let mut part = [0.; BLOCK];
        // The end of a loop can be anywhere in a device block. Fill the
        // tail from the beginning without inserting a block of silence.
        let mut filled = 0;
        while filled < BLOCK {
            let frames = song.read(&mut part[filled..]);
            if frames != 0 {
                self.started = true;
                filled += 2 * frames;
            } else if self.started && self.track.repeat && song.rewind() {
                self.started = false;
            } else {
                self.set(SoundAction::Stop);
                break;
            }
        }
        if filled == 0 {
            return false;
        }
        for (s, x) in block.iter_mut().zip(part) {
            if x.is_finite() {
                *s += x.clamp(-1., 1.) * gain;
            }
        }
        true
    }
}

struct Room {
    assets: Assets,
    sources: Vec<Stream>,
    at: Option<Vec3>,
    soundscape: Option<u16>,
}
impl Room {
    fn new(assets: Assets, tracks: Vec<Track>) -> Self {
        let sources = tracks
            .into_iter()
            .filter_map(|track| {
                let bytes = assets.byte_len(&track.path)?;
                (1..=16_777_216).contains(&bytes).then_some(Stream {
                    track,
                    bytes,
                    song: None,
                    started: false,
                })
            })
            .collect();
        Self {
            assets,
            sources,
            at: None,
            soundscape: None,
        }
    }

    fn listen(&mut self, frame: Listener) {
        self.at = frame.at.is_finite().then_some(frame.at);
        // Overlapping copies of the same ambient bed must not stack.
        // Prefer the nearest audible room, then a map-wide fallback.
        // Keep the last active soundscape playing after leaving every radius
        // until another soundscape takes over (Source Engine persistence).
        if let Some(next) = self.at.and_then(|at| {
            self.sources
                .iter()
                .filter(|s| s.track.soundscape && s.track.playing)
                .filter_map(|s| {
                    let d = if let Some((origin, radius)) = s.track.area {
                        let d = at.distance_squared(origin);
                        if d >= radius * radius {
                            return None;
                        }
                        d
                    } else {
                        f32::INFINITY
                    };
                    Some((s.track.id, d))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(id, _)| id)
        }) {
            self.soundscape = Some(next);
        }
        for cue in frame.sounds.into_iter().flatten() {
            if let Some(s) = self.sources.iter_mut().find(|s| s.track.id == cue.entity) {
                s.set(cue.action);
                if !s.track.repeat && s.track.volume(self.at) == 0. {
                    s.set(SoundAction::Stop);
                }
            }
        }
    }
    fn next(&mut self, elapsed: Duration) -> Option<[f32; BLOCK]> {
        let mut block = [0.; BLOCK];
        // Release distant streams before opening any new decoders, even
        // when a teleport changes all eight active rooms at once.
        let mut chosen = [(0, 0.); VOICES];
        let mut voices = 0;
        let mut bytes = 0;
        for (i, s) in self.sources.iter_mut().enumerate() {
            while let Some(&(when, op)) = s.track.startup.first()
                && when <= elapsed
            {
                s.track.startup.remove(0);
                s.set(op);
            }
            if !s.track.playing {
                continue;
            }
            let gain = if s.track.soundscape {
                if Some(s.track.id) == self.soundscape {
                    s.track.gain
                } else {
                    0.
                }
            } else {
                s.track.volume(self.at)
            };
            if gain == 0. || voices == VOICES || bytes + s.bytes > MAX_BYTES {
                // Inactive rooms never retain decoders. One-shot events
                // outside earshot must not start later on entering the room.
                s.song = None;
                if !s.track.repeat && self.at.is_some() {
                    s.track.playing = false;
                }
                continue;
            }
            chosen[voices] = (i, gain);
            bytes += s.bytes;
            voices += 1;
        }
        let mut mixed = false;
        for &(i, gain) in &chosen[..voices] {
            mixed |= self.sources[i].mix(&mut self.assets, gain, &mut block);
        }
        mixed.then_some(block)
    }
}

// Only decoders share the producer. A replacement waits for the previous
// scene to drop it. The device owns the independent, wait-free consumer.
pub(super) type Feed = Arc<std::sync::Mutex<rtrb::Producer<Music>>>;
pub(super) fn run(
    mut assets: Assets,
    playlist: Playlist,
    listener: Receiver<Listener>,
    output: Feed,
    control: Arc<Control>,
    scene: u32,
) {
    let tracks = playlist.resolve(&mut assets);
    let mut room = Room::new(assets, tracks);
    if room.sources.is_empty() {
        return;
    }
    let Ok(mut output) = output.lock() else {
        return;
    };
    let start = Instant::now();
    let playing =
        || !control.stop.load(Ordering::Acquire) && control.scene.load(Ordering::Acquire) == scene;
    while playing() {
        for msg in listener.try_iter().take(64) {
            room.listen(msg);
        }
        if control.music_gain() == 0. {
            thread::park_timeout(Duration::from_millis(8));
            continue;
        }
        let Some(chunk) = room.next(start.elapsed()) else {
            thread::park_timeout(Duration::from_millis(8));
            continue;
        };
        while playing() && control.music_gain() > 0. {
            if output.is_abandoned() {
                return;
            }
            if output.push((scene, chunk)).is_ok() {
                break;
            }
            thread::park_timeout(Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{Audio, Contacts, Volume};
    use anyhow::{Context, Result};
    use carve_net::View;
    use carve_sim::{TickRate, game::Step};

    fn hear(at: Vec3, input: Option<MapSound>) -> Listener {
        let mut sounds = [None; 8];
        sounds[0] = input;
        Listener { at, sounds }
    }

    #[test]
    fn spatial_audio_delivery_obeys_radius_hammer_controls_and_rollback() -> Result<()> {
        let (assets, path) = super::super::tests::virtual_archive()?;
        let e = Entities::parse(br#"
        {"classname" "worldspawn"}
        {"classname" "ambient_generic" "origin" "20 10 5" "radius" "120" "spawnflags" "48" "message" "example.wav" "health" "8"}
        "#.to_vec())?;
        let origin = Vec3::new(20., 10., 5.);
        let at = |d| origin + Vec3::X * d;
        let cue = |action| Some(MapSound { entity: 1, action });
        let mut room = Room::new(assets, sources(&e));
        room.listen(hear(origin, None));
        assert!(room.next(Duration::ZERO).is_none());
        let (mut output, _, _) =
            Audio::channel(TickRate::Hundred, Volume::default(), Contacts::default());
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        output.listener = Some(tx);
        let mut v = View::default();
        v.player.position = origin;
        let mut step = Step::default();
        step.sounds[0] = cue(SoundAction::Play);
        let counts = allocation_counter::measure(|| {
            for _ in 0..4 {
                output.step(110, v, v, step, None);
            }
        });
        assert_eq!(counts.count_total, 0);
        let mut n = 0;
        for delivery in rx.try_iter() {
            n += delivery.sounds.iter().flatten().count();
            room.listen(delivery);
        }
        assert_eq!(n, 1);
        let measure = |room: &mut Room| -> Result<f32> {
            let mut energy = 0.;
            for _ in 0..22 {
                let samples = room.next(Duration::ZERO).context("no decoded signal")?;
                energy += samples.into_iter().map(f32::abs).sum::<f32>();
            }
            Ok(energy)
        };
        let full = measure(&mut room)?;
        assert!(full > 1.);
        room.listen(hear(origin, cue(SoundAction::Toggle)));
        assert!(room.next(Duration::ZERO).is_none());
        room.listen(hear(at(60.), cue(SoundAction::Toggle)));
        assert_eq!(measure(&mut room)?, full * 0.5);
        room.listen(hear(origin, cue(SoundAction::Stop)));
        assert!(room.next(Duration::ZERO).is_none());
        for distance in [120., 121., 2000.] {
            room.listen(hear(at(distance), cue(SoundAction::Play)));
            assert!(room.next(Duration::ZERO).is_none());
            room.listen(hear(origin, None));
            assert!(room.next(Duration::ZERO).is_none());
        }
        drop(room);
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn startup_never_leaks_local_tracks_into_the_global_playlist() -> Result<()> {
        let (assets, path) = super::super::tests::virtual_archive()?;
        let entities=Entities::parse(br#"
            {"classname" "worldspawn"}
            {"classname" "logic_auto" "OnMapSpawn" "room,StopSound,,0,-1" "OnMapSpawn" "room,PlaySound,,0.5,-1"}
            {"classname" "ambient_generic" "targetname" "room" "origin" "0 0 0" "radius" "350" "message" "example.wav"}
        "#.to_vec())?;
        assert!(tracks(&entities).is_empty());
        let mut room = Room::new(assets, sources(&entities));
        room.listen(hear(Vec3::ZERO, None));
        assert!(room.next(Duration::from_millis(499)).is_none());
        assert!(room.next(Duration::from_millis(500)).is_some());
        room.listen(hear(Vec3::X * 400., None));
        assert!(room.next(Duration::from_millis(501)).is_none());
        drop(room);
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    #[ignore = "read-only map archive"]
    fn monster_map_waves_obey_room_and_trigger_boundaries() -> Result<()> {
        let path = std::path::PathBuf::from(
            std::env::var_os("CARVE_DIAGNOSTIC_MAPS").context("CARVE_DIAGNOSTIC_MAPS")?,
        )
        .join("bhop_monster_jam.bsp");
        let entities = carve_bsp::Bsp::open(&path)?.entities()?;
        let mut assets = Assets::default();
        assets.mount_bsp(&path)?;
        assert!(tracks(&entities).is_empty());
        let all = sources(&entities);
        let mut checks = 0;
        for s in all
            .into_iter()
            .filter(|s| s.path.starts_with("sound/monsterjam/"))
        {
            let (origin, radius) = s.area.context("room sound")?;
            let name = &s.path;
            let cue = MapSound {
                entity: s.id,
                action: SoundAction::Play,
            };
            println!("room cue #{id} {name} radius={radius}", id = s.id);
            let mut room = Room::new(assets.fork(), vec![s]);
            room.listen(hear(origin + Vec3::X * (radius + 1.), Some(cue)));
            assert!(room.next(Duration::from_secs(60)).is_none());
            room.listen(hear(origin, Some(cue)));
            let peak = (0..200)
                .filter_map(|_| room.next(Duration::from_secs(60)))
                .flatten()
                .map(f32::abs)
                .fold(0., f32::max);
            assert!(peak > 0.0001 && peak <= 1.);
            room.listen(hear(origin + Vec3::X * (radius + 1.), None));
            assert!(room.next(Duration::from_secs(60)).is_none());
            checks += 1;
        }
        println!("room emitters={checks} autoplay=0");
        assert_eq!(checks, 22);
        Ok(())
    }
}
