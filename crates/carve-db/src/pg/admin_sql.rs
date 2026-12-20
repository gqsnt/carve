use super::*;
use crate::admin::Ban;

pub(super) fn read(tx: &mut Transaction<'_>) -> Result<Access> {
    let mut access = Access::default();
    for r in tx.query(
        "SELECT account_id,expires_at FROM account_entitlements WHERE tag='vip'",
        &[],
    )? {
        access.vip.insert(AccountId(r.try_get(0)?), r.try_get(1)?);
    }
    for r in tx.query("SELECT account_id,role,expires FROM roles", &[])? {
        access
            .roles
            .entry(AccountId(r.try_get(0)?))
            .or_default()
            .push((r.try_get::<_, &str>(1)?.parse()?, r.try_get(2)?));
    }
    for r in tx.query("SELECT account_id,expires FROM mutes WHERE expires IS NULL OR expires>extract(epoch FROM now())",&[])?{
        access.mutes.insert(AccountId(r.try_get(0)?),r.try_get(1)?);
    }
    for r in tx.query("SELECT account_id,network,expires FROM bans WHERE revoked IS NULL AND (expires IS NULL OR expires>extract(epoch FROM now()))",&[])?{
        access.bans.push(Ban{target:r.try_get::<_,Option<i64>>(0)?.map(AccountId),network:r.try_get::<_,Option<&str>>(1)?.map(str::parse).transpose()?,until:r.try_get(2)?});
    }
    for r in tx.query("SELECT issuer,kid FROM revoked_keys", &[])? {
        access
            .revoked_keys
            .entry(r.try_get(0)?)
            .or_default()
            .insert(r.try_get(1)?);
    }
    for row in tx.query("SELECT account_id FROM erased_accounts", &[])? {
        access.erased.insert(AccountId(row.try_get(0)?));
    }
    Ok(access)
}
pub(super) fn apply(store: &mut PgStore, d: Decision) -> Result<()> {
    d.validate()?;
    let mut tx = transaction(&mut store.sql)?;
    match &d.action {
        Action::Kick { .. } | Action::Report { .. } => {}
        Action::Ban { .. } | Action::Mute { .. } => authority::Tx::Pg(&mut tx).sanction(&d)?,
        Action::Unban { target } => {
            ensure!(tx.execute("UPDATE bans SET revoked=extract(epoch FROM now())::bigint WHERE account_id=$1 AND revoked IS NULL",&[&target.0])?>0,"no active ban");
        }
        Action::Tier { map, tier } => {
            authority::Tx::Pg(&mut tx).publish(publication::CATALOG, 0)?;
            tx.execute("INSERT INTO map_tiers VALUES($1,$2,$3) ON CONFLICT(map) DO UPDATE SET tier=excluded.tier,provenance=excluded.provenance",&[&map.0,&tier.tier.map(i32::from),&tier.provenance])?;
        }
        Action::Edit { map, zones } => write_zones(&mut tx, *map, zones)?,
    }
    if let Action::Edit { map, .. } | Action::Tier { map, .. } = d.action {
        authority::Tx::Pg(&mut tx).publish(publication::RULES, map.0)?;
    }
    authority::Tx::Pg(&mut tx).decision(&d)?;
    tx.commit()?;
    Ok(())
}
