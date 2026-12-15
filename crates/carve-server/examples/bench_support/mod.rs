use anyhow::{Context, Result};
use carve_net::{Inbox, Inputs, Packet, Sender, TickInput, decode, encode};
use carve_server::Server;
use std::hint::black_box;

#[cfg(target_os = "linux")]
pub fn memory() -> Result<(u64, u64)> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let kib = |key: &str| -> Result<u64> {
        Ok(status
            .lines()
            .find_map(|s| s.strip_prefix(key))
            .and_then(|s| s.split_ascii_whitespace().next())
            .context("missing /proc RSS field")?
            .parse()?)
    };
    Ok((kib("VmRSS:")?, kib("VmHWM:")?))
}

#[cfg(not(target_os = "linux"))]
pub fn memory() -> Result<(u64, u64)> {
    Ok((0, 0))
}

#[derive(Default)]
pub struct Wire {
    backlog: Inputs,
    inbound: Packet,
    inbox: Inbox,
    sender: Sender,
}
impl Wire {
    pub fn prepare(&mut self, v: TickInput) -> Result<()> {
        self.backlog.acknowledged = v.tick.checked_sub(7);
        if self.backlog.commands.is_full() {
            self.backlog.commands.remove(0);
        }
        self.backlog.commands.push(v.input);
        self.backlog.first = v.tick + 1 - self.backlog.commands.len() as u32;
        self.backlog.line = v.line;
        self.inbound = encode::inputs(1, &self.backlog).context("input encode")?;
        Ok(())
    }
    pub fn read(&mut self) -> Result<Option<TickInput>> {
        let batch = decode(black_box(&self.inbound))
            .and_then(|p| p.inputs())
            .context("input decode")?;
        self.inbox.push(&batch);
        Ok(self.inbox.advance())
    }
    pub fn send(&mut self, s: &Server, i: usize) -> Result<usize> {
        let view = s.view(i, self.inbox.queued()).context("missing view")?;
        let io = s.session(i).context("missing session")?.runner.view_io();
        let t = self
            .sender
            .send(1, &view, io, self.inbox.acknowledged(), |p| {
                black_box(p);
            })
            .context("snapshot")?;
        Ok(t.bytes)
    }
}
