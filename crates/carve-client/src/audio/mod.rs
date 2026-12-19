//! Predict movement at the command tick and play timer cues at their
//! authoritative tick. Event lanes never depend on arrival or replay order.
mod device;
#[cfg_attr(all(windows, target_env = "gnu"), path = "windows_gnu.rs")]
mod driver;
mod effects;
mod mixer;
mod movement;
mod music;
#[cfg(test)]
mod qualification;
#[cfg(test)]
mod tests;

use crate::{
    scene::{Contacts, Scene, Semantic},
    volume::{Channel, Volume},
};
use carve_assets::Assets;
use carve_net::TimerTone;
use carve_net::{Avatar, VISIBLE_PEERS, View};
use carve_sim::{
    TickRate, Vec3, Weapon,
    game::{Map, Step},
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
    game: Option<std::path::PathBuf>,
    tracks: music::Playlist,
}
impl Soundscape {
    pub fn new(
        scene: &Scene,
        arena: &carve_server::Arena,
        assets: &Assets,
        game: Option<&std::path::Path>,
    ) -> Self {
        let tracks = music::Playlist::new(&arena.map.entities, &arena.name, game);
        // Defer appending hl2_sound_misc_dir.vpk until after cstrike references
        // are mounted on each worker so CS:S waves always override HL2 waves on
        // both raw and cooked loads.
        Self {
            contacts: Contacts::new(scene),
            assets: (game.is_some() || !tracks.is_empty()).then(|| assets.fork()),
            game: game.map(std::path::Path::to_owned),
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
    output: rtrb::Producer<mixer::Queued>,
    music: music::Feed,
    listener: Option<SyncSender<music::Listener>>,
    worker: Option<thread::Thread>,
    peers: [movement::Footing; VISIBLE_PEERS],
    focus: movement::Footing,
    levels: Volume,
    movement: movement::Movement,
    last_motion: Option<u32>,
    pending_portal: Option<u32>,
    last_rewind: Option<u32>,
    last_preview: Option<(Channel, std::time::Instant)>,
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
    fn routing(
        rate: TickRate,
        levels: Volume,
        contacts: Contacts,
    ) -> (
        Self,
        rtrb::Consumer<mixer::Queued>,
        rtrb::Consumer<mixer::Music>,
    ) {
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        let history = History::new(SERIAL.fetch_add(1, Ordering::Relaxed), 1);
        let (output, input) = rtrb::RingBuffer::new(mixer::QUEUE);
        let (tx, music) = rtrb::RingBuffer::new(3);
        let control = Arc::new(Control::new(levels));
        (
            Self {
                history,
                contacts,
                control,
                output,
                levels,
                music: Arc::new(std::sync::Mutex::new(tx)),
                listener: None,
                worker: None,
                peers: [Default::default(); VISIBLE_PEERS],
                focus: Default::default(),
                movement: movement::Movement::new(rate),
                last_motion: None,
                pending_portal: None,
                last_rewind: None,
                last_preview: None,
            },
            input,
            music,
        )
    }
    #[cfg(test)]
    fn channel(rate: TickRate, levels: Volume, contacts: Contacts) -> (Self, Mixer, music::Feed) {
        let (a, input, music) = Self::routing(rate, levels, contacts);
        let tx = a.music.clone();
        let mixer = Mixer::new(
            input,
            music,
            a.control.clone(),
            effects::Bank::prepare(None),
        );
        (a, mixer, tx)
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
        let (mut audio, input, music) = Self::routing(rate, levels, scene.contacts);
        // Installation assets are fixed for the device lifetime. Map switches
        // replace only the ambient soundscape. Never decode in the callback.
        let installed = scene
            .assets
            .as_ref()
            .filter(|_| levels.archive_cues)
            .map(|a| {
                let mut files = a.installed();
                if let Some(game) = scene.game.as_deref() {
                    let _ = files.mount_references(game, effects::FILES.iter().map(|v| v.1));
                    let sound = game.join("hl2/hl2_sound_misc_dir.vpk");
                    if sound.is_file()
                        && let Err(e) = files.mount_vpk(&sound)
                    {
                        eprintln!("Base audio archive unavailable ({e})");
                    }
                }
                files
            });
        let shared = audio.control.clone();
        let worker = thread::Builder::new()
            .name("carve-audio".into())
            .spawn(move || {
                let effects = effects::Bank::prepare(installed);
                let mixer = Mixer::new(input, music, shared.clone(), effects);
                device::run(mixer, shared, test_sink)
            })
            .map_err(|e| eprintln!("Audio disabled ({e})"))
            .ok()?;
        audio.worker = Some(worker.thread().clone());
        audio.play(scene.assets, scene.tracks, 0);
        Some(audio)
    }
    fn play(&mut self, assets: Option<Assets>, tracks: music::Playlist, generation: u32) {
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
        self.movement = movement::Movement::new(rate);
        self.focus = Default::default();
        self.peers.fill(Default::default());
        self.last_motion = None;
        self.pending_portal = None;
        self.last_rewind = None;
        self.contacts = scene.contacts;
        self.play(scene.assets, scene.tracks, generation);
    }
    pub fn bind(&mut self, session: u64, epoch: u32) {
        self.history = History::new(session, epoch);
        self.last_motion = None;
        self.last_rewind = None;
        self.cut();
    }
    fn cut(&mut self) {
        self.pending_portal = None;
        self.movement = movement::Movement::new(self.movement.rate);
        self.control.cut.fetch_add(1, Ordering::Release);
        self.focus = Default::default();
        self.peers.fill(Default::default());
    }
    pub fn levels(&mut self, v: Volume) {
        self.levels = v;
        self.control.levels(v);
    }

    pub fn preview(&mut self, channel: Channel, now: std::time::Instant) {
        let sound = match channel {
            Channel::Movement => Sound::Hop,
            Channel::Timer => Sound::Timer(TimerTone::Split),
            Channel::Weapons => Sound::Fire(Weapon::Usp),
            Channel::Ui => Sound::Save,
            _ => return,
        };
        if Channel::Master.muted(self.levels)
            || self.levels.master == 0
            || channel.muted(self.levels)
            || channel.percent(self.levels) == 0
            || self.last_preview.is_some_and(|(c, then)| {
                c == channel
                    && now.saturating_duration_since(then) < std::time::Duration::from_millis(180)
            })
        {
            return;
        }
        self.last_preview = Some((channel, now));
        let _ = self.output.push(self.control.stamp(Cue {
            sound,
            gain: 0.38,
            pan: 0.,
            peer: false,
        }));
    }
    pub fn for_settings(levels: Volume) -> Option<Self> {
        Self::start(
            Soundscape {
                contacts: Contacts::default(),
                assets: None,
                game: None,
                tracks: Default::default(),
            },
            TickRate::Hundred,
            levels,
        )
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
            let _ = self.output.push(self.control.stamp(cue));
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
        self.levels.peers > 0 && !Channel::Peers.muted(self.levels)
    }
    fn speed(&self, speed: f32) {
        self.control
            .speed
            .store(speed.clamp(0., 10000.) as u32, Ordering::Relaxed);
    }
    pub fn focused(&mut self, tick: u32, avatar: Avatar, speed: f32) {
        self.speed(speed);
        if let Some(impact) = self.focus.observe(
            tick,
            avatar,
            self.movement.rate,
            self.levels.movement_preset,
        ) {
            let (lane, sound, gain) =
                impact.cue(|| self.contacts.at(avatar.position), self.step_gain(speed));
            if sound != Sound::Step(Semantic::Ramp) {
                self.local(tick, lane, sound, gain);
            }
        }
    }
    fn step_gain(&self, speed: f32) -> f32 {
        let trim = self.levels.footsteps.map_or(1., |v| f32::from(v) / 46.);
        trim * (speed / 260.).clamp(0.35, 1.)
            * if self.levels.movement_preset == crate::volume::MovementPreset::Classic {
                1.
            } else {
                0.78
            }
    }
    /// Predicted movement can lead the server's timer. A local tick has
    /// already settled the split, but a remote whoosh waits for its stamp.
    fn portal(&mut self, current: &View) {
        let Some(tick) = self.pending_portal else {
            return;
        };
        if carve_net::after(tick, current.tick) {
            return;
        }
        self.pending_portal = None;
        let split = current.timer_tone.is_some_and(|(at, tone)| {
            at == tick
                && matches!(
                    tone,
                    TimerTone::Split | TimerTone::SplitFaster | TimerTone::SplitSlower
                )
        });
        if self.levels.teleport_sound
            && !split
            && current.tick.wrapping_sub(tick) < movement::ticks(self.movement.rate, 260)
        {
            self.local(tick, 3, Sound::Teleport, 1.);
        }
    }

    /// Remote snapshots can deliver a timer event or camera cut between
    /// predicted commands. Only an explicit practice cursor can tick rewind.
    pub fn authority(&mut self, previous: &View, current: &View, cut: bool) {
        use carve_net::Rewind;
        use carve_sim::game::Phase;
        self.timer(current.timer_tone);
        if cut {
            self.cut();
        } else {
            self.portal(current);
        }
        if current.hud.watching.is_some() {
            return;
        }
        let tick = current.tick;
        if current.hud.saved > previous.hud.saved {
            self.local(tick, 11, Sound::Save, 1.);
        } else if current.hud.saved != 0
            && current.hud.phase == Phase::Practice
            && previous.view_epoch != current.view_epoch
            && current.player.mode == previous.player.mode
            && current.hud.rewind.flags & Rewind::REWINDING == 0
        {
            self.local(tick, 12, Sound::Load, 1.);
        }
        let cursor = current.hud.rewind;
        if !cut
            && cursor.flags & Rewind::REWINDING != 0
            && cursor.back_deci_s != previous.hud.rewind.back_deci_s
            && self.last_rewind.is_none_or(|t| {
                let elapsed = tick.wrapping_sub(t);
                elapsed >= movement::ticks(self.movement.rate, 80) && elapsed <= i32::MAX as u32
            })
        {
            self.last_rewind = Some(tick);
            self.local(tick, 13, Sound::Rewind, 1.);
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
        // A replay can change the authoritative tone, but cannot advance
        // physical contact timers a second time or retrigger a landing.
        if self
            .last_motion
            .is_some_and(|old| tick.wrapping_sub(old) as i32 <= 0)
        {
            self.timer(current.timer_tone);
            return;
        }
        self.last_motion = Some(tick);
        let cut = movement::discontinuity(&previous, &current, &result);
        self.authority(&previous, &current, cut);
        if let Some(w) = current.hud.watching {
            if let Some(bot) = current.ghosts[usize::from(!w.world)] {
                self.listen(tick, bot.position, [None; 8]);
                self.focused(current.tick, bot, w.speed as f32 / 100.);
            }
            return;
        }
        let p = current.player;
        self.listen(tick, p.position, result.sounds);
        self.speed(p.speed());
        if cut {
            if result.teleported && self.levels.teleport_sound {
                self.pending_portal = Some(tick);
                self.portal(&current);
            }
        } else {
            if let Some(impact) = self
                .movement
                .advance(&previous, &current, &result, self.levels)
            {
                let (lane, sound, gain) = impact.cue(
                    || {
                        if p.water_level != 0 {
                            Semantic::Water
                        } else {
                            self.contacts.at(p.position)
                        }
                    },
                    self.step_gain(p.speed()),
                );
                if sound != Sound::Step(Semantic::Ramp) {
                    self.local(tick, lane, sound, gain);
                }
            }
            if (previous.player.water_level == 0) != (p.water_level == 0) {
                self.local(tick, 4, Sound::Water, 0.85);
            }
            if result.impulse_gain > 16. {
                self.local(tick, 5, Sound::Boost, 0.95);
            }
        }
        let attack = result.movement.attack;
        if attack != Weapon::Empty {
            self.local(tick, 9, Sound::Fire(attack), 0.72);
        }
        if result.glass_broken {
            self.local(tick, 10, Sound::Glass, 0.65);
        }
        if let Some(poses) = peers
            && self.peers()
        {
            let (s, c) = libm::sincosf(p.yaw.to_radians());
            let right = Vec3::new(s, -c, 0.);
            for (i, avatar) in poses.into_iter().enumerate() {
                let Some(a) = avatar else {
                    self.peers[i] = Default::default();
                    continue;
                };
                if let Some(impact) =
                    self.peers[i].observe(tick, a, self.movement.rate, self.levels.movement_preset)
                {
                    let to = a.position - p.position;
                    let level = (1. - to.length() / 850.).clamp(0., 1.);
                    let (_, sound, gain) =
                        impact.cue(|| self.contacts.at(a.position), self.step_gain(260.));
                    if level > 0. && sound != Sound::Step(Semantic::Ramp) {
                        self.emit(
                            tick,
                            16 + i as u8,
                            Cue {
                                sound,
                                gain: level * gain,
                                pan: to.normalize_or_zero().dot(right),
                                peer: true,
                            },
                        );
                    }
                }
            }
        }
    }
}
