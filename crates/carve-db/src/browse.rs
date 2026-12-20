//! Read-only connections for the Hub's bounded browse worker. No subscriptions,
//! migrations, gameplay admission, proof media or writes. A scoreboard read
//! pins a single snapshot across rank resolution and the page that follows.
use super::*;
use anyhow::Context;
use rusqlite::{Connection, OptionalExtension};
use std::path::Path;

pub struct Reader(Backend);
enum Backend {
    Sqlite(Box<Sqlite>),
    #[cfg(feature = "postgres")]
    Postgres(Box<postgres::Client>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Overview {
    pub wr_ns: Option<u64>,
    pub pr_ns: Option<u64>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub total: u32,
    pub wr_ns: Option<u64>,
    pub pr_ns: Option<u64>,
    pub pr_rank: Option<u32>,
    pub found: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: RecordId,
    pub player: String,
    pub elapsed_ns: u64,
    pub provenance: Provenance,
}
impl From<Record> for Entry {
    fn from(r: Record) -> Self {
        Self {
            id: r.id,
            player: r.name,
            elapsed_ns: r.run.elapsed_ns,
            provenance: r.provenance,
        }
    }
}
impl Entry {
    fn read(id: i64, name: String, elapsed: i64, source: &str) -> Result<Self> {
        ensure!(
            id > 0 && valid_text(&name, 48) && elapsed > 0,
            "invalid leaderboard entry"
        );
        Ok(Self {
            id: RecordId(id),
            player: name,
            elapsed_ns: elapsed.try_into()?,
            provenance: Provenance::parse(source)?,
        })
    }
}
impl Summary {
    fn read(
        total: i64,
        wr: Option<i64>,
        pr: Option<i64>,
        rank: Option<i64>,
        found: Option<i64>,
    ) -> Result<Self> {
        Ok(Self {
            total: total.try_into()?,
            wr_ns: wr.map(u64::try_from).transpose()?,
            pr_ns: pr.map(u64::try_from).transpose()?,
            pr_rank: rank.map(u32::try_from).transpose()?,
            found: found.map(u32::try_from).transpose()?,
        })
    }
}

// Only skip course resolution for a complete saved layout that has no
// Main / Normal records at all. Missing zone rows can mean a native course.
const UNPLAYED: &str = "SELECT
 count(DISTINCT CASE WHEN track=0 AND kind=2 AND branch=0 THEN number END),
 count(DISTINCT CASE WHEN track>0 THEN track END)
 FROM zones WHERE map=$1
 HAVING count(DISTINCT CASE WHEN track=0 AND kind IN (0,1) THEN kind END)=2
 AND NOT EXISTS (SELECT 1 FROM records WHERE map=$1
   AND track=0 AND stage=0 AND style=0 AND status<>'legacy')";

macro_rules! standings {
    ($prefix:literal,$suffix:literal) => {concat!($prefix,"
        FROM records r JOIN players p ON p.id=r.player
        WHERE r.map=$1 AND r.map_sha256=$2 AND r.supplement_sha256=$3 AND r.rules_sha256=$4
        AND r.track=$5 AND r.stage=$6 AND r.style=$7 AND r.sim_version=$8 AND r.status<>'legacy' ",$suffix)};
}
const OVERVIEW: &str = standings!(
    "WITH scores AS (SELECT r.player,r.elapsed_ns",
    ") SELECT min(elapsed_ns),min(elapsed_ns) FILTER (WHERE player=$9) FROM scores"
);
const SUMMARY:&str=standings!(
 "WITH board AS (SELECT r.player,r.elapsed_ns,p.display_name,row_number() OVER (ORDER BY r.elapsed_ns,r.id) AS position",
 ") SELECT count(*),min(elapsed_ns),min(elapsed_ns) FILTER (WHERE player=$9),
 min(position) FILTER (WHERE player=$9),min(position) FILTER (WHERE lower(display_name) LIKE lower($10) ESCAPE '!') FROM board");
const PAGE: &str = standings!(
    "SELECT r.id,p.display_name,r.elapsed_ns,r.provenance",
    "ORDER BY r.elapsed_ns,r.id LIMIT $9 OFFSET $10"
);

fn pattern(query: Option<&str>) -> Result<Option<String>> {
    query
        .map(|q| {
            ensure!(valid_text(q, 48), "invalid search");
            Ok(format!(
                "%{}%",
                q.replace('!', "!!").replace('%', "!%").replace('_', "!_")
            ))
        })
        .transpose()
}

macro_rules! bind {
    ($b:ident, $($arg:expr),+) => {
        &[
            &$b.map.0,
            &$b.content.map_sha256.as_slice(),
            &$b.content.supplement_sha256.as_slice(),
            &$b.rules.as_slice(),
            &i32::from($b.track),
            &i32::from($b.stage),
            &i32::from($b.style.wire_id()),
            &$b.sim_version.name(),
            $(&$arg),+,
        ]
    };
}

pub(crate) fn sqlite_summary(
    db: &Connection,
    b: Board,
    viewer: AccountId,
    query: Option<&str>,
) -> Result<Summary> {
    let mut statement = db.prepare_cached(SUMMARY)?;
    let search = pattern(query)?;
    let args: &[&dyn rusqlite::ToSql] = bind!(b, viewer.0, search);
    let mut rows = statement.query(args)?;
    let r = rows.next()?.context("empty summary")?;
    Summary::read(r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)
}

impl Reader {
    pub fn sqlite(path: &Path) -> Result<Self> {
        Ok(Self(Backend::Sqlite(Box::new(Sqlite::reader(path)?))))
    }

    #[cfg(feature = "postgres")]
    pub fn postgres(dsn: &str) -> Result<Self> {
        let mut sql = pg::connect(&dsn.parse()?, "browse")?;
        sql.batch_execute("SET default_transaction_read_only=on; SET statement_timeout='5s'")?;
        Ok(Self(Backend::Postgres(Box::new(sql))))
    }
    pub fn zones(&mut self, map: MapId) -> Result<Vec<Zone>> {
        let zones = match &mut self.0 {
            Backend::Sqlite(db) => db.zones(map)?,
            #[cfg(feature = "postgres")]
            Backend::Postgres(db) => db
                .query(
                    "SELECT * FROM zones WHERE map=$1 ORDER BY track,kind,number,branch LIMIT $2",
                    &[&map.0, &(MAX_ZONES as i64 + 1)],
                )?
                .iter()
                .map(pg::projection::zone)
                .collect::<Result<_>>()?,
        };
        validate_zones(&zones)?;
        Ok(zones)
    }
    /// A fast path for maps with an explicit course and no times to resolve.
    pub fn unplayed_layout(&mut self, map: MapId) -> Result<Option<(u16, u16)>> {
        let counts: Option<(i64, i64)> = match &mut self.0 {
            Backend::Sqlite(db) => db
                .db
                .prepare_cached(UNPLAYED)?
                .query_row([map.0], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?,
            #[cfg(feature = "postgres")]
            Backend::Postgres(db) => db
                .query_opt(UNPLAYED, &[&map.0])?
                .map(|r| Ok::<_, postgres::Error>((r.try_get(0)?, r.try_get(1)?)))
                .transpose()?,
        };
        let Some((gates, bonuses)) = counts else {
            return Ok(None);
        };
        ensure!(
            (0..=MAX_ZONES as i64).contains(&gates) && (0..=MAX_ZONES as i64).contains(&bonuses),
            "invalid course layout"
        );
        Ok(Some((
            if gates == 0 { 0 } else { gates as u16 + 1 },
            bonuses as u16,
        )))
    }

    /// Use the same board key as the detail page. The newest run for a
    /// filename might belong to another ruleset, revision or map package.
    pub fn overview(&mut self, b: Board, viewer: AccountId) -> Result<Overview> {
        let (wr, pr): (Option<i64>, Option<i64>) = match &mut self.0 {
            Backend::Sqlite(db) => {
                let args: &[&dyn rusqlite::ToSql] = bind!(b, viewer.0);
                db.db
                    .prepare_cached(OVERVIEW)?
                    .query_row(args, |r| Ok((r.get(0)?, r.get(1)?)))?
            }
            #[cfg(feature = "postgres")]
            Backend::Postgres(db) => {
                let r = db.query_one(OVERVIEW, bind!(b, viewer.0))?;
                (r.try_get(0)?, r.try_get(1)?)
            }
        };
        Ok(Overview {
            wr_ns: wr.map(u64::try_from).transpose()?,
            pr_ns: pr.map(u64::try_from).transpose()?,
        })
    }

    pub fn records(
        &mut self,
        b: Board,
        viewer: AccountId,
        query: Option<&str>,
        count: u8,
        offset: impl FnOnce(Summary) -> u32,
    ) -> Result<(Summary, Vec<Entry>)> {
        ensure!((1..=100).contains(&count), "invalid page size");
        let limit = i64::from(count);
        let mut out = Vec::with_capacity(usize::from(count));
        let info = match &mut self.0 {
            Backend::Sqlite(db) => {
                let tx = db.db.transaction()?;
                let info = sqlite_summary(&tx, b, viewer, query)?;
                let start = i64::from(offset(info));
                {
                    let mut statement = tx.prepare_cached(PAGE)?;
                    let args: &[&dyn rusqlite::ToSql] = bind!(b, limit, start);
                    let mut rows = statement.query(args)?;
                    while let Some(r) = rows.next()? {
                        out.push(Entry::read(
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get_ref(3)?.as_str()?,
                        )?);
                    }
                }
                tx.commit()?;
                info
            }
            #[cfg(feature = "postgres")]
            Backend::Postgres(db) => {
                let mut tx = db
                    .build_transaction()
                    .read_only(true)
                    .isolation_level(postgres::IsolationLevel::RepeatableRead)
                    .start()?;
                let r = tx.query_one(SUMMARY, bind!(b, viewer.0, pattern(query)?))?;
                let info = Summary::read(
                    r.try_get(0)?,
                    r.try_get(1)?,
                    r.try_get(2)?,
                    r.try_get(3)?,
                    r.try_get(4)?,
                )?;
                let start = i64::from(offset(info));
                for row in tx.query(PAGE, bind!(b, limit, start))? {
                    out.push(Entry::read(
                        row.try_get(0)?,
                        row.try_get(1)?,
                        row.try_get(2)?,
                        row.try_get(3)?,
                    )?);
                }
                tx.commit()?;
                info
            }
        };
        Ok((info, out))
    }
}
