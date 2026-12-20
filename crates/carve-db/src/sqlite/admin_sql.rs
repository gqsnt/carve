use super::*;
use crate::admin::Ban;
pub(super) fn read(tx: &Connection) -> Result<Access> {
    let mut access = Access::default();
    let mut vip =
        tx.prepare("SELECT account_id,expires_at FROM account_entitlements WHERE tag='vip'")?;
    let mut rows = vip.query([])?;
    while let Some(r) = rows.next()? {
        access.vip.insert(AccountId(r.get(0)?), r.get(1)?);
    }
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
    let mut keys = tx.prepare("SELECT issuer,kid FROM revoked_keys")?;
    let mut rows = keys.query([])?;
    while let Some(r) = rows.next()? {
        access
            .revoked_keys
            .entry(r.get(0)?)
            .or_default()
            .insert(r.get(1)?);
    }
    let mut erased = tx.prepare("SELECT account_id FROM erased_accounts")?;
    let mut rows = erased.query([])?;
    while let Some(row) = rows.next()? {
        access.erased.insert(AccountId(row.get(0)?));
    }
    Ok(access)
}
pub(super) fn apply(db: &mut Sqlite, d: Decision) -> Result<()> {
    d.validate()?;
    let tx = db
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    match &d.action {
        Action::Kick { .. } | Action::Report { .. } => {}
        Action::Ban { .. } | Action::Mute { .. } => authority::Tx::Sqlite(&tx).sanction(&d)?,
        Action::Unban { target } => {
            ensure!(
                tx.execute(
                    "UPDATE bans SET revoked=unixepoch() WHERE account_id=? AND revoked IS NULL",
                    [target.0]
                )? > 0,
                "no active ban"
            );
        }
        Action::Tier { map, tier } => {
            authority::Tx::Sqlite(&tx).publish(publication::CATALOG, 0)?;
            tx.execute("INSERT INTO map_tiers VALUES(?,?,?) ON CONFLICT(map) DO UPDATE SET tier=excluded.tier,provenance=excluded.provenance",params![map.0,tier.tier,tier.provenance])?;
        }
        Action::Edit { map, zones } => write_zones(&tx, *map, zones)?,
    }
    if let Action::Edit { map, .. } | Action::Tier { map, .. } = d.action {
        authority::Tx::Sqlite(&tx).publish(publication::RULES, map.0)?;
    }
    authority::Tx::Sqlite(&tx).decision(&d)?;
    tx.commit()?;
    Ok(())
}
