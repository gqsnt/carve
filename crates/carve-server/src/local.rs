use super::*;
use carve_net::{Input, Text, browse};
use carve_sim::UserCmd;

#[derive(Clone, Copy, Debug)]
pub struct LocalFrame {
    pub view: View,
    pub result: Step,
}

/// In-process authority. A local command and its resulting view share a tick.
pub struct Local {
    pub server: Server,
    id: usize,
    epoch: u32,
    line: u32,
    next: u32,
    batch: Box<[Option<TickInput>]>,
    requests: browse::Queue,
    reply: Option<browse::Response>,
    presentation: watch::Presentation,
    watch: carve_net::watch::WatchAsk,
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
            requests: Default::default(),
            reply: None,
            presentation: Default::default(),
            watch: Default::default(),
            server,
            id,
            epoch,
            line: 0,
            next: 1,
        })
    }
    pub fn watch_ask(&mut self, ask: carve_net::watch::WatchAsk) {
        self.watch = ask;
        self.refresh_watch();
    }
    fn refresh_watch(&mut self) {
        self.presentation
            .update(&self.server, self.id, self.watch.ssj_enabled, None, 1);
    }
    pub fn watch_meta(&self) -> Option<&carve_net::watch::WatchMeta> {
        self.presentation.meta()
    }
    pub fn watch_samples(&self) -> Option<&carve_net::watch::WatchSamples> {
        self.presentation.samples()
    }

    pub fn id(&self) -> usize {
        self.id
    }
    pub fn browse(&mut self, r: browse::Request) -> Result<()> {
        self.requests.push(r)?;
        self.advance_browse();
        Ok(())
    }

    pub fn take_browse(&mut self) -> Option<browse::Response> {
        self.reply.take()
    }

    fn advance_browse(&mut self) {
        if self.requests.is_empty() {
            return;
        }
        let busy = self
            .server
            .session(self.id)
            .is_some_and(|s| s.archive.is_some());
        if let Some(r) = self.requests.take(busy)
            && let Some(reply) = self.server.browse(self.id, r).unwrap_or_else(|e| {
                Some(browse::Response {
                    serial: r.serial,
                    page: browse::Page::Notice(Text::from(&e.to_string()).unwrap_or_default()),
                })
            })
        {
            self.reply = Some(reply);
        }
    }

    /// Poll the asynchronous replay decoder while the local menu has
    /// frozen the simulation. No movement, timer or input tick is consumed.
    pub fn poll_menu(&mut self) -> Result<Option<View>> {
        self.advance_browse();
        let s = self
            .server
            .slots
            .get_mut(self.id)
            .and_then(Option::as_deref_mut)
            .context("local player left")?;
        let polled = self
            .server
            .host
            .poll_replay(&self.server.arena.map, &mut s.runner)?;
        if s.archive.is_some() {
            self.server.finish_archive(self.id);
        } else if !polled {
            return Ok(None);
        }
        self.refresh_watch();
        self.view().map(Some)
    }
    pub fn view(&self) -> Result<View> {
        self.server.view(self.id, 0).context("local player left")
    }
    pub fn step(&mut self, cmd: UserCmd, command: Option<Text>) -> Result<LocalFrame> {
        self.advance_browse();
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
        self.batch[self.id] = Some(request);
        self.server.tick(&self.batch);
        self.refresh_watch();
        let result = self
            .server
            .session(self.id)
            .context("local player left")?
            .last;
        let view = self.view()?;
        self.epoch = view.view_epoch;
        Ok(LocalFrame { view, result })
    }
}
