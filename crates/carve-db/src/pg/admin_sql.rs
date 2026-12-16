use super::*;
use crate::admin::Ban;

pub(super) fn read(tx: &mut Transaction<'_>) -> Result<Access> {
    let mut access = Access::default();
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
    Ok(access)
}
pub(super) fn apply(store: &mut Store, d: Decision) -> Result<()> {
    d.validate()?;
    let evidence = d.evidence(Some(&store.blobs))?;
    let mut tx = transaction(&mut store.sql)?;
    match &d.action {
        Action::Kick { .. } => {}
        Action::Ban {
            target,
            network,
            until,
        } => {
            tx.execute(
                "INSERT INTO bans(account_id,network,expires,reason) VALUES($1,$2,$3,$4)",
                &[&target.0, &network.map(|n| n.to_string()), until, &d.reason],
            )?;
        }
        Action::Unban { target } => {
            ensure!(tx.execute("UPDATE bans SET revoked=extract(epoch FROM now())::bigint WHERE account_id=$1 AND revoked IS NULL",&[&target.0])?>0,"no active ban");
        }
        Action::Mute { target, until } => {
            if target.unranked() {
                tx.execute("INSERT INTO players(id,display_name) VALUES($1,'guest') ON CONFLICT DO NOTHING",&[&target.0])?;
            }
            tx.execute("INSERT INTO mutes VALUES($1,$2,$3) ON CONFLICT(account_id) DO UPDATE SET expires=excluded.expires,reason=excluded.reason",&[&target.0,until,&d.reason])?;
        }
        Action::Report {
            target,
            chat_context,
            ..
        } => {
            let ev = evidence.as_ref().context("missing report")?;
            let id=tx.query_one("INSERT INTO reports(reporter,account_id,reason,cin_sha256,chat_context) VALUES($1,$2,$3,$4,$5) RETURNING id",
                &[&d.actor.0,&target.0,&d.reason,&ev.cin.as_slice(),chat_context])?.try_get(0)?;
            authority::Tx::Pg(&mut tx).pin(ev, Some(id), None)?;
        }
        Action::Flag { tick, kind, .. } => {
            let ev = evidence.as_ref().context("missing flag")?;
            let id=tx.query_one("INSERT INTO anticheat_flags(account_id,kind,tick,cin_sha256) VALUES($1,$2,$3,$4) RETURNING id",
                &[&d.actor.0,kind,&i64::from(*tick),&ev.cin.as_slice()])?.try_get(0)?;
            authority::Tx::Pg(&mut tx).pin(ev, None, Some(id))?;
        }
        Action::Tier { map, tier } => {
            tx.execute("INSERT INTO map_tiers VALUES($1,$2,$3) ON CONFLICT(map) DO UPDATE SET tier=excluded.tier,provenance=excluded.provenance",&[&map.0,&tier.tier.map(i32::from),&tier.provenance])?;
        }
        Action::Edit { map, zones } => write_zones(&mut tx, *map, zones)?,
    }
    authority::Tx::Pg(&mut tx).decision(&d)?;
    tx.commit()?;
    Ok(())
}
