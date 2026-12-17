//! Predict movement at the command tick and play timer cues at their
//! authoritative tick. Event lanes never depend on arrival or replay order.
mod device;
#[cfg_attr(all(windows, target_env = "gnu"), path = "windows_gnu.rs")]
mod driver;
mod effects;
mod mixer;
mod music;
#[cfg(test)]
mod tests;

use crate::{
    scene::{Contacts, Scene, Semantic},
    volume::{Channel, Volume},
};
use carve_assets::Assets;
use carve_net::{Avatar, VISIBLE_PEERS, View};
use carve_sim::{
    TickRate, Vec3, Weapon,
    game::{Map, Step, TimerTone},
};
use mixer::{Control, Cue, Mixer, Sound};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc::{self, SyncSender},
};
use std::thread;

const HISTORY: usize = 512;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    session: u64,
    world_gen: u32,
    tick: u32,
    event_seq: u8,
}
struct History {
    session: u64,
    world_gen: u32,
    latest: Option<u32>,
    // Every bit represents one deterministic event sequence at this tick.
    lanes: Box<[(u32, u64); HISTORY]>,
}
impl History {
    fn new(session: u64, world_gen: u32) -> Self {
        Self {
            session,
            world_gen,
            latest: None,
            lanes: Box::new([(0, 0); HISTORY]),
        }
    }
    fn claim(&mut self, key: Key) -> bool {
        if key.session != self.session || key.world_gen != self.world_gen || key.event_seq >= 64 {
            return false;
        }
        if let Some(t) = self.latest
            && key.tick.wrapping_sub(t) as i32 <= 0
        {
            if t.wrapping_sub(key.tick) >= HISTORY as u32 {
                return false;
            }
        } else {
            self.latest = Some(key.tick);
        }
        let slot = &mut self.lanes[key.tick as usize % HISTORY];
        if slot.0 != key.tick {
            *slot = (key.tick, 0);
        }
        let lane = 1u64 << key.event_seq;
        if slot.1 & lane != 0 {
            return false;
        }
        slot.1 |= lane;
        true
    }
}

pub(crate) struct Soundscape {
    contacts: Contacts,
    assets: Option<Assets>,
    tracks: Vec<music::Track>,
}
impl Soundscape {
    pub fn new(scene: &Scene, map: &Map, assets: &Assets, game: Option<&std::path::Path>) -> Self {
        let tracks = music::sources(&map.entities);
        let mut assets = assets.fork();
        if let Some(game) = game {
            let sound = game.join("hl2/hl2_sound_misc_dir.vpk");
            if sound.is_file()
                && let Err(e) = assets.mount_vpk(&sound)
            {
                eprintln!("Base audio archive unavailable ({e})");
            }
        }
        Self {
            contacts: Contacts::new(scene),
            assets: (game.is_some() || !tracks.is_empty()).then_some(assets),
            tracks,
        }
    }
}
pub(crate) fn music_paths(map: &Map) -> Vec<String> {
    music::sources(&map.entities)
        .into_iter()
        .map(|t| t.path)
        .chain(effects::FILES.iter().map(|(_, path)| String::from(*path)))
        .collect()
}

pub(crate) struct Audio {
    history: History,
    contacts: Contacts,
    control: Arc<Control>,
    output: SyncSender<Cue>,
    music: SyncSender<mixer::Music>,
    listener: Option<SyncSender<music::Listener>>,
    worker: Option<thread::Thread>,
    peers: [Option<Avatar>; VISIBLE_PEERS],
    focus: Option<Avatar>,
    rising: bool,
    hear_peers: bool,
    interval: u32,
}
impl Drop for Audio {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Release);
        if let Some(thread) = self.worker.take() {
            thread.unpark();
        }
    }
}
impl Audio {
    fn channel(
        rate: TickRate,
        levels: Volume,
        contacts: Contacts,
    ) -> (Self, Mixer, SyncSender<mixer::Music>) {
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        let history = History::new(SERIAL.fetch_add(1, Ordering::Relaxed), 1);
        let (output, input) = mpsc::sync_channel(mixer::QUEUE);
        let (sink, music) = mpsc::sync_channel(3);
        let control = Arc::new(Control::new(levels));
        let mixer = Mixer::new(input, music, control.clone());
        (
            Self {
                history,
                contacts,
                control,
                output,
                music: sink.clone(),
                listener: None,
                worker: None,
                peers: [None; VISIBLE_PEERS],
                focus: None,
                rising: false,
                hear_peers: levels.peers != 0,
                interval: rate.ticks(0.31).max(1),
            },
            mixer,
            sink,
        )
    }
    pub fn start(scene: Soundscape, rate: TickRate, levels: Volume) -> Option<Self> {
        Self::with_sink(scene, rate, levels, false)
    }
    #[cfg(test)]
    pub(crate) fn counters(&self) -> [u32; 2] {
        [
            self.control.samples.load(Ordering::Acquire),
            self.control.sounding.load(Ordering::Acquire),
        ]
    }
    pub(crate) fn with_sink(
        scene: Soundscape,
        rate: TickRate,
        levels: Volume,
        test_sink: bool,
    ) -> Option<Self> {
        let (mut audio, mut mixer, _) = Self::channel(rate, levels, scene.contacts);
        // Installation assets are fixed for the device lifetime. Map switches
        // replace only the ambient soundscape. Never decode in the callback.
        let installed = scene
            .assets
            .as_ref()
            .filter(|_| levels.archive_cues)
            .map(Assets::installed);
        let shared = audio.control.clone();
        let worker = thread::Builder::new()
            .name("carve-audio".into())
            .spawn(move || {
                if let Some(files) = installed {
                    mixer.effects = effects::Bank::load(files);
                }
                device::run(mixer, shared, test_sink)
            })
            .map_err(|e| eprintln!("Audio disabled ({e})"))
            .ok()?;
        audio.worker = Some(worker.thread().clone());
        audio.play(scene.assets, scene.tracks, 0);
        Some(audio)
    }
    fn play(&mut self, assets: Option<Assets>, tracks: Vec<music::Track>, generation: u32) {
        self.listener = None;
        if !tracks.is_empty()
            && let Some(assets) = assets
        {
            let shared = self.control.clone();
            let tx = self.music.clone();
            let (sender, rx) = mpsc::sync_channel(64);
            self.listener = Some(sender);
            if let Err(e) = thread::Builder::new()
                .name("carve-music".into())
                .spawn(move || music::run(assets, tracks, rx, tx, shared, generation))
            {
                eprintln!("Map music unavailable ({e})");
            }
        }
    }
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn device_thread(&self) -> Option<thread::ThreadId> {
        self.worker.as_ref().map(thread::Thread::id)
    }
    pub fn device_opens(&self) -> u32 {
        self.control.opens.load(Ordering::Acquire)
    }
    pub fn retarget(&mut self, scene: Soundscape, rate: TickRate) {
        let generation = self
            .control
            .scene
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        self.control.speed.store(0, Ordering::Relaxed);
        self.control.reset.fetch_add(1, Ordering::Release);
        self.rising = false;
        self.focus = None;
        self.peers.fill(None);
        self.interval = rate.ticks(0.31).max(1);
        self.contacts = scene.contacts;
        self.play(scene.assets, scene.tracks, generation);
    }
    pub fn bind(&mut self, session: u64, epoch: u32) {
        self.history = History::new(session, epoch);
    }
    pub fn levels(&mut self, v: Volume) {
        self.hear_peers = v.peers != 0;
        self.control.levels(v);
    }
    pub fn command(&self, line: &str) -> bool {
        match line
            .trim()
            .trim_start_matches(['!', '/'])
            .trim_start_matches("sm_")
        {
            "stopsound" => {
                self.control.muted.store(true, Ordering::Release);
                self.control.reset.fetch_add(1, Ordering::Release);
            }
            "music" | "music toggle" => {
                self.control.muted.fetch_xor(true, Ordering::AcqRel);
            }
            "music off" => self.control.muted.store(true, Ordering::Release),
            "music on" => self.control.muted.store(false, Ordering::Release),
            _ => return false,
        }
        true
    }
    fn emit(&mut self, tick: u32, lane: u8, cue: Cue) {
        let key = Key {
            session: self.history.session,
            world_gen: self.history.world_gen,
            tick,
            event_seq: lane,
        };
        if self.history.claim(key) {
            let _ = self.output.try_send(cue);
        }
    }
    fn local(&mut self, tick: u32, lane: u8, sound: Sound, gain: f32) {
        self.emit(
            tick,
            lane,
            Cue {
                sound,
                gain,
                pan: 0.,
                peer: false,
            },
        );
    }
    pub fn timer(&mut self, event: Option<(u32, TimerTone)>) {
        if let Some((tick, tone)) = event {
            let lane = match tone {
                TimerTone::Start => 6,
                TimerTone::Split | TimerTone::SplitFaster | TimerTone::SplitSlower => 7,
                _ => 8,
            };
            self.local(tick, lane, Sound::Timer(tone), 1.);
        }
    }
    pub fn peers(&self) -> bool {
        self.hear_peers
    }
    fn speed(&self, speed: f32) {
        self.control
            .speed
            .store(speed.clamp(0., 10000.) as u32, Ordering::Relaxed);
    }
    pub fn focused(&mut self, tick: u32, avatar: Avatar, speed: f32) {
        self.speed(speed);
        if let Some(old) = self.focus.replace(avatar)
            && old.cut == avatar.cut
        {
            let delta = avatar.position - old.position;
            if delta.z > 1.3 && delta.z < 8. && !self.rising {
                self.local(tick, 0, Sound::Jump, 0.65);
            } else if avatar.grounded
                && old.grounded
                && speed > 80.
                && delta.z.abs() < 0.5
                && tick.is_multiple_of(self.interval)
            {
                self.local(
                    tick,
                    2,
                    Sound::Step(self.contacts.at(avatar.position)),
                    0.85,
                );
            }
            if delta.length_squared() > 0. {
                self.rising = delta.z > 0.5;
            }
        }
    }
    fn listen(&mut self, tick: u32, at: Vec3, mut sounds: [Option<carve_sim::game::MapSound>; 8]) {
        let Some(tx) = &self.listener else {
            return;
        };
        // Event lanes 16..47 belong to peers. Reserve 48..55 for outputs
        // in stable Hammer order, including repeated rollback calls.

        for (i, s) in sounds.iter_mut().enumerate() {
            if s.is_some()
                && !self.history.claim(Key {
                    session: self.history.session,
                    world_gen: self.history.world_gen,
                    tick,
                    event_seq: 48 + i as u8,
                })
            {
                *s = None;
            }
        }
        let _ = tx.try_send(music::Listener { at, sounds });
    }
    pub fn step(
        &mut self,
        tick: u32,
        previous: View,
        current: View,
        result: Step,
        peers: Option<[Option<Avatar>; VISIBLE_PEERS]>,
    ) {
        self.timer(current.timer_tone);
        if let Some(w) = current.hud.watching
            && let Some(bot) = current.ghosts[usize::from(!w.world)]
        {
            if previous.focus != current.focus || previous.view_epoch != current.view_epoch {
                self.focus = None;
                self.rising = false;
            }
            self.listen(tick, bot.position, [None; 8]);
            self.focused(current.tick, bot, w.speed as f32 / 100.);
            return;
        }
        self.focus = None;
        let p = current.player;
        self.listen(tick, p.position, result.sounds);
        self.speed(p.speed());
        if result.teleported || result.block_reset {
            self.local(tick, 3, Sound::Teleport, 1.);
        }
        if (previous.player.water_level == 0) != (p.water_level == 0) {
            self.local(tick, 4, Sound::Water, 0.85);
        }
        if result.impulse_gain > 16. {
            self.local(tick, 5, Sound::Boost, 0.95);
        }
        let m = result.movement;
        if m.jumped {
            self.local(tick, 0, Sound::Jump, 0.9);
        }
        if m.landed && !m.ramp_touch {
            self.local(
                tick,
                1,
                Sound::Land,
                (previous.player.velocity.z.abs() / 510.).clamp(0.35, 1.),
            );
        }
        if p.grounded()
            && !m.ramp_touch
            && p.speed() > 70.
            && !m.landed
            && tick.is_multiple_of(self.interval)
        {
            let material = if p.water_level != 0 {
                Semantic::Water
            } else {
                self.contacts.at(p.position)
            };
            self.local(
                tick,
                2,
                Sound::Step(material),
                (p.speed() / 260.).clamp(0.35, 1.),
            );
        }
        if m.attack != Weapon::Empty {
            self.local(tick, 9, Sound::Fire(m.attack), 0.72);
        }
        if result.glass_broken {
            self.local(tick, 10, Sound::Glass, 0.65);
        }
        if let Some(poses) = peers
            && self.hear_peers
        {
            let (s, c) = libm::sincosf(p.yaw.to_radians());
            let right = Vec3::new(s, -c, 0.);
            for (i, avatar) in poses.iter().enumerate() {
                if let (Some(a), Some(b)) = (*avatar, self.peers[i])
                    && a.cut == b.cut
                {
                    let delta = a.position - b.position;
                    let to = a.position - p.position;
                    let gain = (1. - to.length() / 850.).clamp(0., 1.);
                    if a.grounded
                        && b.grounded
                        && gain > 0.
                        && delta.length_squared() > 0.05
                        && delta.z.abs() < 0.45
                        && tick.wrapping_add(i as u32).is_multiple_of(self.interval)
                    {
                        self.emit(
                            tick,
                            16 + i as u8,
                            Cue {
                                sound: Sound::Step(self.contacts.at(a.position)),
                                gain,
                                pan: to.normalize_or_zero().dot(right),
                                peer: true,
                            },
                        );
                    }
                }
            }
            self.peers = poses;
        }
    }
}
