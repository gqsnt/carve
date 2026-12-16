//! Permission checks live here, independent of client tabs and presentation.
//! Membership comes only from the trusted world, Hub or moderation services.
use super::*;
use arrayvec::ArrayVec;
use carve_db::AccountId;
use carve_net::{
    Name, SessionId, Text,
    chat::{self, Span, bit},
};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub slow_ms: u32,
    pub burst: u8,
    pub refill_ms: u32,
    pub link_level: u8,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            slow_ms: 0,
            burst: 5,
            refill_ms: 1000,
            link_level: 1,
        }
    }
}
impl Policy {
    pub fn validate(self) -> Result<()> {
        ensure!(
            (1..=16).contains(&self.burst)
                && (100..=60_000).contains(&self.refill_ms)
                && self.slow_ms <= 300_000
                && self.link_level <= 1,
            "invalid chat policy"
        );
        Ok(())
    }
}
#[derive(Clone, Copy)]
struct Stamp {
    serial: u32,
    tag: Span,
}
pub(super) struct Seat {
    pub(super) key: String,
    pub(super) level: u8,
    sub_mask: u64,
    joined: u64,
    ignored: ArrayVec<AccountId, 64>,
    refill: Instant,
    last: Option<Instant>,
    credits: u8,
    tags: [Option<Stamp>; carve_plugins::NOTICE_HISTORY],
    // History is independent of notices, which also include timer messages.
    context: std::collections::VecDeque<(u32, Envelope)>,
    evicted: u64,
}
impl Seat {
    pub(super) fn new(key: String, level: u8, policy: Policy) -> Self {
        Self {
            key,
            level,
            sub_mask: u64::MAX,
            joined: 0,
            ignored: ArrayVec::new(),
            refill: Instant::now(),
            last: None,
            credits: policy.burst,
            tags: [None; carve_plugins::NOTICE_HISTORY],
            context: Default::default(),
            evicted: 0,
        }
    }
    pub(crate) fn follow(&mut self, old: &mut Self) {
        self.sub_mask = old.sub_mask;
        self.ignored = std::mem::take(&mut old.ignored);
        self.refill = old.refill;
        self.last = old.last;
        self.credits = old.credits;
        self.context = std::mem::take(&mut old.context);
        self.evicted = old.evicted;
    }
    fn charge(&mut self, policy: Policy, now: Instant) -> Result<()> {
        let every = Duration::from_millis(u64::from(policy.refill_ms));
        let n = now.saturating_duration_since(self.refill).as_millis() / every.as_millis();
        if n > 0 {
            self.credits = policy
                .burst
                .min(self.credits.saturating_add(n.min(16) as u8));
            self.refill = if n >= 16 {
                now
            } else {
                self.refill + every * n as u32
            };
        }
        ensure!(self.credits > 0, "Chat rate limit");
        ensure!(
            self.last.is_none_or(
                |t| now.saturating_duration_since(t).as_millis() >= u128::from(policy.slow_ms)
            ),
            "Chat slow mode"
        );
        self.credits -= 1;
        self.last = Some(now);
        Ok(())
    }
    fn stamp(&self, serial: u32) -> Option<Stamp> {
        self.tags[serial as usize % self.tags.len()].filter(|s| s.serial == serial)
    }
    fn toggle(&mut self, target: AccountId) -> Result<bool> {
        if let Some(i) = self.ignored.iter().position(|v| *v == target) {
            self.ignored.swap_remove(i);
            Ok(false)
        } else {
            self.ignored
                .try_push(target)
                .map_err(|_| anyhow::anyhow!("ignore list full"))?;
            Ok(true)
        }
    }
}

impl Session {
    pub fn subscribe(&mut self, mask: u64) {
        self.chat.sub_mask = chat::mandatory(mask)
    }
    pub fn subscriptions(&self) -> u64 {
        self.chat.sub_mask
    }
    pub fn span(&self, id: u32) -> Span {
        self.chat.stamp(id).map_or_else(Default::default, |s| s.tag)
    }
    fn receive_chat(&mut self, msg: &Envelope) {
        if self.chat.sub_mask & bit(msg.tag.channel) == 0
            || self.chat.ignored.contains(&msg.account)
        {
            return;
        }
        self.runner
            .notice(format_args!("{}{}{}", msg.name, chat::SEPARATOR, msg.body));
        self.tag_notice(msg.tag);
        if self.chat.context.len() == 32 {
            self.chat.context.pop_front();
            self.chat.evicted = self.chat.evicted.saturating_add(1);
        }
        self.chat
            .context
            .push_back((self.runner.notice.serial, *msg));
    }
    fn tag_notice(&mut self, tag: Span) {
        let serial = self.runner.notice.serial;
        self.chat.tags[serial as usize % carve_plugins::NOTICE_HISTORY] =
            Some(Stamp { serial, tag });
    }
    pub(crate) fn channel_notice(&mut self, channel: u8, text: &str) {
        if self.chat.sub_mask & bit(channel) != 0 {
            self.runner.notice(format_args!("{text}"));
            self.tag_notice(Span {
                channel,
                ..Default::default()
            });
        }
    }
    pub(super) fn report_context(&self, target: AccountId) -> String {
        // A server-side delivery log, not a claim about a client's display.
        // Include only this recipient's authorized messages from the subject.
        let mut lines = Vec::new();
        let mut total = 0;
        let mut omitted = 0;
        for (serial, n) in self
            .chat
            .context
            .iter()
            .rev()
            .filter(|(_, n)| n.account == target)
        {
            let line = format!(
                "{serial}\t{}\t{}\t{}\t{}\n",
                n.tag.channel, n.tag.author, n.name, n.body
            );
            if total + line.len() > 8000 || omitted != 0 {
                omitted += 1;
                continue;
            }
            total += line.len();
            lines.push(line);
        }
        let mut out = format!(
            "CTX1 source=authorized scope=recipient window=32 evicted={} byte_omitted={omitted} included={}\n",
            self.chat.evicted,
            lines.len()
        );
        for line in lines.into_iter().rev() {
            out.push_str(&line);
        }
        out
    }
    pub(crate) fn unambiguous(&self, who: &str) -> bool {
        if let Some(id) = who.strip_prefix('#') {
            return id.parse::<u32>().ok() == Some(self.session.0);
        }
        self.runner.name.eq_ignore_ascii_case(who)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Intent {
    to: Destination,
    text: Text,
}
#[derive(Clone, Copy)]
enum Destination {
    Ignore(Name),
    Speak { channel: u8, target: Option<Name> },
}
fn split(text: &str) -> (&str, &str) {
    text.split_once(char::is_whitespace)
        .map_or((text, ""), |(op, a)| (op, a.trim()))
}
impl Intent {
    pub fn parse(line: &str) -> Result<Option<Self>> {
        let say = line.strip_prefix("say ");
        let words = say.unwrap_or(line).trim();
        if words.starts_with('!') {
            return Ok(None);
        }
        let (op, body) = split(words);
        let who = |s: &str| {
            Name::from(s)
                .ok()
                .filter(|w| !w.is_empty())
                .context("specify name or #session")
        };
        let (channel, target, body) = match op {
            "/ignore" => {
                return Ok(Some(Self {
                    to: Destination::Ignore(who(body)?),
                    text: Text::new(),
                }));
            }
            "/pm" => {
                let (target, msg) = split(body);
                (chat::DIRECT, Some(who(target)?), msg)
            }
            "/world" => (chat::WORLD, None, body),
            "/hub" => (chat::HUB, None, body),
            "/p" => (chat::PARTY, None, body),
            "/staff" | "/admin" => (chat::STAFF, None, body),
            _ if say.is_some() && !words.starts_with('/') => (chat::WORLD, None, words),
            _ => return Ok(None),
        };
        ensure!(chat::clean(body), "empty or hidden chat text");
        Ok(Some(Self {
            to: Destination::Speak { channel, target },
            text: Text::from(body).ok().context("message too long")?,
        }))
    }
    pub(super) fn target(&self) -> Option<&str> {
        match &self.to {
            Destination::Ignore(who)
            | Destination::Speak {
                target: Some(who), ..
            } => Some(who.as_str()),
            _ => None,
        }
    }
}
#[derive(Clone, Copy)]
pub(super) struct Envelope {
    tag: Span,
    account: AccountId,
    name: Name,
    body: Text,
    epoch: u32,
    target: Option<SessionId>,
    party: [SessionId; 4],
}
impl Envelope {
    fn legal(&self, epoch: u32, s: &Session, staff: bool) -> bool {
        let id = s.session;
        let here = self.epoch == epoch;
        match self.tag.channel {
            chat::WORLD => here,
            chat::HUB => true,
            chat::PARTY => id == self.tag.author || self.party.contains(&id),
            chat::DIRECT => id == self.tag.author || self.target == Some(id),
            chat::STAFF => staff,
            ch @ 16..=63 => here && (s.chat.joined & bit(ch)) != 0,
            _ => false,
        }
    }
}
impl MapWorld {
    /// These three methods form the trusted plugin-side boundary. Neither
    /// leasing nor group membership is exposed to UserCmd or chat text.
    pub fn lease_channel(&mut self, name: &str) -> Result<u8> {
        self.channels.lease(name)
    }
    pub fn plugin_member(&mut self, slot: usize, name: &str, member: bool) -> Result<()> {
        let ch = self
            .channels
            .resolve(name)
            .filter(|v| *v >= chat::FIRST_PLUGIN)
            .context("not a plugin stream")?;
        let s = self.session_mut(slot).context("runner")?;
        if member {
            s.chat.joined |= bit(ch)
        } else {
            s.chat.joined &= !bit(ch)
        }
        Ok(())
    }
    pub fn plugin_chat(&mut self, slot: usize, name: &str, body: &str) -> Result<()> {
        let channel = self
            .channels
            .resolve(name)
            .filter(|v| *v >= chat::FIRST_PLUGIN)
            .context("plugin channel")?;
        let body = Text::from(body)
            .ok()
            .filter(|v| chat::clean(v))
            .context("invalid message")?;
        if let Some(msg) = self.authorize(
            slot,
            Intent {
                to: Destination::Speak {
                    channel,
                    target: None,
                },
                text: body,
            },
            None,
            Instant::now(),
        )? {
            self.deliver(&msg)
        }
        Ok(())
    }
    pub fn set_chat_policy(&mut self, policy: Policy) -> Result<()> {
        policy.validate()?;
        self.chat_policy = policy;
        Ok(())
    }
    pub(super) fn find_chat(&self, who: &str) -> Option<(SessionId, AccountId)> {
        let mut matches = self.slots.iter().flatten().filter(|s| s.unambiguous(who));
        let s = matches.next()?;
        matches.next().is_none().then_some((s.session, s.runner.id))
    }
    pub(super) fn chat_command(&mut self, slot: usize, text: &str) -> Result<bool> {
        let Some(intent) = Intent::parse(text)? else {
            return Ok(false);
        };
        if !matches!(
            intent.to,
            Destination::Speak {
                channel: chat::WORLD,
                ..
            }
        ) && self.hub_requests.is_some()
        {
            self.route_chat(slot, intent)?;
            return Ok(true);
        }
        let target = intent
            .target()
            .map(|name| self.find_chat(name).context("player unavailable"))
            .transpose()?;
        if let Some(msg) = self.authorize(slot, intent, target, Instant::now())? {
            self.deliver(&msg)
        }
        Ok(true)
    }
    fn staff(&mut self, i: usize) -> bool {
        let Some(s) = self.session(i) else {
            return false;
        };
        self.grants(s.runner.id, s.local_editor, carve_net::auth::now() as i64)
            .moderate
    }
    pub(super) fn authorize(
        &mut self,
        i: usize,
        intent: Intent,
        target: Option<(SessionId, AccountId)>,
        now: Instant,
    ) -> Result<Option<Envelope>> {
        if let Destination::Ignore(who) = intent.to {
            let s = self.session_mut(i).context("runner")?;
            let (_, other) = target.context("player unavailable")?;
            ensure!(other != s.runner.id, "cannot ignore yourself");
            let action = if s.chat.toggle(other)? {
                "Ignoring"
            } else {
                "Listening to"
            };
            s.runner.notice(format_args!("{action} {who}"));
            return Ok(None);
        }
        let body = intent.text;
        let Destination::Speak { channel, .. } = intent.to else {
            return Ok(None);
        };
        self.can_chat(i)?;
        ensure!(channel != chat::STAFF || self.staff(i), "staff only");
        let policy = self.chat_policy;
        let epoch = self.world_epoch;
        let s = self.session_mut(i).context("runner")?;
        match channel {
            chat::PARTY => ensure!(s.party.iter().any(|id| id.0 != 0), "join a party first"),
            chat::DIRECT => ensure!(target.is_some(), "player unavailable"),
            chat::WORLD | chat::HUB | chat::STAFF => {}
            c @ 16..=63 => ensure!(s.chat.joined & bit(c) != 0, "not a channel member"),
            _ => anyhow::bail!("restricted channel"),
        }
        let name = Name::from(&s.runner.name).ok().context("invalid name")?;
        ensure!(
            name.len() + chat::SEPARATOR.len() + body.len() <= carve_net::TEXT,
            "chat message too long"
        );
        s.chat.charge(policy, now)?;
        ensure!(
            s.chat.level >= policy.link_level || !chat::link(&body),
            "links require a verified account"
        );
        Ok(Some(Envelope {
            account: s.runner.id,
            name,
            body,
            epoch,
            party: s.party,
            target: target.map(|p| p.0),
            tag: Span {
                channel,
                author: s.session,
                name_len: name.len() as u8,
            },
        }))
    }
    pub(super) fn deliver(&mut self, msg: &Envelope) {
        for i in 0..self.slots.len() {
            let staff = msg.tag.channel == chat::STAFF && self.staff(i);
            let epoch = self.world_epoch;
            if let Some(s) = self.session_mut(i)
                && msg.legal(epoch, s, staff)
            {
                s.receive_chat(msg)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refill_slow_mode_and_transfer_keep_one_budget() -> Result<()> {
        let p = Policy {
            slow_ms: 250,
            burst: 2,
            ..Default::default()
        };
        let mut a = Seat::new("one".into(), 0, p);
        let at = a.refill;
        let t = |ms| at + Duration::from_millis(ms);
        a.charge(p, at)?;
        assert!(a.charge(p, t(249)).is_err());
        a.charge(p, t(250))?;
        let mut b = Seat::new("one".into(), 0, p);
        b.follow(&mut a);
        assert!(b.charge(p, t(999)).is_err());
        b.charge(p, t(1000))?;
        assert!(b.charge(p, t(1999)).is_err());
        b.charge(p, t(100_000))?;
        b.charge(p, t(100_250))?;
        assert!(b.charge(p, t(100_500)).is_err());
        Ok(())
    }
}
