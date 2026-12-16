use anyhow::{Context, Result, ensure};
use carve_net::{Inbox, Inputs, Packet, Sender, TickInput, decode, encode};
use carve_server::Server;
use std::hint::black_box;

mod rss;
mod secure;
pub use rss::{daemon, memory, virtual_size};
use secure::Protected;

#[derive(Default)]
pub struct Wire {
    backlog: Inputs,
    inbound: Packet,
    inbox: Inbox,
    sender: Sender,
    protected: Option<Box<Protected>>,
}
impl Wire {
    pub fn new(s: &Server, i: usize, secure: bool) -> Result<Self> {
        Ok(Self {
            protected: if secure {
                Some(Box::new(Protected::new(s, i)?))
            } else {
                None
            },
            ..Self::default()
        })
    }
    fn token(&self) -> u64 {
        self.protected.as_ref().map_or(1, |p| p.server.token())
    }
    pub fn prepare(&mut self, v: TickInput) -> Result<()> {
        self.backlog.acknowledged = v.tick.checked_sub(7);
        if self.backlog.commands.is_full() {
            self.backlog.commands.remove(0);
        }
        self.backlog.commands.push(v.input);
        self.backlog.first = v.tick + 1 - self.backlog.commands.len() as u32;
        self.backlog.line = v.line;
        let packet = encode::inputs(self.token(), &self.backlog).context("input encode")?;
        self.inbound = if let Some(link) = self.protected.as_mut() {
            link.prepare()?;
            link.client.seal(&packet).context("input protection")?
        } else {
            packet
        };
        Ok(())
    }
    pub fn read(&mut self) -> Result<Option<TickInput>> {
        let bytes = black_box(&mut self.inbound);
        let batch = if let Some(link) = self.protected.as_mut() {
            link.acknowledge()?;
            link.server.open(bytes)
        } else {
            decode(bytes)
        }
        .and_then(|p| p.inputs())
        .context("input decode")?;
        self.inbox.push(&batch);
        Ok(self.inbox.advance())
    }
    pub fn send(&mut self, s: &Server, i: usize) -> Result<usize> {
        let mut view = s.view(i, self.inbox.queued()).context("missing view")?;
        let io = s.session(i).context("missing session")?.runner.view_io();
        let token = self.token();
        let ack = self.inbox.acknowledged();
        if let Some(link) = self.protected.as_mut() {
            let (generation, mut bytes) = link.publish(s, i)?;
            view.course_generation = generation;
            let mut valid = true;
            self.sender
                .send(token, &view, io, ack, |p| match link.send(p) {
                    Some(n) => bytes += n,
                    None => valid = false,
                })
                .context("protected snapshot")?;
            ensure!(valid, "oversize protected snapshot");
            Ok(bytes)
        } else {
            let t = self
                .sender
                .send(token, &view, io, ack, |p| {
                    black_box(p);
                })
                .context("snapshot")?;
            Ok(t.bytes)
        }
    }
    pub fn peers(&mut self, selected: &carve_net::Peers) -> Result<usize> {
        let link = self.protected.as_mut().context("missing MAC")?;
        let mut packet = encode::peers(link.server.token(), selected).context("interest encode")?;
        link.send(&mut packet).context("protected interest")
    }
    pub fn roster(&mut self, list: &encode::Roster, i: usize) -> Result<usize> {
        let Some(link) = self.protected.as_mut() else {
            return Ok(black_box(list.packet(i as u64 + 1, Some(i)))
                .context("roster")?
                .len());
        };
        let mut packet = list
            .packet(link.server.token(), Some(i))
            .context("roster")?;
        link.send(&mut packet).context("protected roster")
    }
}
