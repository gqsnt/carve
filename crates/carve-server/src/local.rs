use super::*;
use carve_net::{Input, Text};
use carve_sim::UserCmd;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

#[derive(Clone, Copy, Debug)]
pub struct LocalFrame {
    pub view: View,
    pub result: Step,
}

/// Typed single-producer link. Keep authority on the calling thread so
/// there is no scheduling wait or packet codec in the practice loop.
pub struct Local {
    pub server: Server,
    id: usize,
    requests: (SyncSender<TickInput>, Receiver<TickInput>),
    replies: (SyncSender<LocalFrame>, Receiver<LocalFrame>),
    epoch: u32,
    line: u32,
    next: u32,
    batch: Box<[Option<TickInput>]>,
}
impl Local {
    pub fn new(mut server: Server, name: &str) -> Result<Self> {
        let id = server.join_as(carve_db::AccountId::LOCAL, "local", name, true)?;
        let epoch = server
            .session(id)
            .context("missing local player")?
            .runner
            .view_epoch;
        Ok(Self {
            batch: vec![None; server.capacity()].into_boxed_slice(),
            server,
            id,
            requests: sync_channel(1),
            replies: sync_channel(1),
            epoch,
            line: 0,
            next: 1,
        })
    }
    pub fn id(&self) -> usize {
        self.id
    }
    pub fn view(&self) -> Result<View> {
        self.server.view(self.id, 0).context("local player left")
    }
    pub fn step(&mut self, cmd: UserCmd, command: Option<Text>) -> Result<LocalFrame> {
        let line = command.map(|text| {
            self.line = self.line.wrapping_add(1);
            Line {
                id: self.line,
                text,
            }
        });
        let request = TickInput {
            tick: self.next,
            line,
            input: Input {
                cmd,
                view_epoch: self.epoch,
            },
            missing: false,
        };
        self.next = self.next.wrapping_add(1);
        self.requests
            .0
            .try_send(request)
            .context("local input queue")?;
        self.pump()?;
        let response = self.replies.1.try_recv().context("local frame response")?;
        self.epoch = response.view.view_epoch;
        Ok(response)
    }
    fn pump(&mut self) -> Result<()> {
        let request = self.requests.1.try_recv().context("local input missing")?;
        self.batch[self.id] = Some(request);
        self.server.tick(&self.batch);
        let result = self
            .server
            .session(self.id)
            .context("local player left")?
            .last;
        self.replies
            .0
            .try_send(LocalFrame {
                view: self.view()?,
                result,
            })
            .context("local frame queue")
    }
}
