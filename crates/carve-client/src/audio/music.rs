//! Ambient start-on-spawn music from a mounted archive. No loose path reads.
use super::driver::Song;
use super::mixer::{BLOCK, Control, Music};
use carve_assets::Assets;
use carve_bsp::Entities;
use std::{
    sync::{
        Arc,
        atomic::Ordering,
        mpsc::{SyncSender, TrySendError},
    },
    thread,
    time::Duration,
};

pub(super) struct Track {
    pub path: String,
    gain: f32,
    repeat: bool,
}
pub(super) fn tracks(entities: &Entities) -> Vec<Track> {
    // SF_NOT_LOOPING is meaningful for one-shot ambient tracks. Silent
    // entities have no initial playback request.
    entities
        .iter()
        .filter(|e| e.class() == "ambient_generic" && e.int("spawnflags", 0) & 16 == 0)
        .filter_map(|e| {
            let raw = e
                .string("message")
                .trim_start_matches(['*', '#', '@', '^', '>', '<', '~', ')', '(', '!']);
            let path = carve_assets::normalize(raw)?;
            if !path.ends_with(".mp3") && !path.ends_with(".wav") {
                return None;
            }
            let path = if path.starts_with("sound/") {
                path
            } else {
                format!("sound/{path}")
            };
            Some(Track {
                path,
                gain: (e.number("health", 10.) / 10.).clamp(0., 1.),
                repeat: e.int("spawnflags", 0) & 32 == 0,
            })
        })
        .take(24)
        .collect()
}
pub(super) fn run(
    mut assets: Assets,
    tracks: Vec<Track>,
    output: SyncSender<Music>,
    control: Arc<Control>,
    scene: u32,
) {
    let playing =
        || !control.stop.load(Ordering::Acquire) && control.scene.load(Ordering::Acquire) == scene;
    for track in tracks {
        if !playing() {
            return;
        }
        if !matches!(assets.byte_len(&track.path), Some(1..=16_777_216)) {
            continue;
        }
        let Ok(Some(bytes)) = assets.get(&track.path) else {
            continue;
        };
        let Some(mut decoder) = Song::new(&bytes) else {
            continue;
        };
        let mut started = false;
        loop {
            if !playing() {
                return;
            }
            let mut chunk = [0.; BLOCK];
            let frames = decoder.read(&mut chunk);
            if frames == 0 {
                if !started || !track.repeat || !decoder.rewind() {
                    break;
                }
                started = false;
                continue;
            }
            started = true;
            for x in &mut chunk {
                *x = if x.is_finite() {
                    x.clamp(-1., 1.) * track.gain
                } else {
                    0.
                };
            }
            while playing() {
                match output.try_send((scene, chunk)) {
                    Ok(()) => break,
                    Err(TrySendError::Disconnected(_)) => return,
                    Err(TrySendError::Full(_)) => thread::park_timeout(Duration::from_millis(8)),
                }
            }
        }
    }
}
