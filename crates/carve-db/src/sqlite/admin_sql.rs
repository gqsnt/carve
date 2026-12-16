use super::*;
use crate::admin::Ban;
pub(super) fn read(tx: &Connection) -> Result<Access> {
    let mut access = Access::default();
    let mut roles = tx.prepare("SELECT account_id,role,expires FROM roles")?;
    let mut rows = roles.query([])?;
    while let Some(r) = rows.next()? {
        access
            .roles
            .entry(AccountId(r.get(0)?))
            .or_default()
            .push((r.get::<_, String>(1)?.parse()?, r.get(2)?));
    }
    let mut mutes = tx.prepare(
        "SELECT account_id,expires FROM mutes WHERE expires IS NULL OR expires>unixepoch()",
    )?;
    let mut rows = mutes.query([])?;
    while let Some(r) = rows.next()? {
        access.mutes.insert(AccountId(r.get(0)?), r.get(1)?);
    }
    let mut bans=tx.prepare("SELECT account_id,network,expires FROM bans WHERE revoked IS NULL AND (expires IS NULL OR expires>unixepoch())")?;
    let mut rows = bans.query([])?;
    while let Some(r) = rows.next()? {
        access.bans.push(Ban {
            target: r.get::<_, Option<i64>>(0)?.map(AccountId),
            network: r
                .get::<_, Option<String>>(1)?
                .map(|s| s.parse())
                .transpose()?,
            until: r.get(2)?,
        });
    }
    Ok(access)
}
pub(super) fn apply(db: &mut Sqlite, d: Decision) -> Result<()> {
    d.validate()?;
    let evidence = d.evidence(db.blobs.as_ref())?;
    let tx = db
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    match &d.action {
        Action::Kick { .. } => {}
        Action::Ban {
            target,
            network,
            until,
        } => {
            tx.execute(
                "INSERT INTO bans(account_id,network,expires,reason) VALUES(?,?,?,?)",
                params![target.0, network.map(|n| n.to_string()), until, d.reason],
            )?;
        }
        Action::Unban { target } => {
            ensure!(
                tx.execute(
                    "UPDATE bans SET revoked=unixepoch() WHERE account_id=? AND revoked IS NULL",
                    [target.0]
                )? > 0,
                "no active ban"
            );
        }
        Action::Mute { target, until } => {
            if target.unranked() {
                tx.execute(
                    "INSERT OR IGNORE INTO players(id,display_name) VALUES(?,'guest')",
                    [target.0],
                )?;
            }
            tx.execute("INSERT INTO mutes VALUES(?,?,?) ON CONFLICT(account_id) DO UPDATE SET expires=excluded.expires,reason=excluded.reason",params![target.0,until,d.reason])?;
        }
        Action::Report {
            target,
            chat_context,
            ..
        } => {
            let ev = evidence.as_ref().context("missing report")?;
            tx.execute("INSERT INTO reports(reporter,account_id,reason,cin_sha256,chat_context) VALUES(?,?,?,?,?)",
                params![d.actor.0,target.0,d.reason,ev.cin,chat_context])?;
            authority::Tx::Sqlite(&tx).pin(ev, Some(tx.last_insert_rowid()), None)?;
        }
        Action::Flag { tick, kind, .. } => {
            let ev = evidence.as_ref().context("missing flag")?;
            tx.execute(
                "INSERT INTO anticheat_flags(account_id,kind,tick,cin_sha256) VALUES(?,?,?,?)",
                params![d.actor.0, kind, tick, ev.cin],
            )?;
            authority::Tx::Sqlite(&tx).pin(ev, None, Some(tx.last_insert_rowid()))?;
        }
        Action::Tier { map, tier } => {
            tx.execute("INSERT INTO map_tiers VALUES(?,?,?) ON CONFLICT(map) DO UPDATE SET tier=excluded.tier,provenance=excluded.provenance",params![map.0,tier.tier,tier.provenance])?;
        }
        Action::Edit { map, zones } => write_zones(&tx, *map, zones)?,
    }
    authority::Tx::Sqlite(&tx).decision(&d)?;
    tx.commit()?;
    Ok(())
}
