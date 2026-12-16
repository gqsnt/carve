use super::*;
use postgres::Row;

pub(super) fn read(row: &Row) -> Result<Record> {
    let id = RecordId(row.try_get("id")?);
    let b = Board {
        sim_version: SimVersion::parse(row.try_get("sim_version")?)
            .context("unknown simulation profile")?,
        map: MapId(row.try_get("map")?),
        content: ContentIdentity {
            map_sha256: hash(row.try_get("map_sha256")?)?,
            supplement_sha256: hash(row.try_get("supplement_sha256")?)?,
        },
        rules: hash(row.try_get("rules_sha256")?)?,
        track: row.try_get::<_, i32>("track")?.try_into()?,
        stage: row.try_get::<_, i32>("stage")?.try_into()?,
        style: *Style::ALL
            .get(usize::try_from(row.try_get::<_, i32>("style")?)?)
            .context("unknown style")?,
    };
    let tick = row.try_get::<_, i64>("tick_ns")?;
    let run = Run {
        board: b,
        player: AccountId(row.try_get("player")?),
        rate: TickRate::ALL
            .into_iter()
            .find(|r| r.interval().as_nanos() as i64 == tick)
            .context("invalid tick interval")?,
        ticks: row.try_get::<_, i64>("ticks")?.try_into()?,
        elapsed_ns: row.try_get::<_, i64>("elapsed_ns")?.try_into()?,
        jumps: row.try_get::<_, i64>("jumps")?.try_into()?,
        strafes: row.try_get::<_, i64>("strafes")?.try_into()?,
        sync: row.try_get::<_, i32>("sync")?.try_into()?,
        finish_speed: row
            .try_get::<_, Option<i64>>("finish_speed")?
            .map(u32::try_from)
            .transpose()?,
    };
    run.validate()?;
    let name: String = row.try_get("display_name")?;
    ensure!(valid_text(&name, 48), "invalid player name");
    Ok(Record { id, name, run })
}
fn best(tx: &mut Transaction<'_>, b: Board, player: Option<PlayerId>) -> Result<Option<Record>> {
    tx.query_opt("SELECT r.*,p.display_name FROM records r JOIN players p ON p.id=r.player
        WHERE map=$1 AND map_sha256=$2 AND supplement_sha256=$3 AND rules_sha256=$4 AND track=$5 AND stage=$6 AND style=$7
        AND sim_version=$9 AND ($8::bigint IS NULL OR player=$8) ORDER BY elapsed_ns,r.id LIMIT 1",&[
        &b.map.0,&b.content.map_sha256.as_slice(),&b.content.supplement_sha256.as_slice(),&b.rules.as_slice(),
        &i32::from(b.track),&i32::from(b.stage),&(b.style as i32),&player.map(|p|p.0),&b.sim_version.name()
    ])?.as_ref().map(read).transpose()
}
pub(super) fn pin_revision(
    tx: &mut Transaction<'_>,
    blobs: &FileBlobStore,
    c: ContentIdentity,
) -> Result<()> {
    if let Some(row) = tx.query_opt(
        "SELECT revision_sha256 FROM sim_revisions WHERE map_sha256=$1 AND supplement_sha256=$2",
        &[&c.map_sha256.as_slice(), &c.supplement_sha256.as_slice()],
    )? && blobs
        .path(Blob {
            kind: Kind::Simulation,
            sha256: hash(row.try_get(0)?)?,
        })
        .is_file()
    {
        return Ok(());
    }
    if let Some(digest) = blobs.pin(c)? {
        tx.execute("INSERT INTO sim_revisions VALUES($1,$2,$3) ON CONFLICT(map_sha256,supplement_sha256) DO UPDATE SET revision_sha256=excluded.revision_sha256",&[&c.map_sha256.as_slice(),&c.supplement_sha256.as_slice(),&digest.as_slice()])?;
    }
    Ok(())
}
pub(super) fn insert(
    tx: &mut Transaction<'_>,
    blobs: &FileBlobStore,
    attempt: &Submission,
) -> Result<Outcome> {
    let run = attempt.run;
    validate_attempt(run, &attempt.splits, attempt.replay.as_deref())?;
    let b = run.board;
    let old = best(tx, b, Some(run.player))?;
    let world = best(tx, b, None)?;
    let mut cgh = None;
    let mut cin = None;
    let elapsed = i64::try_from(run.elapsed_ns)?;
    if old
        .as_ref()
        .is_none_or(|r| run.elapsed_ns < r.run.elapsed_ns)
    {
        if let Some(frames) = &attempt.replay {
            cgh = Some(blobs.put(Kind::Ghost, frames)?.sha256);
        }
        if let Some(inputs) = &attempt.inputs {
            let ahead:i64=tx.query_one("SELECT count(*) FROM records WHERE map=$1 AND map_sha256=$2 AND supplement_sha256=$3 AND rules_sha256=$4 AND track=$5 AND stage=$6 AND style=$7 AND elapsed_ns<=$8 AND sim_version=$9",&[
                &b.map.0,&b.content.map_sha256.as_slice(),&b.content.supplement_sha256.as_slice(),&b.rules.as_slice(),&i32::from(b.track),&i32::from(b.stage),&(b.style as i32),&elapsed,&b.sim_version.name()])?.try_get(0)?;
            if ahead < 10 {
                cin = Some(blobs.put(Kind::Inputs, &blob::pack_inputs(inputs)?)?.sha256);
                pin_revision(tx, blobs, b.content)?;
            }
        }
    }
    let id=RecordId(tx.query_one("INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,finish_speed,cgh_sha256,cin_sha256,sim_version)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18) RETURNING id",
           &[&b.map.0,&b.content.map_sha256.as_slice(),&b.content.supplement_sha256.as_slice(),&b.rules.as_slice(),
              &i32::from(b.track),&i32::from(b.stage),&(b.style as i32),&run.player.0,&(run.rate.interval().as_nanos() as i64),
              &i64::from(run.ticks),&elapsed,&i64::from(run.jumps),&i64::from(run.strafes),&i32::from(run.sync),&run.finish_speed.map(i64::from),
              &cgh.as_ref().map(Hash::as_slice),&cin.as_ref().map(Hash::as_slice),&b.sim_version.name()])?.try_get(0)?);
    if !attempt.splits.is_empty() {
        let add = tx.prepare("INSERT INTO splits VALUES($1,$2,$3,$4,$5,$6,$7)")?;
        for (i, s) in attempt.splits.iter().enumerate() {
            tx.execute(
                &add,
                &[
                    &id.0,
                    &i32::try_from(i)?,
                    &(s.kind as i32),
                    &i32::from(s.number),
                    &i64::from(s.tick),
                    &i64::try_from(s.elapsed_ns)?,
                    &s.speed.map(i64::from),
                ],
            )?;
        }
    }
    let result = outcome(run, id, old.as_ref(), world.as_ref());
    if result.saved.is_some() {
        if let Some(previous) = old {
            tx.execute("DELETE FROM personal_bests WHERE id=$1", &[&previous.id.0])?;
        }
        tx.execute("INSERT INTO personal_bests VALUES($1)", &[&id.0])?;
    }
    Ok(result)
}
