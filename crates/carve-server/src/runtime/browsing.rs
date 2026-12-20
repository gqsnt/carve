use super::*;
use crate::browse::Selection;
use carve_net::{
    browse::{self as wire, Ask, Page, Request, Response},
    reliable::Extension,
};
mod worker;
pub(super) use worker::Worker;

impl crate::endpoint::Link {
    pub(crate) fn notice(&mut self, serial: u32, args: std::fmt::Arguments<'_>) {
        use std::fmt::Write;
        let mut text = Text::new();
        if write!(&mut text, "{args}").is_err() {
            text.clear();
            let _ = text.try_push_str("Request unavailable");
        }
        let serial = if serial == 0 { u32::MAX } else { serial };
        if let Some(data) = (Response {
            serial,
            page: Page::Notice(text),
        })
        .encode()
        {
            let _ = self.state.publish_extension(Extension::Browse, data);
        }
    }
}
impl ServerRuntime {
    fn authority(&mut self, id: SessionId) -> Option<&mut crate::browse::Authority> {
        if let Some((i, p)) = self.locate(id) {
            return Some(&mut self.worlds[i].game.server.session_mut(p)?.browse);
        }
        Some(&mut self.lobby.sessions.get_mut(&id)?.browse)
    }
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

    fn decorate(&self, index: Option<usize>, viewer: AccountId, page: &mut Page) -> Result<()> {
        match page {
            Page::Records(records) => {
                let map = &mut records.map;
                map.running_channel = self.running_channel(&map.map);
                records.can_nominate = map.eligible_in_current_channel
                    && map.running_channel.is_none()
                    && index.is_some_and(|i| {
                        self.current_channel(i)
                            .is_some_and(|t| t.control == Control::Vote)
                            && self.worlds[i].game.server.host.setup().features.mapvote
                    });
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

    fn respond(&mut self, id: SessionId, serial: u32, page: Result<Page>) {
        let Ok(viewer) = self.viewer(id) else { return };
        let pos = self.locate(id);
        let result = page.and_then(|mut page| {
            self.decorate(pos.map(|v| v.0), viewer.account, &mut page)?;
            let reply = Response { serial, page };
            let data = reply.encode().context("Invalid record data")?;
            self.authority(id)
                .context("Not connected")?
                .published(&reply.page);
            Ok(data)
        });
        let Some(link) = (if let Some((i, p)) = pos {
            self.worlds[i].game.peers[p].as_mut().map(|p| &mut p.link)
        } else {
            self.lobby.sessions.get_mut(&id).map(|v| &mut v.link)
        }) else {
            return;
        };
        match result {
            Ok(data) => {
                let _ = link.state.publish_extension(Extension::Browse, data);
            }
            Err(e) => link.notice(serial, format_args!("{e}")),
        }
    }

    pub(super) fn finish_reads(&mut self) {
        while let Some(reply) = self.browser.poll() {
            if let Some(authority) = self.authority(reply.session)
                && authority.generation == reply.generation
            {
                authority.waiting = false;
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
                self.respond(reply.session, reply.serial, page);
            }
        }
    }

    pub(super) fn browse_request(&mut self, id: SessionId, request: Request, now: Instant) {
        match self.begin_read(id, request, now) {
            Ok(None) => {}
            Ok(Some(page)) => self.respond(id, request.serial, Ok(page)),
            Err(e) => self.respond(id, request.serial, Err(e)),
        }
    }
    fn begin_read(
        &mut self,
        id: SessionId,
        request: Request,
        now: Instant,
    ) -> Result<Option<Page>> {
        let viewer = self.viewer(id)?;
        let pos = self.locate(id);
        if let Some((i, p)) = pos {
            let status = self.worlds[i].status(viewer);
            if let Some(peer) = &mut self.worlds[i].game.peers[p] {
                peer.link.set_status(status, now);
            }
        }
        let styles = self.config().ruleset.as_ref().map_or(wire::RANKED, |r| {
            r.styles.iter().fold(0, |mask, s| mask | (1 << s.wire_id()))
        });
        let pool = match request.ask {
            Ask::SpecRecord { .. } | Ask::ToggleGhostRecord { .. } => {
                let (i, p) = pos.context("Join the map first")?;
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
            Ask::Status => return Ok(None),
            Ask::Leave => {
                if let Some((i, p)) = pos {
                    self.leave_channel(i, p, now)?;
                }
                return Ok(None);
            }
            Ask::Solo(map) => {
                self.open_room(viewer, &map, request.serial)?;
                return Ok(None);
            }
        };
        let generation = self.authority(id).context("Not connected")?.renew();
        let current = pos.and_then(|(i, _)| self.current_channel(i));
        if let Ask::Records { map, board, jump } = request.ask {
            ensure!(
                styles & (1 << board.style.wire_id()) != 0,
                "Style unavailable on this Hub"
            );
            let active =
                if let Some((i, _)) = pos.filter(|(i, _)| self.worlds[*i].name() == map.as_str()) {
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
                let records = if let Some((i, p)) = pos.filter(|(i, _)| *i == j) {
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
        let catalog = self
            .landing()
            .context("Hub unavailable")?
            .host
            .boards()
            .catalog_index()?;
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
        self.authority(id).context("Not connected")?.waiting = true;
        Ok(None)
    }
}
