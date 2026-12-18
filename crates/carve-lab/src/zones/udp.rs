//! Test-only pose injection over the real CRV20 client and server runtime.
use super::*;
use carve_net::{MAX_PACKET, PacketKind, Remote};
use carve_server::{Arena, Server, ServerRuntime};
use carve_sim::{Player, UserCmd, buttons, game::MapState};
use std::{
    io::ErrorKind,
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};

struct Bridge {
    link: UdpSocket,
    client: Option<SocketAddr>,
    reliable_drops: u32,
    state_drops: u32,
    input_drops: u32,
    lose_state: bool,
    lose_reliable: bool,
}
impl Bridge {
    fn new() -> Result<Self> {
        let link = UdpSocket::bind("127.0.0.1:0")?;
        link.set_nonblocking(true)?;
        Ok(Self {
            link,
            client: None,
            reliable_drops: 0,
            state_drops: 0,
            input_drops: 0,
            lose_state: false,
            lose_reliable: false,
        })
    }
    fn forward(&mut self, service: &mut ServerRuntime, tick: u32) -> Result<()> {
        let endpoint = service.local_addr()?;
        let mut buf = [0; MAX_PACKET + 1];
        for _ in 0..3 {
            loop {
                let (n, from) = match self.link.recv_from(&mut buf) {
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    other => other?,
                };
                ensure!(n <= MAX_PACKET, "oversize datagram");
                // Authenticated packets set the high bit of the kind byte.
                // Inspect only the routing header, leaving the packet intact.
                let kind = buf[..n].get(4).context("short datagram")? & 0x7f;
                let to = if from == endpoint {
                    if kind == PacketKind::Reliable as u8 && self.lose_reliable {
                        self.lose_reliable = false;
                        self.reliable_drops += 1;
                        continue;
                    }
                    if kind == PacketKind::State as u8 && (self.lose_state || tick % 13 == 6) {
                        self.lose_state = false;
                        self.state_drops += 1;
                        continue;
                    }
                    self.client.context("missing client")?
                } else {
                    self.client = Some(from);
                    if kind == PacketKind::Input as u8 && tick % 9 == 4 {
                        self.input_drops += 1;
                        continue;
                    }
                    endpoint
                };
                self.link.send_to(&buf[..n], to)?;
            }
            service.poll()?;
        }
        Ok(())
    }
    fn connect(&mut self, service: &mut ServerRuntime) -> Result<Remote> {
        let arena = service.landing().context("missing world")?.arena.clone();
        let addr = self.link.local_addr()?;
        let trust = carve_net::HubTrust::Pinned(vec![service.public_key()]);
        std::thread::scope(|s| {
            let joining = s.spawn(move || {
                Remote::connect(addr, "pose", arena.identity, &arena.map, &trust)
                    .map_err(anyhow::Error::from)
            });
            let now = Instant::now();
            while !joining.is_finished() {
                self.forward(service, 0)?;
                ensure!(now.elapsed() < Duration::from_secs(10), "timed out");
                std::thread::yield_now();
            }
            joining.join().ok().context("client panicked")?
        })
    }
}
pub(super) fn exercise(path: &Path, db: Sqlite, poses: &[Player]) -> Result<()> {
    let cvp = std::env::var_os("CARVE_PROPS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "props".into())
        .join(path.file_name().context("path")?)
        .with_extension("cvp");
    let arena = Arena::open(path, cvp.exists().then_some(cvp.as_path()))?;
    let map = &arena.map;
    let service = Server::new(arena.clone(), Physics::SURF, Box::new(db))?;
    let mut d = ServerRuntime::single(service, "127.0.0.1:0".parse()?)?;
    let mut bridge = Bridge::new()?;
    bridge.lose_reliable = true;
    bridge.lose_state = true;
    let mut mapper = None;
    let mut samples = 0;
    for i in 0..poses.len() + 2 {
        let pose = poses[i % poses.len()];
        let mut a = bridge.connect(&mut d)?;
        assert_eq!(
            a.client.course().unwrap().rules.digest(),
            d.landing()
                .context("missing world")?
                .host
                .courses()
                .track(0)
                .unwrap()
                .digest()
        );
        let slot = d
            .landing_mut()
            .context("missing world")?
            .session_mut(0)
            .context("runner")?;
        slot.runner.player = pose;
        slot.runner.io = MapState::default();
        a.client.current.player = pose;
        a.client.current.io = MapState::default();
        for t in 1..=64 {
            let cmd = UserCmd {
                buttons: buttons::JUMP,
                ..UserCmd::default()
            };
            let result = a.step(map, cmd, None)?;
            if t == 1 {
                assert_eq!(result.movement.jumped, i != poses.len(), "case {i}");
                if i == poses.len() + 1 {
                    assert!(a.view().player.speed() == 250.);
                }
            }
            bridge.forward(&mut d, t)?;
            let stats = d.release(Instant::now())?;
            assert_eq!(stats.gaps, 0);
            bridge.forward(&mut d, t)?;
            a.poll(map)?;
            if t == 3 {
                let s = d
                    .landing()
                    .context("missing world")?
                    .session(0)
                    .context("runner")?;
                assert_eq!(s.last.movement.jumped, i != poses.len(), "case {i}");
                if i == poses.len() + 1 {
                    assert!(s.runner.player.speed() == 250.);
                }
            }
        }
        assert_eq!(
            a.stats().corrections,
            0,
            "unexpected correction in case {i}"
        );
        assert!(a.stats().snapshots > 50);
        samples += a.stats().snapshots;
        if i + 2 >= poses.len() && i < poses.len() {
            let id = match mapper {
                Some(id) => id,
                None => {
                    let id = d
                        .landing_mut()
                        .context("missing world")?
                        .join("mapper", true)?;
                    mapper = Some(id);
                    id
                }
            };
            let current = a.client.course().unwrap().rules.digest();
            let at = poses[if i + 2 == poses.len() { 0 } else { 1 }];
            d.landing_mut()
                .context("missing world")?
                .session_mut(id)
                .context("mapper")?
                .runner
                .player = at;
            let edit = if i + 2 == poses.len() {
                "!zone nobhop 1"
            } else {
                "!zone antiprespeed 1 350/250"
            };
            d.landing_mut()
                .context("missing world")?
                .command(id, edit)?;
            let next = d
                .landing()
                .context("missing world")?
                .host
                .courses()
                .track(0)
                .context("track")?
                .digest();
            assert_ne!(current, next);
            bridge.lose_reliable = true;
            for t in 65..=112 {
                a.step(map, UserCmd::default(), None)?;
                bridge.forward(&mut d, t)?;
                d.release(Instant::now())?;
                bridge.forward(&mut d, t)?;
                a.poll(map)?;
            }
            let course = a.client.course().unwrap();
            assert_eq!(course.rules.digest(), next);
            assert_eq!(course.tick, 63);
            assert_eq!(
                a.stats().corrections,
                1,
                "only the forced restart should correct movement"
            );
            assert_eq!(
                a.client.authority.player.words(),
                d.landing()
                    .context("missing world")?
                    .session(0)
                    .unwrap()
                    .runner
                    .player
                    .words()
            );
        }
        a.disconnect();
        bridge.forward(&mut d, 0)?;
        assert!(d.landing().context("missing world")?.session(0).is_none());
    }
    let drops = bridge.reliable_drops + bridge.state_drops + bridge.input_drops;
    assert!(drops > 50);
    assert_eq!(bridge.reliable_drops, 3);
    assert!(bridge.state_drops >= 4 * (poses.len() as u32 + 2));
    assert!(bridge.input_drops >= 7 * (poses.len() as u32 + 2));
    println!(
        "signed UDP, {samples} snapshots with no unplanned corrections, {drops} drops (input={} state={} reliable={}), 7 pads, NoBhop, AntiPrespeed, two live edits",
        bridge.input_drops, bridge.state_drops, bridge.reliable_drops
    );
    Ok(())
}
