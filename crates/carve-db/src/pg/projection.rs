use super::*;
use carve_sim::{
    Bounds, Vec3,
    game::{Pose, ZoneMeta},
};
use postgres::Row;
use std::collections::BTreeMap;

fn kind(r: &Row) -> Result<ZoneKind> {
    ZoneKind::from_code(r.try_get::<_, i32>("kind")?.try_into()?).context("invalid zone kind")
}
fn zone(r: &Row) -> Result<Zone> {
    let points: Vec<f32> = r.try_get("coords")?;
    let [x, y, z, xx, yy, zz, rest @ ..] = points.as_slice() else {
        bail!("missing zone bounds")
    };
    let bounds = Bounds::new(Vec3::new(*x, *y, *z), Vec3::new(*xx, *yy, *zz));
    let spawn = match rest {
        [] => None,
        [x, y, z, pitch, yaw] => Some(Pose {
            position: Vec3::new(*x, *y, *z),
            pitch: *pitch,
            yaw: *yaw,
        }),
        _ => bail!("invalid spawn pose"),
    };
    let z = Zone {
        track: r.try_get::<_, i32>("track")?.try_into()?,
        kind: kind(r)?,
        number: r.try_get::<_, i32>("number")?.try_into()?,
        branch: r.try_get::<_, i32>("branch")?.try_into()?,
        brush: r.try_get::<_, i32>("brush")?.try_into()?,
        bounds,
        spawn,
        speed_limit: r.try_get("timer_limit")?,
        meta: ZoneMeta {
            source_id: r.try_get::<_, i64>("source_id")?.try_into()?,
            target: r
                .try_get::<_, &str>("target")?
                .try_into()
                .ok()
                .context("zone target too long")?,
            phys_clamp: r.try_get("phys_clamp")?,
        },
    };
    z.validate()?;
    Ok(z)
}

pub(super) fn load(
    tx: &mut Transaction<'_>,
    map: MapId,
    catalog: &[String],
    blobs: &FileBlobStore,
) -> Result<Projection> {
    let mut p = Projection {
        access: admin_sql::read(tx)?,
        ..Default::default()
    };
    if let Some(row) = tx.query_opt(
        "SELECT tier,provenance FROM map_tiers WHERE map=$1",
        &[&map.0],
    )? {
        let tier = MapTier {
            tier: row
                .try_get::<_, Option<i32>>(0)?
                .map(u8::try_from)
                .transpose()?,
            provenance: row.try_get(1)?,
        };
        tier.validate()?;
        p.tier = Some(tier);
    }
    for r in tx.query(
        "SELECT * FROM zones WHERE map=$1 ORDER BY track,kind,number,branch LIMIT $2",
        &[&map.0, &(MAX_ZONES as i64 + 1)],
    )? {
        p.zones.push(zone(&r)?);
    }
    validate_zones(&p.zones)?;
    for r in tx.query("SELECT p.id,i.provider,p.display_name FROM players p JOIN identities i ON i.account_id=p.id",&[])?{
        let provider:String=r.try_get(1)?;
        let name:String=r.try_get(2)?;
        ensure!(valid_text(&name,48) && valid_text(&provider,32),"invalid identity");
        p.identities.insert(AccountId(r.try_get(0)?),(provider,name));
    }
    let mut known = BTreeMap::new();
    for row in tx.query(
        "SELECT name,current_id FROM catalog WHERE name=ANY($1)",
        &[&catalog],
    )? {
        known.insert(row.try_get::<_, String>(0)?, MapId(row.try_get(1)?));
    }
    for name in catalog {
        p.catalog.push((name.clone(), known.get(name).copied()));
    }
    for r in tx.query(
        "SELECT DISTINCT player,style,map FROM records WHERE status<>'legacy' AND stage=0 AND track=0",
        &[],
    )? {
        p.completed.insert((
            AccountId(r.try_get(0)?),
            r.try_get::<_, i32>(1)?.try_into()?,
            MapId(r.try_get(2)?),
        ));
    }
    let mut splits = BTreeMap::<RecordId, Vec<Split>>::new();
    for r in tx.query("SELECT s.* FROM splits s JOIN records r ON r.id=s.record WHERE r.map=$1 ORDER BY record,ordinal",&[&map.0])?{
        let key=RecordId(r.try_get("record")?);
        let rows=splits.entry(key).or_default();
        ensure!(rows.len()<MAX_ZONES,"too many splits");
        rows.push(split(&r)?);
    }
    let mut size = 0;
    for r in tx.query("SELECT r.*,p.display_name FROM records r JOIN players p ON p.id=r.player WHERE map=$1 AND r.status<>'legacy' ORDER BY elapsed_ns,r.id",&[&map.0])?{
        let record=records::read(&r)?;
        let marks=splits.remove(&record.id).unwrap_or_default();
        validate_attempt(record.run,&marks,None)?;
        if size<4*1024*1024 && p.ghosts.len()<32 && !p.boards.contains_key(&record.run.board)
            && let Some(data)=r.try_get::<_,Option<&[u8]>>("cgh_sha256")?
            && let Ok(Some(frames))=blobs.get(Blob{kind:Kind::Ghost,sha256:hash(data)?}) {
            size+=frames.len();
            p.remember(record.id,frames);
        }
        p.add(record,marks);
    }
    Ok(p)
}

pub(crate) fn split(r: &Row) -> Result<Split> {
    Ok(Split {
        kind: kind(r)?,
        number: r.try_get::<_, i32>("number")?.try_into()?,
        tick: r.try_get::<_, i64>("tick")?.try_into()?,
        elapsed_ns: r.try_get::<_, i64>("elapsed_ns")?.try_into()?,
        speed: r
            .try_get::<_, Option<i64>>("speed")?
            .map(u32::try_from)
            .transpose()?,
    })
}
