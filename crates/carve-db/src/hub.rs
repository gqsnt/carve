//! Typed control plane for durable rotations and authorized sanctions.
//! One worker owns all database connections, including LISTEN.
use super::{Decision, authority::Tx};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use std::collections::BTreeSet;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime},
};
// These two shapes also cover v7 databases created by a standalone control
// process. A table with a matching name alone is not a compatible schema.
const PRESENCE: &str =
    "hub:text,label:text,endpoint:text,players:integer,capacity:integer,seen:bigint";
const COMMANDS: &str = "hub:text,map:text,submitted:bigint,completed:bigint,outcome:text";
const CONTROL: &str = ",request_key:text,activated:bigint,verb:text";
#[cfg(feature = "postgres")]
const UPGRADE: &str = "
ALTER TABLE hub_commands ADD COLUMN request_key TEXT;
ALTER TABLE hub_commands ADD COLUMN activated BIGINT;
ALTER TABLE hub_commands ADD COLUMN verb TEXT NOT NULL DEFAULT 'rotate';
CREATE UNIQUE INDEX hub_request ON hub_commands(hub,request_key);";
pub(super) fn check_sqlite(c: &Connection) -> Result<()> {
    for (table, shape, pk) in [
        ("hub_presence", PRESENCE.to_string(), "hub"),
        (
            "hub_commands",
            format!("seq:integer,{COMMANDS}{CONTROL},channel:text"),
            "seq",
        ),
    ] {
        let (actual,key):(String,String)=c.query_row("SELECT group_concat(name||':'||lower(type),',' ORDER BY cid),max(CASE WHEN pk=1 THEN name END) FROM pragma_table_info(?)",[table],|r|Ok((r.get(0)?,r.get(1)?)))?;
        ensure!(key == pk, "incompatible {table} primary key");
        ensure!(actual == shape, "incompatible {table} schema");
    }
    Ok(())
}
#[cfg(feature = "postgres")]
pub(super) fn check_pg(tx: &mut postgres::Transaction<'_>, upgrade: bool) -> Result<()> {
    for (table, shape, pk) in [
        ("hub_presence", PRESENCE.to_string(), "hub"),
        ("hub_commands", format!("seq:bigint,{COMMANDS}"), "seq"),
    ] {
        let row=tx.query_one("SELECT string_agg(a.attname||':'||format_type(a.atttypid,NULL),',' ORDER BY a.attnum),max(a.attname::text) FILTER(WHERE a.attnum=ANY(i.indkey))
            FROM pg_attribute a JOIN pg_index i ON i.indrelid=a.attrelid AND i.indisprimary AND i.indnkeyatts=1
            WHERE a.attrelid=to_regclass('carve.'||$1) AND a.attnum>0 AND NOT a.attisdropped",&[&table])?;
        let actual = row.try_get::<_, &str>(0)?;
        ensure!(
            row.try_get::<_, &str>(1)? == pk,
            "incompatible {table} primary key"
        );
        if upgrade && table == "hub_commands" && actual == shape {
            tx.batch_execute(UPGRADE)?;
        } else {
            ensure!(
                actual
                    == if table == "hub_commands" {
                        format!(
                            "{shape}{CONTROL}{}",
                            if upgrade { "" } else { ",channel:text" }
                        )
                    } else {
                        shape
                    },
                "incompatible {table} schema"
            );
        }
    }
    Ok(())
}
const ACTIVATE: &str = "UPDATE hub_commands SET activated=COALESCE(activated,$1)
WHERE hub=$2 AND seq=$3 AND verb='rotate' AND completed IS NULL";
// One FIFO per channel. A tail waiting for a protected attempt on one
// channel must not hold up an operator command for another.
const PENDING: &str = "SELECT seq,map,activated IS NOT NULL,channel FROM hub_commands
 WHERE seq IN (SELECT min(seq) FROM hub_commands WHERE hub=$1 AND verb='rotate'
 AND completed IS NULL GROUP BY channel) ORDER BY seq LIMIT 64";
const RECOVERY: &str = "SELECT seq,map,activated IS NOT NULL,channel FROM hub_commands
 WHERE seq IN (SELECT max(seq) FROM hub_commands WHERE hub=$1 AND verb='rotate'
 AND (outcome='applied' OR (activated IS NOT NULL AND completed IS NULL))
 GROUP BY channel) ORDER BY seq DESC LIMIT 64";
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
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Command {
    pub seq: i64,
    pub channel: String,
    pub map: String,
    pub activated: bool,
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
    fn submit(
        &mut self,
        hub: &str,
        key: &str,
        channel: &str,
        map: &str,
        policy: Option<&Decision>,
        now: i64,
    ) -> Result<(i64, bool)> {
        match self {
            Self::Sqlite(c) => {
                let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let ack = Tx::Sqlite(&tx).enqueue(hub, key, channel, map, now, policy)?;
                tx.commit()?;
                Ok(ack)
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => {
                let mut tx = c.transaction()?;
                tx.execute("SELECT pg_advisory_xact_lock(hashtext($1))", &[&hub])?;
                if policy.is_some() {
                    tx.execute("SELECT epoch FROM meta FOR UPDATE", &[])?;
                }
                let ack = Tx::Pg(&mut tx).enqueue(hub, key, channel, map, now, policy)?;
                if ack.1 && policy.is_none() {
                    tx.batch_execute("NOTIFY carve_hub_command")?;
                }
                tx.commit()?;
                Ok(ack)
            }
        }
    }
    fn activate(&mut self, hub: &str, seq: i64, now: i64) -> Result<bool> {
        Ok(match self {
            Self::Sqlite(c) => c.execute(ACTIVATE, params![now, hub, seq])? == 1,
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => c.execute(ACTIVATE, &[&now, &hub, &seq])? == 1,
        })
    }
    fn commands(&mut self, hub: &str, query: &str) -> Result<Vec<Command>> {
        match self {
            Self::Sqlite(c) => {
                let mut q = c.prepare(query)?;
                Ok(q.query_map([hub], |r| {
                    Ok(Command {
                        seq: r.get(0)?,
                        map: r.get(1)?,
                        activated: r.get(2)?,
                        channel: r.get(3)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?)
            }
            #[cfg(feature = "postgres")]
            Self::Postgres(c) => c
                .query(query, &[&hub])?
                .into_iter()
                .map(|r| {
                    Ok(Command {
                        seq: r.try_get(0)?,
                        map: r.try_get(1)?,
                        activated: r.try_get(2)?,
                        channel: r.try_get(3)?,
                    })
                })
                .collect(),
        }
    }
    #[cfg(test)]
    fn next(&mut self, hub: &str) -> Result<Option<Command>> {
        Ok(self.commands(hub, PENDING)?.into_iter().next())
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
}

enum Work {
    Submit {
        key: String,
        channel: String,
        map: String,
        policy: Option<Box<Decision>>,
    },
    Activate(i64),
    Done(i64, bool),
}
#[derive(Debug)]
pub enum Update {
    Persisted(i64),
    Pending(Command),
    Applied(i64),
    Stale(i64),
    Failed(i64),
    Error(String),
}
pub struct Control {
    tx: Option<SyncSender<Work>>,
    rx: Receiver<Update>,
    handle: Option<JoinHandle<()>>,
    stopping: Arc<AtomicBool>,
    recovery: Vec<Command>,
}
impl Control {
    pub fn spawn(source: Source, hub: String) -> Result<Self> {
        let (tx, tasks) = mpsc::sync_channel(64);
        let (events, rx) = mpsc::sync_channel(128);
        let (ready, init) = mpsc::sync_channel(1);
        let stopping = Arc::new(AtomicBool::new(false));
        let stopped = stopping.clone();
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
                if ready.send(sql.commands(&hub, RECOVERY)).is_err() {
                    return;
                }
                let emit = |mut event| {
                    loop {
                        match events.try_send(event) {
                            Err(mpsc::TrySendError::Full(e))
                                if !stopped.load(Ordering::Acquire) =>
                            {
                                event = e;
                                std::thread::park_timeout(Duration::from_millis(2));
                            }
                            _ => break,
                        }
                    }
                };
                let mut scan = Instant::now();
                let mut current = BTreeSet::new();
                let mut retry = false;
                let mut work = None;
                loop {
                    if work.is_none() {
                        work = match tasks.try_recv() {
                            Ok(v) => Some(v),
                            Err(TryRecvError::Disconnected) => break,
                            Err(TryRecvError::Empty) => {
                                std::thread::park_timeout(Duration::from_millis(40));
                                None
                            }
                        };
                    }
                    let now = SystemTime::UNIX_EPOCH
                        .elapsed()
                        .unwrap_or_default()
                        .as_secs() as i64;

                    let result = (|| -> Result<()> {
                        if retry {
                            sql = Ledger::connect(&source)?;
                            retry = false;
                            scan = Instant::now();
                        }
                        // Retain the same owned task (and key) even when
                        // the connection vanishes during COMMIT.
                        match work.as_ref() {
                            Some(Work::Submit {
                                key,
                                channel,
                                map,
                                policy,
                            }) => {
                                let (seq, inserted) =
                                    sql.submit(&hub, key, channel, map, policy.as_deref(), now)?;
                                emit(Update::Persisted(seq));
                                if policy.is_some() && inserted {
                                    emit(Update::Applied(seq));
                                }
                                scan = Instant::now();
                            }
                            Some(Work::Activate(seq)) => {
                                if !sql.activate(&hub, *seq, now)? {
                                    emit(Update::Stale(*seq));
                                }
                                scan = Instant::now();
                            }
                            Some(Work::Done(seq, ok)) => {
                                if sql.complete(
                                    &hub,
                                    *seq,
                                    if *ok { "applied" } else { "failed" },
                                    now,
                                )? {
                                    emit(if *ok {
                                        Update::Applied(*seq)
                                    } else {
                                        Update::Failed(*seq)
                                    });
                                } else {
                                    emit(Update::Stale(*seq));
                                }
                                scan = Instant::now();
                            }
                            None => {}
                        }
                        work = None;
                        if sql.notified()? || Instant::now() >= scan {
                            let mut next = BTreeSet::new();
                            for cmd in sql.commands(&hub, PENDING)? {
                                let key = (cmd.seq, cmd.activated);
                                next.insert(key);
                                if !current.contains(&key) {
                                    emit(Update::Pending(cmd));
                                }
                            }
                            current = next;
                            scan = Instant::now() + Duration::from_millis(500);
                        }
                        Ok(())
                    })();
                    if let Err(e) = result {
                        if stopped.load(Ordering::Acquire) {
                            break;
                        }
                        if !retry {
                            let _ = events.try_send(Update::Error(e.to_string()));
                        }
                        retry = true;
                        current.clear();
                        std::thread::park_timeout(Duration::from_millis(200));
                    }
                }
            })?;
        let recovery = init
            .recv_timeout(std::time::Duration::from_secs(30))
            .context("Hub storage timeout or stopped")??;
        Ok(Self {
            tx: Some(tx),
            stopping,
            recovery,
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
    pub fn request(&self, map: String) -> Result<()> {
        self.rotate("", map)
    }
    pub fn rotate(&self, channel: &str, map: String) -> Result<()> {
        ensure!(
            channel.is_empty() || super::admin::valid_tag(channel),
            "invalid channel"
        );
        ensure!(
            !map.is_empty() && map.len() <= 192 && !map.chars().any(char::is_control),
            "invalid map"
        );
        self.submit(channel.into(), map, None)
    }
    pub fn moderate(&self, d: Decision) -> Result<()> {
        d.validate()?;
        ensure!(
            matches!(
                d.action,
                crate::Action::Ban { .. } | crate::Action::Mute { .. }
            ),
            "unsupported policy"
        );
        self.submit(String::new(), String::new(), Some(Box::new(d)))
    }
    fn submit(&self, channel: String, map: String, policy: Option<Box<Decision>>) -> Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let key = format!(
            "{}-{}-{}",
            SystemTime::UNIX_EPOCH.elapsed()?.as_nanos(),
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        self.queue(Work::Submit {
            key,
            channel,
            map,
            policy,
        })
    }
    /// Newest applied or activated head first, at most one per slug.
    pub fn recovering(&self) -> &[Command] {
        &self.recovery
    }
    pub fn activate(&self, seq: i64) -> Result<()> {
        self.queue(Work::Activate(seq))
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
        self.stopping.store(true, Ordering::Release);
        self.tx.take();
        if let Some(h) = self.handle.take() {
            h.thread().unpark();
            crate::worker::bounded_join(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn contract(src: Source) -> Result<()> {
        let mut a = Ledger::connect(&src)?;
        let mut b = Ledger::connect(&src)?;
        let alpha = "first";
        let beta = "second";
        let (x, new) = b.submit(alpha, "key-a", "beginner", "surf_one", None, 30)?;
        assert!(new);
        assert_eq!(
            a.submit(alpha, "key-a", "beginner", "surf_one", None, 31)?,
            (x, false)
        );
        let (y, _) = b.submit(alpha, "key-b", "beginner", "surf_two", None, 30)?;
        assert!(
            b.submit(alpha, "key-a", "expert", "surf_one", None, 31)
                .is_err()
        );
        let (z, _) = b.submit(alpha, "key-expert", "expert", "surf_three", None, 30)?;
        assert_eq!(
            b.commands(alpha, PENDING)?
                .iter()
                .map(|c| c.seq)
                .collect::<Vec<_>>(),
            [x, z]
        );
        assert!(b.activate(alpha, z, 31)?);
        assert!(!b.next(alpha)?.unwrap().activated);
        assert!(b.activate(alpha, x, 30)?);
        assert!(b.activate(alpha, x, 31)?);
        assert_eq!(a.next(alpha)?.unwrap().seq, x);
        assert!(b.next(beta)?.is_none() && !b.complete(beta, x, "applied", 31)?);
        drop(a);
        let mut a = Ledger::connect(&src)?;
        assert_eq!(a.next(alpha)?.unwrap().seq, x);
        assert!(a.next(alpha)?.unwrap().activated);
        let control = Control::spawn(src.clone(), alpha.into())?;
        let heads = control.recovering();
        assert_eq!(heads.len(), 2);
        assert_eq!(
            (heads[0].channel.as_str(), heads[0].map.as_str()),
            ("expert", "surf_three")
        );
        assert_eq!(
            (heads[1].channel.as_str(), heads[1].map.as_str()),
            ("beginner", "surf_one")
        );
        drop(control);
        assert!(a.complete(alpha, z, "applied", 31)?);
        assert!(a.complete(alpha, x, "applied", 31)?);
        assert!(!b.activate(alpha, x, 32)?);
        assert!(!b.complete(alpha, x, "applied", 32)?);
        assert_eq!(a.next(alpha)?.unwrap().seq, y);
        a.complete(alpha, y, "failed", 33)?;
        assert_eq!(
            a.commands(alpha, RECOVERY)?
                .iter()
                .map(|c| c.seq)
                .collect::<Vec<_>>(),
            [z, x]
        );
        assert!(a.next(alpha)?.is_none());
        let d = Decision {
            actor: crate::AccountId(52),
            reason: "durability".into(),
            action: crate::Action::Ban {
                target: crate::AccountId(95),
                network: None,
                until: Some(3600),
            },
        };
        let (seq, first) = b.submit(alpha, "key-c", "", "", Some(&d), 34)?;
        assert!(first);
        drop(b);
        let mut b = Ledger::connect(&src)?;
        assert_eq!(
            b.submit(alpha, "key-c", "", "", Some(&d), 34)?,
            (seq, false)
        );
        assert!(a.next(alpha)?.is_none());
        let q = "SELECT count(*) FROM bans WHERE account_id=95 AND reason='durability'";
        let count: i64 = match a {
            Ledger::Sqlite(c) => c.query_row(q, [], |r| r.get(0))?,
            #[cfg(feature = "postgres")]
            Ledger::Postgres(mut c) => c.query_one(q, &[])?.try_get(0)?,
        };
        assert_eq!(count, 1);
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
