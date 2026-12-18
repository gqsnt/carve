//! Expanded workload. All client-side MACs and replies are prepared outside
//! the measured interval. The server still processes those acknowledgments.
use anyhow::{Context, Result, ensure};
use carve_net::{
    ActiveCourse, Hello, Manifest, Packet, ServerInfo,
    auth::{Gate, Initiator, Session},
    decode,
    reliable::{Channel, Key},
};
use carve_server::Server;
use std::hint::black_box;

pub struct Protected {
    pub client: Session,
    pub server: Session,
    outgoing: Channel,
    incoming: Channel,
    flight: Vec<Packet>,
    acks: Vec<Packet>,
    widgets: u32,
    sheet: u32,
}

impl Protected {
    pub fn new(s: &Server, i: usize) -> Result<Self> {
        let r = &s.session(i).context("session")?.runner;
        let cfg = s.host.setup();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 5000 + i as u16));
        let hello = Hello::new(
            i as u64 + 1,
            s.arena.identity,
            r.name.as_str().try_into().ok().context("name")?,
        );
        let init = Initiator::new(hello)?;
        let gate = Gate::new()?;
        let cookie = gate.cookie(addr, init.hello, 1).context("cookie")?;
        let echo = init
            .answer(&decode(&cookie).context("cookie packet")?)
            .context("answer")?;
        let valid = gate
            .validate(addr, &decode(&echo).context("echo")?, 1)
            .context("cookie check")?;
        let info = ServerInfo {
            name: "bench".try_into()?,
            map: s.arena.name.as_str().try_into().ok().context("map")?,
            identity: hello.identity,
            physics: s.host.physics(),
            mode: cfg.mode,
            players: 0,
            capacity: s.capacity() as u16,
            features: [
                (cfg.features.practice, ServerInfo::PRACTICE),
                (cfg.features.zones, ServerInfo::ZONES),
                (cfg.features.replays, ServerInfo::REPLAYS),
                (cfg.features.mapvote, ServerInfo::MAPVOTE),
                (s.host.competition().ranked(), ServerInfo::RANKED),
            ]
            .into_iter()
            .fold(0, |acc, (on, flag)| if on { acc | flag } else { acc }),
        };
        let signer = carve_net::auth::ServerKey::generate()?;
        let (server, offer) = valid.offer_as(info, Some(&signer))?;
        let (_, client, _, _) = init.accept_hub(
            &offer,
            addr,
            carve_net::auth::Credentials {
                ticket: None,
                trust: &carve_net::HubTrust::Pinned(vec![signer.public()]),
                resume: None,
            },
        )?;
        let course = s.host.courses().track(r.track()).context("course")?;
        let active = ActiveCourse::new(0, info.physics, course.rules.clone());
        let manifest = Manifest {
            content: s.arena.map.collision.content,
            course: course.digest(),
            rules: active.manifest.digest(),
            files: vec![],
        };
        let mut outgoing = Channel::server();
        outgoing.publish(Key::Manifest, Some(manifest.encode()?))?;
        outgoing.publish(Key::Course, Some(active.encode()))?;
        Ok(Self {
            client,
            server,
            outgoing,
            incoming: Channel::default(),
            flight: Vec::with_capacity(6),
            acks: Vec::with_capacity(6),
            widgets: 0,
            sheet: 0,
        })
    }

    pub fn prepare(&mut self) -> Result<()> {
        for mut p in self.flight.drain(..) {
            let frame = self.client.open(&mut p).context("client AEAD")?;
            let ack = self
                .incoming
                .receive(&frame, false)?
                .ack
                .context("missing ack")?;
            self.acks.push(self.client.seal(&ack).context("ack")?);
        }
        Ok(())
    }
    pub fn acknowledge(&mut self) -> Result<()> {
        for mut p in self.acks.drain(..) {
            let frame = self.server.open(&mut p).context("server AEAD")?;
            self.outgoing.receive(&frame, true)?;
        }
        Ok(())
    }
    pub fn publish(&mut self, s: &Server, i: usize) -> Result<(u32, usize)> {
        let v = s.session(i).context("no session")?;
        let sheet = v.sheet().map_or(0, |m| m.generation);
        if self.sheet != sheet {
            self.outgoing.publish_sheet(v.sheet())?;
            self.sheet = sheet;
        }
        if self.widgets != v.runner.widget_epoch() {
            let defs = v.widget_definitions();
            let data = defs
                .0
                .iter()
                .any(Option::is_some)
                .then(|| defs.encode())
                .flatten();
            self.outgoing.publish(Key::Widgets, data)?;
            self.widgets = v.runner.widget_epoch();
        }
        let mut bytes = 0;
        if !self.outgoing.settled() {
            let mut ok = true;
            self.outgoing
                .emit(self.server.token(), s.clock(), false, |p| {
                    if let Some(msg) = self.server.seal(p) {
                        bytes += msg.len();
                        self.flight.push(msg)
                    } else {
                        ok = false;
                    }
                })
                .context("reliable frame")?;
            ensure!(ok, "oversize state packet");
        }
        Ok((self.outgoing.generation(Key::Course), bytes))
    }
    pub fn send(&mut self, p: &mut Packet) -> Option<usize> {
        self.server.seal_in_place(p)?;
        Some(black_box(p).len())
    }
}
