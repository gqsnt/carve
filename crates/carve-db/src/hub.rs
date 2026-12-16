//! Low-frequency Hub control plane. Only durable, typed rotation
//! requests cross this boundary. Presence is a renewable short lease.
//! One worker owns all database connections, including LISTEN.
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime},
};
// These two shapes also cover v7 databases created by a standalone control
// process. A table with a matching name alone is not a compatible schema.
const PRESENCE: &str =
    "hub:text,label:text,endpoint:text,players:integer,capacity:integer,seen:bigint";
const COMMANDS: &str = "hub:text,map:text,submitted:bigint,completed:bigint,outcome:text";
pub(super) fn check_sqlite(c: &Connection) -> Result<()> {
    for (table, shape, pk) in [
        ("hub_presence", PRESENCE.to_string(), "hub"),
        ("hub_commands", format!("seq:integer,{COMMANDS}"), "seq"),
    ] {
        let (actual,key):(String,String)=c.query_row("SELECT group_concat(name||':'||lower(type),',' ORDER BY cid),max(CASE WHEN pk=1 THEN name END) FROM pragma_table_info(?)",[table],|r|Ok((r.get(0)?,r.get(1)?)))?;
        ensure!(actual == shape && key == pk, "incompatible {table} schema");
    }
    Ok(())
}
#[cfg(feature = "postgres")]
pub(super) fn check_pg(tx: &mut postgres::Transaction<'_>) -> Result<()> {
    for (table, shape, pk) in [
        ("hub_presence", PRESENCE.to_string(), "hub"),
        ("hub_commands", format!("seq:bigint,{COMMANDS}"), "seq"),
    ] {
        let row=tx.query_one("SELECT string_agg(a.attname||':'||format_type(a.atttypid,NULL),',' ORDER BY a.attnum),max(a.attname::text) FILTER(WHERE a.attnum=ANY(i.indkey))
            FROM pg_attribute a JOIN pg_index i ON i.indrelid=a.attrelid AND i.indisprimary AND i.indnkeyatts=1
            WHERE a.attrelid=to_regclass('carve.'||$1) AND a.attnum>0 AND NOT a.attisdropped",&[&table])?;
        ensure!(
            row.try_get::<_, &str>(0)? == shape && row.try_get::<_, &str>(1)? == pk,
            "incompatible {table} schema"
        );
    }
    Ok(())
}
const HEARTBEAT:&str="INSERT INTO hub_presence(hub,label,endpoint,players,capacity,seen) VALUES ($1,$2,$3,$4,$5,$6)
ON CONFLICT(hub) DO UPDATE SET label=excluded.label, endpoint=excluded.endpoint,players=excluded.players,capacity=excluded.capacity,seen=excluded.seen";
const ONLINE: &str = "SELECT label,endpoint,players,capacity FROM hub_presence WHERE seen>=$1
ORDER BY players DESC,hub LIMIT 4096";
const COMMAND: &str = "INSERT INTO hub_commands(hub,map,submitted) VALUES ($1,$2,$3) RETURNING seq";
const PENDING: &str =
    "SELECT seq,map FROM hub_commands WHERE hub=$1 AND completed IS NULL ORDER BY seq LIMIT 1";
const ACK: &str =
    "UPDATE hub_commands SET completed=$3,outcome=$4 WHERE hub=$1 AND seq=$2 AND completed IS NULL";

#[derive(Clone)]
pub enum Source {
    Sqlite(PathBuf),
    #[cfg(feature = "postgres")]
    Postgres(String),
}
enum Ledger {
    Sqlite(Connection),
    #[cfg(feature = "postgres")]
    Postgres(Box<postgres::Client>),
}
#[derive(Clone, Debug)]
pub struct Identity {
    pub hub: String,
    pub label: String,
    pub endpoint: String,
    pub capacity: u16,
}
#[derive(Default, Clone, Debug, Eq, PartialEq)]
pub struct Population {
    pub total: u32,
    pub recommended: String,
    pub endpoint: String,
}
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Command {
    pub seq: i64,
    pub map: String,
}
impl Ledger {
    fn connect(source: &Source) -> Result<Self> {
        match source {
            Source::Sqlite(path) => {
                let sql = super::Sqlite::open(path)?.db;
                Ok(Self::Sqlite(sql))
            }
            #[cfg(feature = "postgres")]
            Source::Postgres(dsn) => {
                let mut sql = super::pg::connect(&dsn.parse()?, "hub")?;
                super::pg::migrate(&mut sql, None)?;
                sql.batch_execute("LISTEN carve_hub_command")?;
                Ok(Self::Postgres(Box::new(sql)))
            }
        }
    }
    fn presence(&mut self, identity: &Identity, n: u16, now: i64) -> Result<Population> {
        let Identity {
            hub,
            label,
            endpoint,
            capacity,
        } = identity;
        let mut out = Population::default();
        let mut add = |name: String, addr: String, players: i32, cap: i32| {
            if (0..=cap).contains(&players)
                && cap > 0
                && cap <= 512
                && !name.is_empty()
                && name.len() <= 80
                && addr.len() <= 80
                && !name.chars().chain(addr.chars()).any(char::is_control)
            {
                out.total = out.total.saturating_add(players as u32);
                if players < cap && out.recommended.is_empty() {
                    out.recommended = name;
                    out.endpoint = addr
                }
            }
        };
        let min = now - 12;
        let pop = i32::from(n);
        let capacity = i32::from(*capacity);
        match self {
            Self::Sqlite(c) => {
                c.execute(HEARTBEAT, params![hub, label, endpoint, pop, capacity, now])?;
                let mut q = c.prepare(ONLINE)?;
                let mut rows = q.query([min])?;
                while let Some(r) = rows.next()? {
                    add(r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)
                }
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => {
                c.execute(HEARTBEAT, &[hub, label, endpoint, &pop, &capacity, &now])?;
                for r in c.query(ONLINE, &[&min])? {
                    add(r.try_get(0)?, r.try_get(1)?, r.try_get(2)?, r.try_get(3)?)
                }
            }
        }
        Ok(out)
    }
    fn submit(&mut self, hub: &str, map: &str, now: i64) -> Result<i64> {
        ensure!(
            !map.is_empty() && map.len() <= 192 && !map.chars().any(char::is_control),
            "invalid map"
        );
        let seq = match self {
            Self::Sqlite(c) => {
                let tx = c.transaction()?;
                let num = tx.query_row(COMMAND, params![hub, map, now], |r| r.get(0))?;
                tx.commit()?;
                num
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => {
                let mut tx = c.transaction()?;
                tx.execute("SELECT pg_advisory_xact_lock(hashtext($1))", &[&hub])?;
                let num = tx.query_one(COMMAND, &[&hub, &map, &now])?.try_get(0)?;
                tx.batch_execute("NOTIFY carve_hub_command")?;
                tx.commit()?;
                num
            }
        };
        Ok(seq)
    }
    fn next(&mut self, hub: &str) -> Result<Option<Command>> {
        let cmd = match self {
            Self::Sqlite(c) => c
                .query_row(PENDING, [hub], |r| {
                    Ok(Command {
                        seq: r.get(0)?,
                        map: r.get(1)?,
                    })
                })
                .optional()?,
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => {
                if let Some(r) = c.query_opt(PENDING, &[&hub])? {
                    Some(Command {
                        seq: r.try_get(0)?,
                        map: r.try_get(1)?,
                    })
                } else {
                    None
                }
            }
        };
        Ok(cmd)
    }
    fn complete(&mut self, hub: &str, seq: i64, outcome: &str, now: i64) -> Result<bool> {
        Ok(match self {
            Self::Sqlite(c) => {
                c.execute(
                    ACK,
                    rusqlite::named_params! {"$1":hub,"$2":seq,"$3":now,"$4":outcome},
                )? == 1
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => c.execute(ACK, &[&hub, &seq, &now, &outcome])? == 1,
        })
    }
    fn notified(&mut self) -> Result<bool> {
        #[cfg(feature = "postgres")]
        if let Self::Postgres(c) = self {
            use postgres::fallible_iterator::FallibleIterator;
            return Ok(c
                .notifications()
                .timeout_iter(Duration::from_micros(100))
                .next()?
                .is_some());
        }
        Ok(false)
    }
    fn offline(&mut self, hub: &str) -> Result<()> {
        let sql = "DELETE FROM hub_presence WHERE hub=$1";
        match self {
            Self::Sqlite(c) => {
                c.execute(sql, [hub])?;
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => {
                c.execute(sql, &[&hub])?;
            }
        }
        Ok(())
    }
}

enum Work {
    Count(u16),
    Request(String),
    Done(i64, bool),
}
#[derive(Debug)]
pub enum Update {
    Presence(Population),
    Persisted(i64),
    Pending(Command),
    Applied(i64),
    Failed(i64),
    Error(String),
}
pub struct Control {
    tx: Option<SyncSender<Work>>,
    rx: Receiver<Update>,
    handle: Option<JoinHandle<()>>,
}
impl Control {
    pub fn spawn(source: Source, id: Identity) -> Result<Self> {
        let (tx, tasks) = mpsc::sync_channel(64);
        let (events, rx) = mpsc::sync_channel(128);
        let (ready, init) = mpsc::sync_channel(1);
        let handle = std::thread::Builder::new()
            .name("carve-hub-control".into())
            .spawn(move || {
                let mut sql = match Ledger::connect(&source) {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                let _ = ready.send(Ok(()));
                let mut count = 0;
                let mut heartbeat = Instant::now();
                let mut scan = heartbeat;
                let mut current = None;
                let mut retry = false;
                loop {
                    let work = match tasks.try_recv() {
                        Ok(v) => Some(v),
                        Err(TryRecvError::Disconnected) => break,
                        Err(TryRecvError::Empty) => {
                            std::thread::park_timeout(Duration::from_millis(40));
                            None
                        }
                    };
                    let now = SystemTime::UNIX_EPOCH
                        .elapsed()
                        .unwrap_or_default()
                        .as_secs() as i64;
                    let send = |event| events.try_send(event).is_ok();
                    let result = (|| -> Result<()> {
                        if retry {
                            sql = Ledger::connect(&source)?;
                            retry = false;
                            scan = Instant::now();
                        }
                        match work {
                            Some(Work::Count(n)) => {
                                count = n;
                            }
                            Some(Work::Request(map)) => {
                                let seq = sql.submit(&id.hub, &map, now)?;
                                send(Update::Persisted(seq));
                                scan = Instant::now();
                            }
                            Some(Work::Done(seq, ok)) => {
                                sql.complete(
                                    &id.hub,
                                    seq,
                                    if ok { "applied" } else { "failed" },
                                    now,
                                )?;
                                send(if ok {
                                    Update::Applied(seq)
                                } else {
                                    Update::Failed(seq)
                                });
                                current = None;
                                scan = Instant::now();
                            }
                            None => {}
                        }
                        if Instant::now() >= heartbeat {
                            send(Update::Presence(sql.presence(&id, count, now)?));
                            heartbeat = Instant::now() + Duration::from_secs(2);
                        }
                        if sql.notified()? || Instant::now() >= scan {
                            if let Some(cmd) = sql.next(&id.hub)?
                                && Some(cmd.seq) != current
                            {
                                let seq = cmd.seq;
                                if send(Update::Pending(cmd)) {
                                    current = Some(seq)
                                }
                            }
                            scan = Instant::now() + Duration::from_millis(500);
                        }
                        Ok(())
                    })();
                    if let Err(e) = result {
                        send(Update::Error(e.to_string()));
                        retry = true;
                        current = None;
                        std::thread::park_timeout(Duration::from_millis(200));
                    }
                }
                let _ = sql.offline(&id.hub);
            })?;
        init.recv().context("Hub storage stopped")??;
        Ok(Self {
            tx: Some(tx),
            rx,
            handle: Some(handle),
        })
    }
    fn queue(&self, task: Work) -> Result<()> {
        self.tx
            .as_ref()
            .context("Hub closed")?
            .try_send(task)
            .map_err(|_| anyhow::anyhow!("Hub control busy"))?;
        if let Some(t) = &self.handle {
            t.thread().unpark()
        }
        Ok(())
    }
    pub fn population(&self, n: u16) -> Result<()> {
        self.queue(Work::Count(n))
    }
    pub fn request(&self, map: String) -> Result<()> {
        self.queue(Work::Request(map))
    }
    pub fn complete(&self, seq: i64, ok: bool) -> Result<()> {
        self.queue(Work::Done(seq, ok))
    }
    pub fn poll(&self) -> Option<Update> {
        self.rx.try_recv().ok()
    }
}
impl Drop for Control {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(h) = self.handle.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn contract(src: Source) -> Result<()> {
        let mut a = Ledger::connect(&src)?;
        let mut b = Ledger::connect(&src)?;
        let alpha = Identity {
            hub: "first".into(),
            label: "Alpha".into(),
            endpoint: "127.0.0.1:1".into(),
            capacity: 64,
        };
        let beta = Identity {
            hub: "second".into(),
            label: "Beta".into(),
            endpoint: "127.0.0.1:2".into(),
            capacity: 64,
        };
        a.presence(&alpha, 32, 1)?;
        assert_eq!(
            b.presence(&beta, 12, 2)?,
            Population {
                total: 44,
                recommended: "Alpha".into(),
                endpoint: alpha.endpoint.clone()
            }
        );
        assert_eq!(b.presence(&beta, 12, 14)?.total, 12);
        let x = b.submit(&alpha.hub, "surf_one", 30)?;
        let y = b.submit(&alpha.hub, "surf_two", 30)?;
        assert_eq!(a.next(&alpha.hub)?.unwrap().seq, x);
        assert!(b.next(&beta.hub)?.is_none() && !b.complete(&beta.hub, x, "applied", 31)?);
        drop(a);
        let mut a = Ledger::connect(&src)?;
        assert_eq!(a.next(&alpha.hub)?.unwrap().seq, x);
        assert!(a.complete(&alpha.hub, x, "applied", 31)?);
        assert!(!b.complete(&alpha.hub, x, "applied", 32)?);
        assert_eq!(a.next(&alpha.hub)?.unwrap().seq, y);
        a.complete(&alpha.hub, y, "failed", 33)?;
        assert!(a.next(&alpha.hub)?.is_none());
        Ok(())
    }
    #[test]
    fn sqlite_durable_cursor_and_two_hubs() -> Result<()> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scratch");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!(
            "hub-{}-{}.sqlite",
            std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
        contract(Source::Sqlite(file.clone()))?;
        std::fs::remove_file(file)?;
        Ok(())
    }
    #[cfg(feature = "postgres")]
    #[test]
    #[ignore = "tools/bench/pg-cluster.sh"]
    fn postgres_durable_cursor_and_two_hubs() -> Result<()> {
        contract(Source::Postgres(std::env::var("CARVE_TEST_POSTGRES")?))
    }
}
