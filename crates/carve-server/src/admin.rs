//! Trusted authorization uses authenticated account IDs, never display names.
//! A name only selects an online subject. Grants are evaluated at use time.
use super::*;
use anyhow::bail;
use carve_db::{
    AccountId, Action, Decision, MapTier,
    admin::{Grants, Network},
};
use carve_plugins::command::Moderation;
use std::net::IpAddr;

pub(crate) struct Admin {
    pub owners: Vec<i64>,
    pub enabled: bool,
}
impl Default for Admin {
    fn default() -> Self {
        Self {
            owners: vec![],
            enabled: true,
        }
    }
}

fn now() -> i64 {
    carve_net::auth::now() as i64
}
pub(crate) fn split(s: &str) -> (&str, &str) {
    s.trim()
        .split_once(' ')
        .map_or((s.trim(), ""), |(a, b)| (a, b.trim()))
}

fn expiry(s: &str, time: i64) -> Result<Option<i64>> {
    if matches!(s, "perm" | "permanent" | "0") {
        return Ok(None);
    }
    let (n, mul) = match s.as_bytes().last() {
        Some(b's') => (&s[..s.len() - 1], 1),
        Some(b'm') => (&s[..s.len() - 1], 60),
        Some(b'h') => (&s[..s.len() - 1], 3600),
        Some(b'd') => (&s[..s.len() - 1], 86400),
        _ => (s, 60),
    };
    let duration = n
        .parse::<i64>()?
        .checked_mul(mul)
        .context("duration too long")?;
    ensure!(duration > 0, "use a positive duration or perm");
    Ok(Some(
        time.checked_add(duration).context("duration overflow")?,
    ))
}
fn account(s: &str) -> Result<AccountId> {
    let id = AccountId(s.parse()?);
    ensure!(id.0 != 0, "invalid account ID");
    Ok(id)
}

fn explicit_account(s: &str) -> Result<Option<AccountId>> {
    s.strip_prefix('@')
        .or_else(|| s.strip_prefix("account:"))
        .map(account)
        .transpose()
}

pub(crate) struct Actor {
    id: AccountId,
    grants: Grants,
}
impl Server {
    pub fn set_owners(&mut self, owners: &[i64]) -> Result<()> {
        ensure!(
            owners.len() <= 256 && owners.iter().all(|i| *i > 0),
            "owners require positive account IDs"
        );
        self.admin.owners = owners.to_vec();
        Ok(())
    }
    pub(super) fn grants(&self, actor: AccountId, local: bool, t: i64) -> Grants {
        if local {
            return Grants::OWNER;
        }
        if !self.admin.enabled || actor.0 <= 0 {
            return Grants::default();
        }
        if self.admin.owners.contains(&actor.0) {
            return Grants::OWNER;
        }
        self.host
            .access()
            .map_or_else(Grants::default, |a| a.grants(actor, t))
    }

    pub(crate) fn check_claim(
        &self,
        claim: Option<carve_net::auth::ClaimScope>,
        time: u64,
    ) -> Result<(), carve_net::RejectReason> {
        if let Some(c) = claim {
            if time >= c.exp {
                return Err(carve_net::RejectReason::AuthExpired);
            }
            if self
                .host
                .access()
                .is_some_and(|a| a.key_revoked(&c.iss, &c.kid))
            {
                return Err(carve_net::RejectReason::AuthRevoked);
            }
        }
        Ok(())
    }

    pub(super) fn check_admission(&self, id: AccountId, addr: Option<IpAddr>) -> Result<()> {
        ensure!(
            !self
                .host
                .access()
                .is_some_and(|a| a.erased(id) || a.banned(id, addr, now())),
            carve_net::RejectReason::Banned
        );
        Ok(())
    }
    pub(super) fn enforce(&mut self) {
        let t = now();
        for i in 0..self.slots.len() {
            if let Some(s) = &self.slots[i]
                && (self.check_claim(s.claim, t as u64).is_err()
                    || self.host.access().is_some_and(|a| {
                        a.erased(s.runner.id) || a.banned(s.runner.id, s.address, t)
                    }))
            {
                self.leave(i);
            }
        }
    }
    pub(super) fn can_chat(&mut self, id: usize) -> Result<()> {
        let actor = self.session(id).context("not connected")?.runner.id;
        ensure!(
            !self.host.access().is_some_and(|a| a.muted(actor, now())),
            "chat muted"
        );
        Ok(())
    }
    pub(crate) fn moderator(&mut self, slot: usize) -> Result<Actor> {
        let s = self.session(slot).context("not connected")?;
        let (id, local) = (s.runner.id, s.local_editor);
        ensure!(local || self.admin.enabled, "administration disabled");
        Ok(Actor {
            id,
            grants: self.grants(id, local, now()),
        })
    }
    pub(crate) fn moderation_target(
        &self,
        actor: &Actor,
        cmd: Moderation,
        who: &str,
    ) -> Result<Option<(usize, AccountId)>> {
        // Erasure also evicts the seat. A moderator using an explicit ID
        // should still get the sanction error after that eviction.
        if actor.grants.moderate
            && matches!(cmd, Moderation::Ban | Moderation::Mute)
            && let Some(id) = explicit_account(who)?
        {
            ensure!(
                !self.host.access().is_some_and(|a| a.erased(id)),
                "account erased"
            );
        }
        self.target(who)
    }

    pub(crate) fn target(&self, s: &str) -> Result<Option<(usize, AccountId)>> {
        ensure!(!s.is_empty(), "specify a player, #session or @account");
        if let Some(raw) = s.strip_prefix('#').or_else(|| s.strip_prefix("session:")) {
            let id = carve_net::SessionId(raw.parse().context("invalid session")?);
            ensure!(id.0 != 0, "invalid session");
            return Ok(self
                .lookup(id)
                .and_then(|i| Some((i, self.session(i)?.runner.id))));
        }
        let account = explicit_account(s)?;
        let mut found = self.slots.iter().enumerate().filter_map(|(i, slot)| {
            let r = &slot.as_ref()?.runner;
            account
                .map_or_else(|| r.name.eq_ignore_ascii_case(s), |a| a == r.id)
                .then_some((i, r.id))
        });
        let result = found.next();
        ensure!(found.next().is_none(), "ambiguous target, specify #session");
        Ok(result)
    }
    pub(super) fn refresh_authority(&mut self, id: usize) -> Result<Actor> {
        let t = now();
        let s = self.session(id).context("not connected")?;
        let (actor, local) = (s.runner.id, s.local_editor);
        let mut grants = self.grants(actor, local, t);
        if self.policy().lock_layout {
            grants.edit = false;
        }
        self.session_mut(id)
            .context("not connected")?
            .runner
            .set_authority(grants);
        Ok(Actor { id: actor, grants })
    }
    pub(super) fn admin_command(&mut self, id: usize, cmd: Moderation, args: &str) -> Result<()> {
        let Actor { id: actor, grants } = self.refresh_authority(id)?;
        let s = self.session(id).context("not connected")?;
        let (local, map) = (s.local_editor, s.runner.board().map);
        ensure!(self.admin.enabled || local, "administration disabled");
        let (who, args) = split(args);
        let (action, reason) = match cmd {
            Moderation::SetTier => {
                ensure!(grants.edit, "mapper permission required");
                let tier = if matches!(who, "none" | "unset") {
                    None
                } else {
                    Some(who.parse::<u8>()?)
                };
                let tier = MapTier {
                    tier,
                    provenance: format!("account {}", actor.0),
                };
                tier.validate()?;
                (
                    Action::Tier { map, tier },
                    if args.is_empty() { "map review" } else { args },
                )
            }
            Moderation::Unban => {
                ensure!(grants.admin, "administrator permission required");
                // Unban only takes an account. Retain the old #id spelling
                // for this offline-only operation.
                let target = account(
                    who.strip_prefix("account:")
                        .or_else(|| who.strip_prefix(['@', '#']))
                        .unwrap_or(who),
                )?;
                (
                    Action::Unban { target },
                    if args.is_empty() { "review" } else { args },
                )
            }
            _ => {
                let moderator = Actor { id: actor, grants };
                let (slot, target) = self
                    .moderation_target(&moderator, cmd, who)?
                    .context("player not found")?;
                let context = if cmd == Moderation::Report {
                    self.session(id).context("reporter")?.report_context(target)
                } else {
                    String::new()
                };
                self.apply_online(moderator, slot, cmd, args, context, None)?;
                self.session_mut(id)
                    .context("not connected")?
                    .runner
                    .notice(format_args!("{cmd} submitted for {who}"));
                return Ok(());
            }
        };
        ensure!(!reason.is_empty(), "provide a reason");
        self.host.admin().moderate(Decision {
            actor,
            reason: reason.into(),
            action,
        })?;
        self.session_mut(id)
            .context("not connected")?
            .runner
            .notice(format_args!("{cmd} submitted for {who}"));
        Ok(())
    }
    /// The Hub resolves a live session, then calls the same service as a
    /// standalone world. Context and target permissions come from its world.
    pub(crate) fn apply_online(
        &mut self,
        who: Actor,
        slot: usize,
        cmd: Moderation,
        args: &str,
        context: String,
        control: Option<&carve_db::hub::Control>,
    ) -> Result<()> {
        let Actor { id: actor, grants } = who;
        let t = now();
        ensure!(
            matches!(
                cmd,
                Moderation::Kick | Moderation::Mute | Moderation::Ban | Moderation::Report
            ),
            "unsupported action"
        );
        let target = self.session(slot).context("player left")?.runner.id;
        let mut kick = None;
        let (action, reason) = match cmd {
            Moderation::Report => {
                ensure!(
                    target != actor && !args.is_empty(),
                    "!report <player> <reason>"
                );
                (
                    Action::Report {
                        target,
                        chat_context: context,
                    },
                    args,
                )
            }
            _ => {
                ensure!(grants.moderate, "moderator permission required");
                let trusted = self.session(slot).is_some_and(|s| s.local_editor);
                ensure!(
                    grants.level() > self.grants(target, trusted, t).level(),
                    "protected account"
                );
                if cmd == Moderation::Kick {
                    kick = Some(slot);
                    (
                        Action::Kick { target },
                        if args.is_empty() { "kicked" } else { args },
                    )
                } else {
                    let (time, rest) = split(args);
                    let until = expiry(time, t)?;
                    if !grants.admin {
                        ensure!(
                            until.is_some_and(|v| v - t <= 86400),
                            "moderators may apply at most 24 hours"
                        );
                    }
                    if cmd == Moderation::Mute {
                        (Action::Mute { target, until }, rest)
                    } else {
                        let (word, reason) = split(rest);
                        let (network, reason) = if word == "ip" {
                            let ip = self
                                .session(slot)
                                .and_then(|s| s.address)
                                .context("no remote address")?;
                            (Some(ip.to_string().parse::<Network>()?), reason)
                        } else if let Some(raw) = word.strip_prefix("cidr=") {
                            (Some(raw.parse::<Network>()?), reason)
                        } else {
                            (None, rest)
                        };
                        if let Some(net) = network {
                            ensure!(
                                grants.admin,
                                "administrator permission required for network bans"
                            );
                            let ip = self
                                .session(slot)
                                .and_then(|s| s.address)
                                .context("no remote address")?;
                            ensure!(net.contains(ip), "network must include the selected player");
                        } else if target.unranked() {
                            bail!("guest bans require explicit ip or cidr=...");
                        }
                        (
                            Action::Ban {
                                target,
                                network,
                                until,
                            },
                            reason,
                        )
                    }
                }
            }
        };
        ensure!(!reason.is_empty(), "provide a reason");
        let decision = Decision {
            actor,
            reason: reason.into(),
            action,
        };
        if let Action::Ban { target, .. } | Action::Mute { target, .. } = decision.action {
            ensure!(
                !self.host.access().is_some_and(|a| a.erased(target)),
                "account erased"
            );
        }
        if let Some(control) = control
            && matches!(decision.action, Action::Ban { .. } | Action::Mute { .. })
        {
            control.moderate(decision)?;
        } else {
            self.host.admin().moderate(decision)?;
        }
        if let Some(slot) = kick {
            self.leave(slot);
        }
        Ok(())
    }
}
