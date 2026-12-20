use super::*;
use crate::browse::Selection;
use carve_net::{
    browse::{self as wire, Ask, Page, Request, Response},
    reliable::Extension,
};
mod worker;
pub(super) use worker::Worker;

impl ServerRuntime {
    fn running_channel(&self, name: &str) -> Option<u16> {
        self.channels.iter().find_map(|ch| {
            let w = &self.worlds[self.find(ch.head?)?];
            (ch.target.public() && w.state.active() && !w.evacuating && w.name() == name)
                .then_some(ch.target.id)
        })
    }

    fn current_channel(&self, i: usize) -> Option<&Target> {
        let w = &self.worlds[i];
        (w.target.public() && w.state.active() && matches!(w.reservation.slot, Slot::Head(_)))
            .then_some(&w.target)
    }

    fn decorate(&self, i: usize, viewer: AccountId, page: &mut Page) -> Result<()> {
        match page {
            Page::Records(records) => {
                let map = &mut records.map;
                map.running_channel = self.running_channel(&map.map);
                records.can_nominate = map.eligible_in_current_channel
                    && map.running_channel.is_none()
                    && self
                        .current_channel(i)
                        .is_some_and(|t| t.control == Control::Vote)
                    && self.worlds[i].game.server.host.setup().features.mapvote;
            }
            Page::Catalog(catalog) => {
                for row in &mut catalog.rows {
                    if let Some(key) = self.running_channel(&row.map)
                        && let Some(w) = self.worlds.iter().find(|w| {
                            w.reservation.slot == Slot::Head(key) && w.name() == row.map.as_str()
                        })
                    {
                        *row = wire::Map {
                            running_channel: Some(key),
                            eligible_in_current_channel: row.eligible_in_current_channel,
                            ..w.game.server.overview(viewer)?
                        };
                    }
                }
            }
            Page::Notice(_) => {}
        }
        Ok(())
    }

    fn respond(&mut self, i: usize, p: usize, serial: u32, page: Result<Page>) {
        let Some(viewer) = self.worlds[i].game.server.session(p).map(|s| s.runner.id) else {
            return;
        };
        let result = page.and_then(|mut page| {
            self.decorate(i, viewer, &mut page)?;
            Response { serial, page }
                .encode()
                .context("Invalid record data")
        });
        let value = match result {
            Ok(data) => Some(data),
            Err(error) => {
                let text = Text::from(&error.to_string()).unwrap_or_default();
                Response {
                    serial,
                    page: Page::Notice(text),
                }
                .encode()
            }
        };
        if let Some(peer) = &mut self.worlds[i].game.peers[p]
            && let Some(value) = value
        {
            let _ = peer.state.publish_extension(Extension::Browse, value);
        }
    }

    pub(super) fn finish_reads(&mut self) {
        while let Some(reply) = self.browser.poll() {
            if let Some((i, p)) = self.locate(reply.session)
                && let Some(s) = self.worlds[i].game.server.session_mut(p)
                && s.browse.generation == reply.generation
            {
                s.browse.waiting = false;
                // Keep internal file and SQL errors off the wire.
                let page = reply.page.map_err(|e| {
                    let message = e.to_string();
                    if matches!(
                        message.as_str(),
                        "No matching player"
                            | "Rank outside this board"
                            | "Unknown track"
                            | "Unknown stage"
                            | "Map outside the certified pool"
                    ) {
                        return anyhow::anyhow!(message);
                    }
                    eprintln!("Hub browse failed: {e:#}");
                    anyhow::anyhow!("Map or records temporarily unavailable")
                });
                self.respond(i, p, reply.serial, page);
            }
        }
    }

    pub(super) fn browse_request(&mut self, i: usize, p: usize, request: Request, _now: Instant) {
        match self.begin_read(i, p, request) {
            Ok(None) => {}
            Ok(Some(page)) => self.respond(i, p, request.serial, Ok(page)),
            Err(e) => self.respond(i, p, request.serial, Err(e)),
        }
    }

    fn begin_read(&mut self, i: usize, p: usize, request: Request) -> Result<Option<Page>> {
        let viewer = self.viewer_at(i, p).context("Not connected")?;
        let styles = self.config().ruleset.as_ref().map_or(wire::RANKED, |r| {
            r.styles.iter().fold(0, |mask, s| mask | (1 << s.wire_id()))
        });
        let pool = match request.ask {
            Ask::SpecRecord { .. } | Ask::ToggleGhostRecord { .. } => {
                self.worlds[i].game.server.record_action(p, request.ask)?;
                return Ok(None);
            }
            Ask::Catalog {
                channel: Some(channel),
                ..
            } => self
                .channels
                .iter()
                .find(|c| c.target.id == channel && c.target.public())
                .context("Unknown channel")?
                .target
                .maps()
                .clone(),
            Ask::Catalog { .. } | Ask::Records { .. } => self.rotation.cycle.clone(),
            Ask::Leave | Ask::Solo(_) => anyhow::bail!("Room unavailable"),
        };
        let generation = self.worlds[i]
            .game
            .server
            .session_mut(p)
            .context("Not connected")?
            .browse
            .renew();
        let current = self.current_channel(i);
        if let Ask::Records { map, board, jump } = request.ask {
            ensure!(
                styles & (1 << board.style.wire_id()) != 0,
                "Style unavailable on this Hub"
            );
            let active = if self.worlds[i].name() == map.as_str() {
                Some(i)
            } else {
                self.worlds.iter().position(|w| {
                    w.target.public()
                        && w.state.active()
                        && !w.quarantined
                        && matches!(w.reservation.slot, Slot::Head(_))
                        && w.name() == map.as_str()
                })
            };
            if let Some(j) = active {
                let mut window = self.worlds[j].game.server.active_records(Selection {
                    selector: board,
                    jump,
                    generation,
                    viewer: viewer.account,
                    styles,
                })?;
                window.records.map.eligible_in_current_channel =
                    current.is_some_and(|c| c.index(&map).is_some());
                let records = if i == j {
                    self.worlds[i]
                        .game
                        .server
                        .session_mut(p)
                        .context("Not connected")?
                        .pin(window)
                } else {
                    window.records
                };
                return Ok(Some(Page::Records(records)));
            }
        }
        let catalog = self.worlds[i].game.server.host.boards().catalog_index()?;
        self.browser.submit(worker::Task {
            session: viewer.id,
            viewer: viewer.account,
            generation,
            request,
            catalog,
            pool,
            current: current.cloned(),
            styles,
        })?;
        self.worlds[i]
            .game
            .server
            .session_mut(p)
            .context("Not connected")?
            .browse
            .waiting = true;
        Ok(None)
    }
}
