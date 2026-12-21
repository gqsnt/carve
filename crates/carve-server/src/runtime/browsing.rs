use super::*;
use crate::browse::{Miss, Selection};
use carve_net::{
    browse::{self as wire, Ask, Page, Request, Response},
    reliable::Extension,
};
mod worker;
pub(super) use worker::Worker;

// Eight action notices plus one reserved slot for the single outstanding
// read. No new read can start while a reply is waiting for publication.
const NOTICES: usize = 8;

fn flush(
    replies: &mut VecDeque<Response>,
    state: &mut carve_net::reliable::Channel,
    authority: &mut crate::browse::Authority,
) {
    if state.sending(Extension::Browse) {
        return;
    }
    let Some(mut reply) = replies.pop_front() else {
        return;
    };
    let bytes = reply.encode().or_else(|| {
        reply.page = Page::Notice(Text::from("Invalid record data").unwrap_or_default());
        reply.encode()
    });
    if let Some(data) = bytes
        && state.publish_extension(Extension::Browse, data).is_ok()
    {
        authority.published(&reply.page);
    }
}

impl crate::endpoint::Link {
    pub(super) fn flush_browse(&mut self, authority: &mut crate::browse::Authority) {
        flush(&mut self.replies, &mut self.state, authority);
    }

    pub(super) fn retire_browse(&mut self) {
        self.browse = Default::default();
        self.replies.clear();
        self.state.retire_extension(Extension::Browse);
    }

    pub(crate) fn notice(&mut self, serial: u32, args: std::fmt::Arguments<'_>) {
        use std::fmt::Write;
        let mut text = Text::new();
        if write!(&mut text, "{args}").is_err() {
            text.clear();
            let _ = text.try_push_str("Request unavailable");
        }
        let serial = if serial == 0 { u32::MAX } else { serial };
        if self.replies.len() < NOTICES {
            self.replies.push_back(Response {
                serial,
                page: Page::Notice(text),
            });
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
            let w = &self.worlds[self.find(ch.head()?)?];
            (ch.target.public() && w.state.active() && !w.evacuating && w.name() == name)
                .then_some(ch.target.id)
        })
    }

    fn current_channel(&self, i: usize) -> Option<&Target> {
        let w = &self.worlds[i];
        (w.target.public() && w.state.active() && matches!(w.reservation.slot, Slot::Head(_)))
            .then_some(&w.target)
    }

    // Prefer the viewer's own world (including a private room or overtime)
    // before public heads. Other private worlds are never browse sources.
    fn browse_worlds(&self, own: Option<usize>) -> impl Iterator<Item = usize> + '_ {
        own.into_iter()
            .chain(self.worlds.iter().enumerate().filter_map(move |(i, w)| {
                (Some(i) != own
                    && w.target.public()
                    && w.state.active()
                    && !w.evacuating
                    && !w.quarantined
                    && matches!(w.reservation.slot, Slot::Head(_)))
                .then_some(i)
            }))
    }

    fn decorate(&self, index: Option<usize>, page: &mut Page) {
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
                    row.running_channel = self.running_channel(&row.map);
                }
            }
            Page::Notice(_) => {}
        }
    }

    fn respond(&mut self, id: SessionId, serial: u32, page: Result<Page>) {
        let pos = self.locate(id);
        let result = page.map(|mut page| {
            self.decorate(pos.map(|v| v.0), &mut page);
            Response { serial, page }
        });
        let Some(link) = (if let Some((i, p)) = pos {
            self.worlds[i].game.peers[p].as_mut().map(|p| &mut p.link)
        } else {
            self.lobby.sessions.get_mut(&id).map(|v| &mut v.link)
        }) else {
            return;
        };
        match result {
            Ok(reply) => {
                if link.replies.len() <= NOTICES {
                    link.replies.push_back(reply);
                }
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
                    if e.is::<Miss>() {
                        return e;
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
                self.worlds[i]
                    .guarded(|w| w.game.server.record_action(p, request.ask))
                    .context("world quarantined")??;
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
            let active = self
                .browse_worlds(pos.map(|p| p.0))
                .find(|&i| self.worlds[i].name() == map.as_str());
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
        let mut projected = Vec::new();
        if matches!(request.ask, Ask::Catalog { .. }) {
            for i in self.browse_worlds(pos.map(|p| p.0)) {
                projected.push(self.worlds[i].game.server.overview(viewer.account)?);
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
            projected,
            pool,
            current: current.cloned(),
            styles,
        })?;
        self.authority(id).context("Not connected")?.waiting = true;
        Ok(None)
    }
}

#[test]
fn notices_and_fragmented_pages_wait_for_complete_ack_in_both_orders() -> Result<()> {
    use carve_net::{Name, reliable::Channel};
    let page = Response {
        serial: 1,
        page: Page::Catalog(Box::new(wire::Catalog {
            total: wire::MAPS as u32,
            page: 1,
            board_label: Name::from("Main")?,
            rows: (0..wire::MAPS)
                .map(|i| wire::Map {
                    map: Text::from(&format!("{i:0192}")).unwrap(),
                    ..Default::default()
                })
                .collect(),
        })),
    };
    let notice = Response {
        serial: 2,
        page: Page::Notice(Text::from("Room request cancelled")?),
    };
    let mut tx = Channel::server();
    let mut rx = Channel::default();
    let mut authority = crate::browse::Authority::default();
    for order in [[&page, &notice], [&notice, &page]] {
        let mut replies = VecDeque::from(order.map(Clone::clone));
        for expected in order {
            flush(&mut replies, &mut tx, &mut authority);
            let mut packets = vec![];
            tx.emit(1, 1, false, |p| packets.push(p.clone()))
                .context("emit")?;
            if expected == &page {
                assert!(packets.len() > 1);
            }
            let mut delivered = None;
            for packet in packets.iter().rev() {
                let remaining = replies.len();
                flush(&mut replies, &mut tx, &mut authority);
                assert_eq!(remaining, replies.len());
                let response = rx.receive(&decode(packet).context("fragment")?, false)?;
                if let Some((_, data)) = response.extension {
                    delivered = Response::decode(&data);
                }
                let ack = response.ack.context("ack")?;
                tx.receive(&decode(&ack).context("ack packet")?, true)?;
            }
            assert_eq!(delivered.as_ref(), Some(expected));
            assert!(tx.settled());
        }
    }
    Ok(())
}
