use super::*;
use postgres::Row;

pub(crate) fn read(row: &Row) -> Result<Record> {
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
        style: Style::from_wire_id(row.try_get::<_, i32>("style")?.try_into()?)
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
    Ok(Record {
        id,
        name,
        run,
        provenance: Provenance::parse(row.try_get("provenance")?)?,
    })
}
// A plan belongs to one connection. Preparing outside the serialized
// region keeps statement setup out of the PB / WR critical section.
// The advisory preflight is always repeated against committed standings.
pub(super) struct Plan {
    pub lock: postgres::Statement,
    pub publish: postgres::Statement,
    hint: postgres::Statement,
    eligible: postgres::Statement,
    standings: postgres::Statement,
    append: postgres::Statement,
    split: postgres::Statement,
}
impl Plan {
    pub fn new(db: &mut Client) -> Result<Self> {
        Ok(Self {
            lock: db.prepare("SELECT pg_current_xact_id()::text FROM meta FOR UPDATE")?,
            publish: db.prepare(authority::PG_PUBLISH)?,
            hint: db.prepare(blob::PREFLIGHT)?,
            eligible: db.prepare("SELECT NOT EXISTS(SELECT 1 FROM erased_accounts WHERE account_id=$1)
                 AND NOT EXISTS(SELECT 1 FROM bans WHERE account_id=$1 AND revoked IS NULL
                 AND (expires IS NULL OR expires>extract(epoch FROM now())))")?,
            standings: db.prepare("WITH board AS NOT MATERIALIZED (
                  SELECT * FROM records WHERE map=$1 AND map_sha256=$2 AND supplement_sha256=$3
                    AND rules_sha256=$4 AND track=$5 AND stage=$6 AND style=$7 AND sim_version=$9),
                leaders AS (
                  (SELECT b.*,true mine FROM board b WHERE player=$10 ORDER BY elapsed_ns,id LIMIT 1)
                  UNION ALL (SELECT b.*,false FROM board b ORDER BY elapsed_ns,id LIMIT 1))
              SELECT l.*,p.display_name,
                  (SELECT COUNT(*) FROM (SELECT 1 FROM board WHERE elapsed_ns<=$8 LIMIT $11) AS ranks) ahead
              FROM leaders l JOIN players p ON p.id=l.player")?,
            append: db.prepare("WITH attempt AS (
                  INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,tick_ns,
                       ticks,elapsed_ns,jumps,strafes,sync,finish_speed,cgh_sha256,cin_sha256,sim_version,status,cin_inline,revision_sha256,provenance)
                  VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$21,$22,$23,$24) RETURNING id),
                retire AS (DELETE FROM personal_bests WHERE id=$19),
                retain AS (INSERT INTO personal_bests SELECT id FROM attempt WHERE $20)
              SELECT id FROM attempt")?,
            split: db.prepare("INSERT INTO splits VALUES($1,$2,$3,$4,$5,$6,$7)")?,
        })
    }
    fn query(
        &self,
        db: &mut impl postgres::GenericClient,
        stmt: &postgres::Statement,
        run: Run,
        limit: i64,
    ) -> Result<Vec<Row>> {
        let b = run.board;
        Ok(db.query(
            stmt,
            &[
                &b.map.0,
                &b.content.map_sha256.as_slice(),
                &b.content.supplement_sha256.as_slice(),
                &b.rules.as_slice(),
                &i32::from(b.track),
                &i32::from(b.stage),
                &i32::from(b.style.wire_id()),
                &i64::try_from(run.elapsed_ns)?,
                &b.sim_version.name(),
                &run.player.0,
                &limit,
            ],
        )?)
    }
    pub fn preflight(&self, db: &mut Client, run: Run, force: bool) -> Result<(bool, bool)> {
        if force {
            return Ok((true, true));
        }
        let rows = self.query(db, &self.hint, run, 10)?;
        let row = rows.first().context("missing preflight")?;
        Ok((row.try_get(0)?, row.try_get::<_, i64>(1)? < 10))
    }
    pub fn insert(
        &self,
        tx: &mut Transaction<'_>,
        media: blob::Prepared,
        attempt: &Submission,
        gate: RecordGate<'_>,
        index: usize,
    ) -> Result<Outcome> {
        let run = attempt.run;
        if gate.signed(index) {
            let eligible: bool = tx.query_one(&self.eligible, &[&run.player.0])?.try_get(0)?;
            RecordGate::eligible(index, eligible)?;
        }
        let b = run.board;
        let elapsed = i64::try_from(run.elapsed_ns)?;
        let (mut old, mut world, mut ahead) = (None, None, 0i64);
        for row in self.query(tx, &self.standings, run, gate.count_limit())? {
            if row.try_get("mine")? {
                old = Some(read(&row)?)
            } else {
                world = Some(read(&row)?)
            }
            ahead = row.try_get("ahead")?;
        }
        let improved = old
            .as_ref()
            .is_none_or(|r| run.elapsed_ns < r.run.elapsed_ns);
        let mut media = media.select(improved, gate.retention(index), || Ok(ahead < 10))?;
        gate.pin(run, &mut media)?;
        let mut result = gate.result(
            index,
            outcome(run, RecordId(0), old.as_ref(), world.as_ref()),
            &media,
            Some(ahead),
        )?;
        let improved = result.saved.is_some();
        let blob::Prepared {
            cgh,
            cin,
            cin_inline,
            revision,
            ..
        } = media;
        let retire = old.as_ref().filter(|_| improved).map(|p| p.id.0);
        let id = RecordId(
            tx.query_one(
                &self.append,
                &[
                    &b.map.0,
                    &b.content.map_sha256.as_slice(),
                    &b.content.supplement_sha256.as_slice(),
                    &b.rules.as_slice(),
                    &i32::from(b.track),
                    &i32::from(b.stage),
                    &i32::from(b.style.wire_id()),
                    &run.player.0,
                    &(run.rate.interval().as_nanos() as i64),
                    &i64::from(run.ticks),
                    &elapsed,
                    &i64::from(run.jumps),
                    &i64::from(run.strafes),
                    &i32::from(run.sync),
                    &run.finish_speed.map(i64::from),
                    &cgh.as_ref().map(Hash::as_slice),
                    &cin.as_ref().map(Hash::as_slice),
                    &b.sim_version.name(),
                    &retire,
                    &improved,
                    &if result.pending_review {
                        "pending_review"
                    } else {
                        "active"
                    },
                    &cin_inline,
                    &revision.as_ref().map(Hash::as_slice),
                    &Provenance::for_attempt(revision).as_str(),
                ],
            )?
            .try_get(0)?,
        );
        gate.mark(&mut authority::Tx::Pg(tx), id, &result)?;
        for (i, s) in attempt.splits.iter().enumerate() {
            tx.execute(
                &self.split,
                &[
                    &id.0,
                    &i32::try_from(i)?,
                    &i32::from(s.kind.wire_id()),
                    &i32::from(s.number),
                    &i64::from(s.tick),
                    &i64::try_from(s.elapsed_ns)?,
                    &s.speed.map(i64::from),
                ],
            )?;
        }
        if improved {
            result.saved = Some(id);
        }
        Ok(result)
    }
}
