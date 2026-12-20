use super::*;
use carve_sim::{
    Bounds, Vec3,
    game::{Pose, ZoneMeta},
};
use postgres::Row;
use std::collections::BTreeMap;

fn kind(r: &Row) -> Result<ZoneKind> {
    ZoneKind::from_wire_id(r.try_get::<_, i32>("kind")?.try_into()?).context("invalid zone kind")
}
pub(crate) fn zone(r: &Row) -> Result<Zone> {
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
    p: &mut Projection,
    scope: Refresh,
    catalog: &[String],
    blobs: Option<&FileBlobStore>,
) -> Result<()> {
    use std::sync::Arc;
    match scope{
        Refresh::Policy=>p.access=Arc::new(admin_sql::read(tx)?),
        Refresh::Name(id)=>{
            let name:String=tx.query_one("SELECT display_name FROM players WHERE id=$1",&[&id.0])?.try_get(0)?;
            ensure!(valid_text(&name,48),"bad display name");
            Arc::make_mut(&mut p.renamed).insert(id,name);
        }
        Refresh::Rules(map)=>{
        p.tier.remove(&map);
        let mut zones=vec![];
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
        p.tier.insert(map,tier);
    }
    for r in tx.query(
        "SELECT * FROM zones WHERE map=$1 ORDER BY track,kind,number,branch LIMIT $2",
        &[&map.0, &(MAX_ZONES as i64 + 1)],
    )? {
        zones.push(zone(&r)?);
    }
    validate_zones(&zones)?;
        p.zones.insert(map,Arc::new(zones));
        }
        Refresh::Directory=>{
    for r in tx.query("SELECT p.id,i.provider,p.display_name FROM players p JOIN identities i ON i.account_id=p.id",&[])?{
        let provider:String=r.try_get(1)?;
        let name:String=r.try_get(2)?;
        ensure!(valid_text(&name,48) && valid_text(&provider,32),"invalid identity");
        Arc::make_mut(&mut p.identities).insert(AccountId(r.try_get(0)?),(provider,name));
    }
        }
        Refresh::Catalog => p.catalog = catalog_index(tx, catalog)?,
        Refresh::Completed(filter)=>{
            p.clear_completed(filter);
            for r in tx.query("SELECT DISTINCT player,style,map FROM records WHERE status<>'legacy' AND stage=0 AND track=0 AND ($1::bigint IS NULL OR map=$1)",&[&filter.map(|m|m.0)])? {
                let style = Style::from_wire_id(r.try_get::<_, i32>(1)?.try_into()?).context("invalid style")?;
                p.complete(MapId(r.try_get(2)?), AccountId(r.try_get(0)?), style);
            }
        }
        Refresh::Scores(map,after)=>{
    if after == 0 {
        let mut ids = std::collections::BTreeSet::new();
        for row in tx.query(publication::UNAVAILABLE, &[&map.0])? {
            ids.insert(RecordId(row.try_get(0)?));
        }
        p.unavailable.insert(map, Arc::new(ids));
    }
    let mut splits = BTreeMap::<RecordId, Vec<Split>>::new();
    for r in tx.query("SELECT s.* FROM splits s JOIN records r ON r.id=s.record WHERE r.map=$1 AND r.id>$2 ORDER BY record,ordinal",&[&map.0,&after])?{
        let key=RecordId(r.try_get("record")?);
        let rows=splits.entry(key).or_default();
        ensure!(rows.len()<MAX_ZONES,"too many splits");
        rows.push(split(&r)?);
    }
    let mut size = 0;
    for r in tx.query("SELECT r.*,p.display_name FROM records r JOIN players p ON p.id=r.player WHERE map=$1 AND r.id>$2 AND r.status<>'legacy' ORDER BY elapsed_ns,r.id",&[&map.0,&after])?{
        let record=records::read(&r)?;
        let marks=splits.remove(&record.id).unwrap_or_default();
        validate_attempt(&record.run,&marks,None)?;
        if size<4*1024*1024 && p.ghosts.len()<32 && p.board(record.run.board).first().is_none_or(|old|record.run.elapsed_ns<old.run.elapsed_ns)
            && let Some(data)=r.try_get::<_,Option<&[u8]>>("cgh_sha256")?
            && let Some(blobs)=blobs
            && let Ok(Some(frames))=blobs.get(Blob{kind:Kind::Ghost,sha256:hash(data)?}) {
            size+=frames.len();
            p.remember(record.id,frames);
        }
        p.add(record,marks);
    }
        }
    }
    Ok(())
}

fn catalog_index(tx: &mut Transaction<'_>, catalog: &[String]) -> Result<std::sync::Arc<[MapRow]>> {
    ensure!(catalog.len() <= 65_536, "excessive catalog");
    let mut known = BTreeMap::new();
    let folded: Vec<_> = catalog
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    for row in tx.query(
        "SELECT lower(name),current_id,tier FROM catalog LEFT JOIN map_tiers ON map=current_id WHERE lower(name)=ANY($1)",
        &[&folded],
    )? {
        let name: String = row.try_get(0)?;
        let tier=row.try_get::<_,Option<i32>>(2)?.map(u8::try_from).transpose()?;
        known.insert(name, (row.try_get::<_,Option<i64>>(1)?.map(MapId),tier));
    }
    let mut rows = Vec::with_capacity(catalog.len());
    for (name, key) in catalog.iter().zip(folded) {
        let (id, tier) = known.get(&key).copied().unwrap_or_default();
        rows.push(MapRow::new(name.clone(), id, tier)?);
    }
    Ok(MapRow::index(rows))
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
