//! Trusted authorization uses authenticated account IDs, never display names.
//! A name only selects an online subject. Grants are evaluated at use time.
use super::*;
use anyhow::bail;
use carve_db::{
    AccountId, Action, Decision, MapTier,
    admin::{Grants, Network},
};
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
    pub(super) fn grants(&mut self, actor: AccountId, local: bool, t: i64) -> Grants {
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
            .storage()
            .access()
            .map_or_else(Grants::default, |a| a.grants(actor, t))
    }

    pub(super) fn check_admission(&mut self, id: AccountId, addr: Option<IpAddr>) -> Result<()> {
        ensure!(
            !self
                .host
                .storage()
                .access()
                .is_some_and(|a| a.banned(id, addr, now())),
            "account or network banned"
        );
        Ok(())
    }
    pub(super) fn enforce(&mut self) {
        let t = now();
        for i in 0..self.slots.len() {
            if let Some(s) = &self.slots[i]
                && self
                    .host
                    .storage()
                    .access()
                    .is_some_and(|a| a.banned(s.runner.id, s.address, t))
            {
                self.leave(i);
            }
        }
    }
    pub(super) fn can_chat(&mut self, id: usize) -> Result<()> {
        let actor = self.session(id).context("not connected")?.runner.id;
        ensure!(
            !self
                .host
                .storage()
                .access()
                .is_some_and(|a| a.muted(actor, now())),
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
    pub(crate) fn target(&self, s: &str) -> Result<Option<(usize, AccountId)>> {
        ensure!(!s.is_empty(), "specify a player, #session or @account");
        if let Some(raw) = s.strip_prefix('#').or_else(|| s.strip_prefix("session:")) {
            let id = carve_net::SessionId(raw.parse().context("invalid session")?);
            ensure!(id.0 != 0, "invalid session");
            return Ok(self
                .lookup(id)
                .and_then(|i| Some((i, self.session(i)?.runner.id))));
        }
        let account = s
            .strip_prefix('@')
            .or_else(|| s.strip_prefix("account:"))
            .map(account)
            .transpose()?;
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
    pub(super) fn admin_command(&mut self, id: usize, line: &str) -> Result<bool> {
        let t = now();
        let s = self.session(id).context("not connected")?;
        let (actor, local, map) = (s.runner.id, s.local_editor, s.runner.board().map);
        let grants = self.grants(actor, local, t);
        self.session_mut(id)
            .context("not connected")?
            .runner
            .set_authority(grants);
        let (cmd, args) = split(line.trim_start_matches(['!', '/']));
        let mut lower = carve_net::Text::from(cmd)
            .ok()
            .context("command too long")?;
        lower.make_ascii_lowercase();
        let cmd = lower.strip_prefix("sm_").unwrap_or(&lower);
        if !matches!(
            cmd,
            "kick" | "ban" | "unban" | "mute" | "report" | "settier"
        ) {
            return Ok(false);
        }
        ensure!(self.admin.enabled || local, "administration disabled");
        let (who, args) = split(args);
        let (action, reason) = match cmd {
            "settier" => {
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
            "unban" => {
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
                let (slot, target) = self.target(who)?.context("player not found")?;
                let context = if cmd == "report" {
                    self.session(id).context("reporter")?.report_context(target)
                } else {
                    String::new()
                };
                self.apply_online(Actor { id: actor, grants }, slot, cmd, args, context, None)?;
                self.session_mut(id)
                    .context("not connected")?
                    .runner
                    .notice(format_args!("{cmd} submitted for {who}"));
                return Ok(true);
            }
        };
        ensure!(!reason.is_empty(), "provide a reason");
        self.host.storage().moderate(Decision {
            actor,
            reason: reason.into(),
            action,
        })?;
        self.session_mut(id)
            .context("not connected")?
            .runner
            .notice(format_args!("{cmd} submitted for {who}"));
        Ok(true)
    }
    /// The Hub resolves a live session, then calls the same service as a
    /// standalone world. Evidence and target permissions come from its world.
    pub(crate) fn apply_online(
        &mut self,
        who: Actor,
        slot: usize,
        cmd: &str,
        args: &str,
        context: String,
        control: Option<&carve_db::hub::Control>,
    ) -> Result<()> {
        let Actor { id: actor, grants } = who;
        let t = now();
        ensure!(
            matches!(cmd, "kick" | "mute" | "ban" | "report"),
            "unsupported action"
        );
        let target = self.session(slot).context("player left")?.runner.id;
        let mut kick = None;
        let (action, reason) = match cmd {
            "report" => {
                ensure!(
                    target != actor && !args.is_empty(),
                    "!report <player> <reason>"
                );
                let subject = self.session(slot).context("missing target")?;
                let evidence = subject.runner.evidence()?;
                (
                    Action::Report {
                        target,
                        chat_context: context,
                        evidence,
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
                if cmd == "kick" {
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
                    if cmd == "mute" {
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
        if let Some(control) = control
            && matches!(decision.action, Action::Ban { .. } | Action::Mute { .. })
        {
            control.moderate(decision)?;
        } else {
            self.host.storage().moderate(decision)?;
        }
        if let Some(slot) = kick {
            self.leave(slot);
        }
        Ok(())
    }
}
