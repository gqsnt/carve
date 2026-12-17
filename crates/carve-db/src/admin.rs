//! Typed policy data shared by both stores. Command authorization belongs to
//! the trusted game server. Extensions never receive handles to these types.
use super::*;
use anyhow::{Context, bail};
use std::{collections::BTreeMap, net::IpAddr, str::FromStr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    address: IpAddr,
    bits: u8,
}
impl FromStr for Network {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        let (addr, bits) = match s.split_once('/') {
            Some((a, b)) => (a, Some(b.parse::<u8>()?)),
            None => (s, None),
        };
        let address = addr.parse::<IpAddr>()?.to_canonical();
        let width = if address.is_ipv4() { 32 } else { 128 };
        let bits = bits.unwrap_or(width);
        ensure!(bits <= width, "invalid IP network");
        Ok(Self { address, bits })
    }
}
impl std::fmt::Display for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.address, self.bits)
    }
}
impl Network {
    pub fn contains(self, addr: IpAddr) -> bool {
        match (self.address, addr.to_canonical()) {
            (IpAddr::V4(a), IpAddr::V4(b)) => {
                (u32::from(a) ^ u32::from(b)).leading_zeros() >= u32::from(self.bits)
            }
            (IpAddr::V6(a), IpAddr::V6(b)) => {
                (u128::from(a) ^ u128::from(b)).leading_zeros() >= u32::from(self.bits)
            }
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Role {
    Owner,
    Admin,
    Moderator,
    ZoneMapper,
    #[default]
    Player,
}
impl FromStr for Role {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "owner" => Self::Owner,
            "admin" => Self::Admin,
            "moderator" => Self::Moderator,
            "zonemapper" => Self::ZoneMapper,
            "player" => Self::Player,
            _ => bail!("unknown role"),
        })
    }
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Grants {
    pub owner: bool,
    pub admin: bool,
    pub moderate: bool,
    pub edit: bool,
}
impl Grants {
    pub const OWNER: Self = Self {
        owner: true,
        admin: true,
        moderate: true,
        edit: true,
    };
    pub fn level(self) -> u8 {
        if self.owner {
            3
        } else if self.admin {
            2
        } else {
            u8::from(self.moderate || self.edit)
        }
    }
    fn add(&mut self, role: Role) {
        match role {
            Role::Owner => *self = Self::OWNER,
            Role::Admin => {
                self.admin = true;
                self.moderate = true;
                self.edit = true;
            }
            Role::Moderator => self.moderate = true,
            Role::ZoneMapper => self.edit = true,
            Role::Player => {}
        }
    }
}
type Expiry = Option<i64>;
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Ban {
    pub target: Option<AccountId>,
    pub network: Option<Network>,
    pub until: Expiry,
}
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Access {
    pub(crate) roles: BTreeMap<AccountId, Vec<(Role, Expiry)>>,
    pub(crate) claims: BTreeMap<AccountId, BTreeMap<String, Expiry>>,
    pub(crate) mutes: BTreeMap<AccountId, Expiry>,
    pub(crate) bans: Vec<Ban>,
}
fn active(until: Expiry, now: i64) -> bool {
    until.is_none_or(|t| t > now)
}
pub fn valid_tag(tag: &str) -> bool {
    (1..=48).contains(&tag.len())
        && tag.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
        })
}
impl Access {
    /// Admission checks wall time even when the policy cursor has not moved.
    pub fn claims(&self, id: AccountId, tag: &str, now: i64) -> bool {
        id.0 > 0
            && self
                .claims
                .get(&id)
                .and_then(|set| set.get(tag))
                .is_some_and(|&until| active(until, now))
    }
    pub fn grants(&self, id: AccountId, now: i64) -> Grants {
        let mut g = Grants::default();
        if id.0 > 0
            && let Some(entries) = self.roles.get(&id)
        {
            for &(role, expires) in entries {
                if active(expires, now) {
                    g.add(role)
                }
            }
        }
        g
    }
    pub fn banned(&self, id: AccountId, ip: Option<IpAddr>, now: i64) -> bool {
        self.bans.iter().any(|b| {
            active(b.until, now)
                && (b.target == Some(id)
                    || b.network.zip(ip).is_some_and(|(net, ip)| net.contains(ip)))
        })
    }
    pub fn muted(&self, id: AccountId, now: i64) -> bool {
        self.mutes.get(&id).is_some_and(|&until| active(until, now))
    }
    pub(crate) fn apply(&mut self, what: &Action) {
        match *what {
            Action::Ban {
                target,
                network,
                until,
            } => self.bans.push(Ban {
                target: Some(target),
                network,
                until,
            }),
            Action::Unban { target } => self.bans.retain(|b| b.target != Some(target)),
            Action::Mute { target, until } => {
                self.mutes.insert(target, until);
            }
            _ => {}
        }
    }
}

/// Borrow capture pages directly. Flatten only when creating a durable
/// record or leasing an evidence buffer.
#[derive(Clone, Copy)]
pub struct Fragmented<'a> {
    pub blocks: &'a [Vec<u8>],
    pub tail: &'a [u8],
    pub skip: usize,
}
impl Fragmented<'_> {
    pub fn len(self) -> usize {
        (self.blocks.iter().map(Vec::len).sum::<usize>() + self.tail.len())
            .saturating_sub(self.skip)
    }
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }
    pub fn append(self, dst: &mut Vec<u8>) {
        let mut skip = self.skip;
        for data in self
            .blocks
            .iter()
            .map(Vec::as_slice)
            .chain(std::iter::once(self.tail))
        {
            if skip >= data.len() {
                skip -= data.len();
                continue;
            }
            dst.extend_from_slice(&data[skip..]);
            skip = 0;
        }
    }
}

/// A borrowed range of the one command stream. No storage or additional
/// ring is maintained by a detector.
#[derive(Clone, Copy)]
pub struct EvidenceSlice<'a> {
    pub prefix: u32,
    pub visible: u32,
    pub stream: Fragmented<'a>,
}
impl EvidenceSlice<'_> {
    pub fn to_vec(self) -> Vec<u8> {
        let mut dest = Vec::with_capacity(self.stream.len() + 12);
        self.write(&mut dest);
        dest
    }
    pub(crate) fn write(self, dest: &mut Vec<u8>) {
        dest.clear();
        dest.extend_from_slice(b"EVD1");
        dest.extend_from_slice(&self.prefix.to_le_bytes());
        dest.extend_from_slice(&self.visible.to_le_bytes());
        self.stream.append(dest);
    }
}

/// A flag uses a leased buffer returned even when publication fails.
/// Ordinary explicit reports may instead own their own bytes.
pub struct Evidence {
    pub(crate) context: incident::ContextData,
    pub(crate) bytes: Vec<u8>,
    pub(crate) recycle: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
}
impl Drop for Evidence {
    fn drop(&mut self) {
        if let Some(tx) = &self.recycle {
            self.bytes.clear();
            let _ = tx.try_send(std::mem::take(&mut self.bytes));
        }
    }
}

pub struct Decision {
    pub actor: AccountId,
    pub reason: String,
    pub action: Action,
}
pub enum Action {
    Kick {
        target: AccountId,
    },
    Ban {
        target: AccountId,
        network: Option<Network>,
        until: Expiry,
    },
    Unban {
        target: AccountId,
    },
    Mute {
        target: AccountId,
        until: Expiry,
    },
    Report {
        target: AccountId,
        chat_context: String,
        evidence: Evidence,
    },
    Flag {
        kind: &'static str,
        tick: u32,
        evidence: Evidence,
    },
    Tier {
        map: MapId,
        tier: MapTier,
    },
    Edit {
        map: MapId,
        zones: Vec<Zone>,
    },
}
impl Decision {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            matches!(self.action, Action::Flag { .. }) || valid_text(&self.reason, 512),
            "provide a valid reason"
        );
        if let Action::Report { chat_context, .. } = &self.action {
            ensure!(
                chat_context.len() <= 8192 && !chat_context.contains('\0'),
                "invalid report chat"
            );
        }
        match &self.action {
            Action::Tier { tier, .. } => tier.validate()?,
            Action::Edit { zones, .. } => validate_zones(zones)?,
            Action::Report { evidence, .. } | Action::Flag { evidence, .. } => {
                ensure!(
                    evidence.bytes.starts_with(b"EVD1")
                        && (13..=MAX_REPLAY).contains(&evidence.bytes.len()),
                    "invalid evidence"
                );
            }
            _ => {}
        }
        Ok(())
    }
    pub(crate) fn evidence(
        &self,
        blobs: Option<&FileBlobStore>,
        scratch: &mut incident::Scratch,
    ) -> Result<Option<incident::Prepared>> {
        let evidence = match &self.action {
            Action::Report { evidence, .. } | Action::Flag { evidence, .. } => evidence,
            _ => return Ok(None),
        };
        let store = blobs.context("evidence requires a persistent store")?;
        Ok(Some(scratch.prepare(evidence, store)?))
    }
    pub(crate) fn audit(&self) -> (&'static str, String) {
        let reason = &self.reason;
        match &self.action {
            Action::Kick { target } => ("kick", format!("{} {reason}", target.0)),
            Action::Ban {
                target,
                network,
                until,
            } => (
                "ban",
                format!("{} {network:?} {until:?} {reason}", target.0),
            ),
            Action::Unban { target } => ("unban", format!("{} {reason}", target.0)),
            Action::Mute { target, until } => ("mute", format!("{} {until:?} {reason}", target.0)),
            Action::Report { target, .. } => ("report", format!("{} {reason}", target.0)),
            Action::Flag { kind, tick, .. } => ("flag", format!("{kind} {tick}")),
            Action::Tier { map, tier } => {
                ("settier", format!("{} {:?} {reason}", map.0, tier.tier))
            }
            Action::Edit { map, zones } => ("zone", format!("{} {} {reason}", map.0, zones.len())),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn role_expiry_and_network_boundaries() -> Result<()> {
        let mut access = Access::default();
        let actor = AccountId(17);
        access.roles.insert(
            actor,
            vec![(Role::Moderator, Some(12)), (Role::ZoneMapper, None)],
        );
        assert!(access.grants(actor, 11).moderate);
        assert!(access.grants(actor, 12).edit && !access.grants(actor, 12).moderate);
        access.apply(&Action::Ban {
            target: actor,
            until: Some(10),
            network: Some("10.2.3.15/24".parse()?),
        });
        assert!(access.banned(actor, None, 9));
        assert!(!access.banned(actor, None, 10));
        assert!(access.banned(AccountId(7), Some("::ffff:10.2.3.16".parse()?), 9));
        assert!(!access.banned(AccountId(7), Some("10.2.4.0".parse()?), 9));
        let v6: Network = "2001:db8:20::1/48".parse()?;
        assert!(v6.contains("2001:db8:20:9::2".parse()?));
        assert!(!v6.contains("2001:db8:21::2".parse()?));
        assert!("127.0.0.1/33".parse::<Network>().is_err());
        Ok(())
    }
}
