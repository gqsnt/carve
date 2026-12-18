//! Server-authored lines survive snapshot loss and world changes. Selective
//! ACKs cover the next 64 sequence numbers. Capacity is charged before
//! assigning a number so overload never leaves a permanent sequence hole.
use super::*;
use std::collections::VecDeque;

pub const LIMIT: usize = 1024;
const WINDOW: usize = 64;
const BATCH: usize = 5;
const BURST: usize = 2;
const _: () = assert!(5 + BATCH * (2 + TEXT + 6) <= codec::PAYLOAD);

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum NoticeTone {
    #[default]
    Plain = 0,
    Reply = 1,
    Error = 2,
    Split = 3,
    Finish = 4,
    PB = 5,
    WR = 6,
    Vote = 8,
    MapChange = 9,
    Critical = 10,
}
impl NoticeTone {
    pub const ALL: [Self; 10] = [
        Self::Plain,
        Self::Reply,
        Self::Error,
        Self::Split,
        Self::Finish,
        Self::PB,
        Self::WR,
        Self::Vote,
        Self::MapChange,
        Self::Critical,
    ];
    pub const fn decode(index: u8) -> Option<Self> {
        match index {
            0 => Some(Self::Plain),
            1 => Some(Self::Reply),
            2 => Some(Self::Error),
            3 => Some(Self::Split),
            4 => Some(Self::Finish),
            5 => Some(Self::PB),
            6 => Some(Self::WR),
            8 => Some(Self::Vote),
            9 => Some(Self::MapChange),
            10 => Some(Self::Critical),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub tone: NoticeTone,
    pub line: Line,
    pub span: chat::Span,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Counters {
    pub accepted: u64,
    pub delivered: u64,
    pub overflow: u64,
    pub dropped: u64,
    pub resent: u64,
    pub duplicates: u64,
    pub evicted: u64,
}
struct Pending {
    event: Event,
    sent: Option<u32>,
    received: bool,
}
pub struct Outbox {
    queue: VecDeque<Pending>,
    base: u32,
    pub counters: Counters,
}
impl Default for Outbox {
    fn default() -> Self {
        Self {
            queue: VecDeque::with_capacity(32),
            base: 1,
            counters: Default::default(),
        }
    }
}
impl Outbox {
    pub fn pending(&self) -> usize {
        self.queue.len()
    }
    pub fn push(&mut self, text: Text, span: chat::Span) -> bool {
        self.push_tone(text, span, NoticeTone::Plain)
    }
    pub fn push_tone(&mut self, text: Text, span: chat::Span, tone: NoticeTone) -> bool {
        if self.queue.len() == LIMIT {
            self.counters.overflow += 1;
            self.counters.dropped += 1;
            return false;
        }
        if text.is_empty() || text.chars().any(char::is_control) || !span.valid(&text) {
            self.counters.dropped += 1;
            return false;
        }
        let id = self.base.wrapping_add(self.queue.len() as u32);
        self.queue.push_back(Pending {
            event: Event {
                tone,
                line: Line { id, text },
                span,
            },
            sent: None,
            received: false,
        });
        self.counters.accepted += 1;
        true
    }
    pub fn emit(
        &mut self,
        token: u64,
        tick: u32,
        rto: u32,
        mut send: impl FnMut(&mut Packet),
    ) -> Option<()> {
        let end = self.pending().min(WINDOW);
        let ready = |p: &Pending| !p.received && p.sent.is_none_or(|t| tick.wrapping_sub(t) >= rto);
        let mut i = 0;
        for _ in 0..BURST {
            while i < end && !ready(&self.queue[i]) {
                i += 1
            }
            if i == end {
                break;
            }
            let start = i;
            while i < end && i - start < BATCH && ready(&self.queue[i]) {
                i += 1
            }
            let mut packet = codec::packet(PacketKind::Events, token, |b| {
                b.u32(self.base.wrapping_add(start as u32))?;
                b.u8((i - start) as u8)?;
                for pending in self.queue.range(start..i) {
                    let e = &pending.event;
                    b.u8(e.tone as u8)?;
                    b.string(&e.line.text)?;
                    e.span.write(b, &e.line.text)?;
                }
                Some(())
            })?;
            send(&mut packet);
            for pending in self.queue.range_mut(start..i) {
                self.counters.resent += u64::from(pending.sent.replace(tick).is_some());
            }
        }
        Some(())
    }
    pub fn ack(&mut self, p: &PacketRef<'_>) -> Option<()> {
        let (next, mask) = p.parse(PacketKind::EventsAck, |r| Some((r.u32()?, r.u64()?)))?;
        if after(self.base, next) {
            return Some(());
        }
        let n = next.wrapping_sub(self.base) as usize;
        if n > self.pending().min(WINDOW) || self.queue.iter().take(n).any(|p| p.sent.is_none()) {
            return None;
        }
        self.queue.drain(..n);
        self.base = next;
        self.counters.delivered += n as u64;
        for (i, p) in self.queue.iter_mut().take(WINDOW).enumerate() {
            if i != 0 && mask & (1 << i) != 0 && p.sent.is_some() {
                p.received = true;
            }
        }
        Some(())
    }
}
pub struct Inbox {
    next: u32,
    mask: u64,
    pending: Box<[Option<Event>]>,
    history: VecDeque<Event>,
    pub counters: Counters,
}
impl Default for Inbox {
    fn default() -> Self {
        Self {
            next: 1,
            mask: 0,
            pending: vec![None; WINDOW].into_boxed_slice(),
            history: VecDeque::with_capacity(32),
            counters: Default::default(),
        }
    }
}
impl Inbox {
    pub fn latest(&self) -> Option<&Event> {
        self.history.back()
    }
    pub fn event(&self, id: u32) -> Option<&Event> {
        let index = self.latest()?.line.id.wrapping_sub(id) as usize;
        self.history
            .get(self.history.len().checked_sub(index.checked_add(1)?)?)
    }
    pub fn after(&self, id: Option<u32>) -> Option<&Event> {
        let Some(id) = id else {
            return self.history.front();
        };
        if !after(self.latest()?.line.id, id) {
            return None;
        }
        self.event(id.wrapping_add(1))
            .or_else(|| self.history.front())
    }
    pub fn receive(&mut self, p: &PacketRef<'_>) -> Option<Packet> {
        let set = p.parse(PacketKind::Events, |r| {
            let first = r.u32()?;
            let n = usize::from(r.u8()?);
            if !(1..=BATCH).contains(&n) {
                return None;
            }
            let mut set = ArrayVec::<Event, BATCH>::new();
            for offset in 0..n {
                let id = first.wrapping_add(offset as u32);
                let raw = r.u8()?;
                if raw == 7 {
                    return None;
                }
                let tone = NoticeTone::decode(raw).unwrap_or_default();
                let text: Text = r.string()?;
                if text.is_empty() {
                    return None;
                }
                let span = chat::Span::read(r, &text)?;
                set.push(Event {
                    tone,
                    line: Line { id, text },
                    span,
                });
            }
            Some(set)
        })?;
        for e in set {
            let id = e.line.id;
            let delta = id.wrapping_sub(self.next);
            if after(self.next, id) {
                self.counters.duplicates += 1;
                continue;
            }
            if delta >= WINDOW as u32 {
                self.counters.overflow += 1;
                self.counters.dropped += 1;
                continue;
            }
            if self.mask & (1 << delta) != 0 {
                self.counters.duplicates += 1;
                continue;
            }
            self.mask |= 1 << delta;
            self.pending[id as usize % WINDOW] = Some(e);
            self.counters.accepted += 1;
        }
        while self.mask & 1 != 0 {
            let e = self.pending[self.next as usize % WINDOW].take()?;
            if self.history.len() == LIMIT {
                self.history.pop_front();
                self.counters.evicted += 1;
            }
            self.history.push_back(e);
            self.counters.delivered += 1;
            self.next = self.next.wrapping_add(1);
            self.mask >>= 1;
        }
        codec::packet(PacketKind::EventsAck, p.token, |b| {
            b.u32(self.next)?;
            b.u64(self.mask)
        })
    }
}
