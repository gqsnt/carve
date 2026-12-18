//! Exact v9 SQLite layout, PostgreSQL upgrades and common administrative semantics.
use anyhow::{Context, Result};
use carve_db::{
    Principal, RecordId,
    admin::Role,
    authority::{Eligibility, Operation, Provision, manage},
    hub::Source,
};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

enum Inspect {
    Lite(rusqlite::Connection),
    #[cfg(feature = "postgres")]
    Pg(Box<postgres::Client>),
}
impl Inspect {
    fn exec(&mut self, sql: &str) -> Result<()> {
        match self {
            Self::Lite(c) => c.execute_batch(sql)?,
            #[cfg(feature = "postgres")]
            Self::Pg(c) => c.batch_execute(sql)?,
        }
        Ok(())
    }
    fn scalar(&mut self, sql: &str) -> Result<i64> {
        Ok(match self {
            Self::Lite(c) => c.query_row(sql, [], |r| r.get(0))?,
            #[cfg(feature = "postgres")]
            Self::Pg(c) => c.query_one(sql, &[])?.try_get(0)?,
        })
    }
    fn run_digest(&mut self) -> Result<[u8; 32]> {
        // Every immutable field including nullable speeds and content hashes.
        let mut h = Sha256::new();
        let fields = "id,map,track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,played,finish_speed,sim_version,map_sha256,supplement_sha256,rules_sha256,cgh_sha256,cin_sha256";
        let columns = fields
            .split(',')
            .map(|s| {
                if s.ends_with("_sha256") {
                    match self {
                        Self::Lite(_) => format!("lower(hex({s}))"),
                        #[cfg(feature = "postgres")]
                        Self::Pg(_) => format!("coalesce(encode({s},'hex'),'')"),
                    }
                } else {
                    format!("coalesce(cast({s} as text),'NULL')")
                }
            })
            .collect::<Vec<_>>()
            .join("||','||");
        let sql = format!("SELECT {columns} FROM runs ORDER BY id");
        match self {
            Self::Lite(c) => {
                for r in c.prepare(&sql)?.query_map([], |r| r.get::<_, String>(0))? {
                    h.update(r?);
                }
            }
            #[cfg(feature = "postgres")]
            Self::Pg(c) => {
                for r in c.query(&sql, &[])? {
                    h.update(r.try_get::<_, String>(0)?)
                }
            }
        }
        Ok(h.finalize().into())
    }
    fn seed(&mut self, version: u8) -> Result<()> {
        match self {
            Self::Lite(_) => {
                assert_eq!(version, 9);
                self.exec(include_str!("../src/baseline.sql"))?;
                self.exec(
                    "INSERT INTO maps(id,name,revision) VALUES(1,'course',9);
                    INSERT INTO players VALUES (42,'archival'),(43,'previous');
                    INSERT INTO identities VALUES('@pre8','test','42',42),('@pre8','test','43',43);
                    INSERT INTO roles VALUES(42,'Admin',NULL);
                    INSERT INTO audit_log(actor,action,detail) VALUES(42,'report','pre-v8');
                    INSERT INTO audit_detail(event,body) VALUES(1,'sensitive legacy detail');
                    INSERT INTO hub_presence VALUES('lobby','main','localhost',1,32,1);
                    INSERT INTO hub_commands(hub,map,submitted) VALUES('lobby','course',1);",
                )?;
            }
            #[cfg(feature = "postgres")]
            Self::Pg(_) => {
                self.exec("CREATE SCHEMA carve;SET search_path=carve,pg_catalog")?;
                self.exec(include_str!("../src/pg/schema.sql"))?;
                self.exec(include_str!("../src/pg/v6.sql"))?;
                if version >= 7 {
                    self.exec(include_str!("../src/pg/v7.sql"))?;
                }
                self.exec("INSERT INTO maps(name,revision) VALUES('course',9)")?;
            }
        }
        #[cfg(feature = "postgres")]
        if matches!(self, Self::Pg(_)) {
            self.exec("INSERT INTO players VALUES (42,'archival'),(43,'previous');
            INSERT INTO identities VALUES('test','42',42),('test','43',43);
            INSERT INTO roles VALUES(42,'Admin',NULL);
            INSERT INTO audit_log(actor,action,detail) VALUES(42,'report','sensitive legacy detail');
            CREATE TABLE hub_presence(hub TEXT PRIMARY KEY,label TEXT NOT NULL,endpoint TEXT NOT NULL,players INTEGER NOT NULL,capacity INTEGER NOT NULL,seen BIGINT NOT NULL);
            INSERT INTO hub_presence VALUES('lobby','main','localhost',1,32,1);")?;
            self.exec("CREATE TABLE hub_commands(seq bigserial PRIMARY KEY, hub TEXT NOT NULL, map TEXT NOT NULL, submitted BIGINT NOT NULL,completed BIGINT,outcome TEXT);
            INSERT INTO hub_commands(hub,map,submitted) VALUES('lobby','course',1);")?;
        }
        self.seed_runs(42, 43)?;
        self.exec("INSERT INTO splits(record,ordinal,kind,number,tick,elapsed_ns,speed) VALUES(1,0,1,1,20,200000000,1000);")?;
        let sha = self.sha_literal("a5");
        self.exec(&format!("INSERT INTO reports(reporter,account_id,reason,cin_sha256) VALUES(43,42,'report',{sha})"))?;
        if version >= 7 {
            self.exec("UPDATE reports SET chat_context='keep original'")?
        }
        #[cfg(feature = "postgres")]
        if version == 8 {
            self.exec(include_str!("../src/pg/v8.sql"))?;
            self.exec(
                "ALTER TABLE hub_commands ADD COLUMN request_key TEXT;
                ALTER TABLE hub_commands ADD COLUMN activated BIGINT;
                ALTER TABLE hub_commands ADD COLUMN verb TEXT NOT NULL DEFAULT 'rotate';
                CREATE UNIQUE INDEX hub_request ON hub_commands(hub,request_key);",
            )?;
        }
        Ok(())
    }
    fn sha_literal(&self, hex: &str) -> String {
        let hex = hex.repeat(32);
        match self {
            Self::Lite(_) => format!("x'{hex}'"),
            #[cfg(feature = "postgres")]
            Self::Pg(_) => format!("decode('{hex}','hex')"),
        }
    }
    fn seed_runs(&mut self, a: i64, b: i64) -> Result<()> {
        for (i, (player, ticks)) in [(a, 125), (b, 113), (a, 102)].into_iter().enumerate() {
            let h = self.sha_literal("ab");
            let g = self.sha_literal("cf");
            self.exec(&format!("INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,played,finish_speed,cgh_sha256,cin_sha256,sim_version)
                VALUES(1,{h},{g},{h},0,0,0,{player},10000000,{ticks},{ticks}0000000,4,9,8000,100,14,{g},{h},'css_bhop_v1')"))?;
            if i > 0 {
                self.exec("INSERT INTO personal_bests SELECT max(id) FROM runs")?;
            }
        }
        Ok(())
    }
}
fn exercise(mut db: Inspect, source: Source, version: u8) -> Result<()> {
    db.seed(version)?;
    let digest = db.run_digest()?;
    let pa = Principal::new("A", "test", "42")?;
    let pb = Principal::new("B", "test", "42")?;
    let operate = |p: &Principal, action| -> Result<i64> {
        Ok(
            manage(source.clone(), Operation::Account(p.clone(), action))?
                .context("missing account")?
                .0,
        )
    };
    let a = operate(&pa, Provision::Reserve)?;
    let b = operate(&pb, Provision::Reserve)?;
    assert!(a > 0 && b > 0 && a != b && a != 42 && b != 42);
    assert_eq!(operate(&pa, Provision::Role(Role::Moderator))?, a);
    assert_eq!(
        db.scalar("SELECT count(*) FROM hub_commands WHERE channel='' AND map='course'")?,
        1
    );
    let account = carve_db::AccountId(a);
    let claim = |tag: &str, expires| {
        manage(
            source.clone(),
            Operation::Entitle(account, tag.into(), expires),
        )
    };
    assert!(claim("Bad tag", None).is_err());
    assert_eq!(claim("vip", Some(500))?, Some(account));
    assert_eq!(
        db.scalar("SELECT expires_at FROM account_entitlements WHERE tag='vip'")?,
        500
    );
    assert_eq!(claim("vip", None)?, Some(account));
    assert_eq!(db.scalar("SELECT count(*) FROM account_entitlements WHERE expires_at IS NULL AND source='operator'")?,1);
    manage(source.clone(), Operation::Revoke(account, "vip".into()))?;
    assert_eq!(db.scalar("SELECT count(*) FROM account_entitlements")?, 0);
    claim("vip", None)?;
    assert_eq!(operate(&pa, Provision::Mute)?, a);
    assert_eq!(operate(&pa, Provision::Ban)?, a);
    assert_eq!(digest, db.run_digest()?);
    for (table, count) in [
        ("runs", 3),
        ("records", 2),
        ("splits", 1),
        ("hub_commands", 1),
        ("hub_presence", 1),
        ("reports", 1),
        ("players", 4),
        ("identities", 4),
    ] {
        assert_eq!(db.scalar(&format!("SELECT count(*) FROM {table}"))?, count);
    }
    if version >= 7 {
        assert_eq!(
            db.scalar("SELECT count(*) FROM reports WHERE chat_context='keep original'")?,
            1
        );
    }
    for table in ["roles", "mutes", "bans"] {
        assert_eq!(
            db.scalar(&format!(
                "SELECT count(*) FROM {table} WHERE account_id={a}"
            ))?,
            1
        );
        assert_eq!(
            db.scalar(&format!(
                "SELECT count(*) FROM {table} WHERE account_id={b}"
            ))?,
            0
        );
    }
    db.seed_runs(a, b)?;
    let sha = db.sha_literal("42");
    db.exec(&format!("UPDATE players SET display_name='private name' WHERE id={a};
        INSERT INTO reports(reporter,account_id,reason,cin_sha256,chat_context) VALUES
        ({b},{a},'private reason',{sha},'private body'),({a},{b},'private reason',{sha},'private chat');"))?;
    let digest = db.run_digest()?;
    let review = |state| manage(source.clone(), Operation::Review(RecordId(6), state));
    for (state, pb, winner) in [
        (Eligibility::PendingReview, 4, 5),
        (Eligibility::Active, 6, 6),
        (Eligibility::Invalidated, 4, 5),
        (Eligibility::Restored, 6, 6),
        (Eligibility::Active, 6, 6),
        (Eligibility::Invalidated, 4, 5),
        (Eligibility::Active, 6, 6),
    ] {
        review(state)?;
        assert_eq!(
            db.scalar(&format!("SELECT count(*) FROM records WHERE player={a}"))?,
            1
        );
        assert_eq!(
            db.scalar(&format!("SELECT id FROM records WHERE player={a}"))?,
            pb
        );
        assert_eq!(
            db.scalar(&format!(
                "SELECT id FROM records WHERE player IN ({a},{b}) ORDER BY elapsed_ns,id LIMIT 1"
            ))?,
            winner
        );
        assert_eq!(
            db.scalar(&format!(
                "SELECT count(*) FROM runs WHERE id=6 AND status='{}'",
                state.as_str()
            ))?,
            1
        );
    }
    assert!(review(Eligibility::Active).is_err());
    let events = db.scalar("SELECT count(*) FROM audit_log")?;
    operate(&pa, Provision::Erase)?;
    assert_eq!(db.scalar("SELECT count(*) FROM audit_log")?, events + 1);
    assert_eq!(db.scalar("SELECT count(*) FROM account_entitlements")?, 0);
    assert!(claim("vip", None).is_err());
    assert!(db.exec("DELETE FROM audit_log").is_err());
    assert!(db.exec("UPDATE runs SET player=42").is_err());
    assert_eq!(digest, db.run_digest()?);
    // Erasing an unrelated issuer's #42 must preserve the older account.
    assert_eq!(
        db.scalar("SELECT count(*) FROM audit_detail WHERE body LIKE '%sensitive%'")?,
        1
    );
    manage(
        source.clone(),
        Operation::EraseLocal(carve_db::AccountId(42)),
    )?;
    assert_eq!(db.run_digest()?, digest);
    for query in [
        "SELECT count(*) FROM players WHERE display_name LIKE 'private%'",
        "SELECT count(*) FROM reports WHERE chat_context LIKE 'private%' OR reason LIKE 'private%'",
        "SELECT count(*) FROM audit_detail WHERE body LIKE '%sensitive%'",
        "SELECT count(*) FROM audit_log WHERE detail LIKE '%sensitive%'",
        "SELECT count(*) FROM identities WHERE issuer='A'",
    ] {
        assert_eq!(db.scalar(query)?, 0);
    }
    assert_ne!(operate(&pa, Provision::Reserve)?, a);
    assert_eq!(operate(&pb, Provision::Reserve)?, b);
    db.exec("ALTER TABLE hub_commands RENAME COLUMN outcome TO unsupported")?;
    assert!(operate(&pb, Provision::Reserve).is_err());
    println!(
        "schema {version}->9 rows and SHA-256 preserved {digest:x?}, two issuers, prior PB, review, erasure, incompatible Hub rejected"
    );
    Ok(())
}
#[test]
fn sqlite_conformance() -> Result<()> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    std::fs::create_dir_all(&dir)?;
    {
        let v = 9;
        let path = dir.join(format!(
            "schema-{}-{}-{v}.sqlite",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed()?.as_nanos()
        ));
        exercise(
            Inspect::Lite(rusqlite::Connection::open(&path)?),
            Source::Sqlite(path),
            v,
        )?;
    }
    Ok(())
}
#[cfg(feature = "postgres")]
#[test]
#[ignore = "tools/bench/pg-cluster.sh"]
fn postgres_conformance() -> Result<()> {
    let dsn = std::env::var("CARVE_TEST_POSTGRES")?;
    let host = std::path::PathBuf::from(std::env::var("PGHOST")?).canonicalize()?;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scratch")
        .canonicalize()?;
    anyhow::ensure!(
        host.parent() == Some(&root)
            && host.join("data/postmaster.pid").is_file()
            && dsn
                == format!(
                    "host={} dbname=postgres user={}",
                    host.display(),
                    std::env::var("PGUSER")?
                ),
        "private test cluster required"
    );
    let mut admin = postgres::Client::connect(&dsn, postgres::NoTls)?;
    for version in [6, 7, 8] {
        let name = format!("conformance_{version}_{}", std::process::id());
        admin.batch_execute(&format!("CREATE DATABASE {name}"))?;
        let uri = dsn.replace("dbname=postgres", &format!("dbname={name}"));
        let c = postgres::Client::connect(&uri, postgres::NoTls)?;
        exercise(Inspect::Pg(Box::new(c)), Source::Postgres(uri), version)?;
    }
    Ok(())
}

fn fresh(label: &str) -> Result<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tests");
    fs::create_dir_all(&dir)?;
    Ok(dir.join(format!(
        "{}-{}-{}.sqlite",
        label,
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed()?.as_nanos()
    )))
}

#[test]
fn rejects_pre_v9_and_foreign_databases_without_mutation() -> Result<()> {
    for version in 1..=8 {
        let path = fresh("old")?;
        if let Some(root) = std::env::var_os("CARVE_PREVIOUS_SCHEMAS") {
            fs::copy(
                Path::new(&root).join(format!("pre-{version}.sqlite")),
                &path,
            )?;
        } else {
            Connection::open(&path)?.execute_batch(&format!(
                "PRAGMA application_id=0x43525645; PRAGMA user_version={version};
                 CREATE TABLE preserved(x); INSERT INTO preserved VALUES(123);"
            ))?;
        }
        let old = Sha256::digest(fs::read(&path)?);
        let failure = carve_db::Sqlite::open(&path)
            .err()
            .context("unexpected upgrade")?;
        assert_eq!(
            failure.to_string(),
            format!("schema v{version}: open once with Carve 0.4.11 to upgrade to v9")
        );
        assert_eq!(Sha256::digest(fs::read(&path)?), old);
        println!("v{version} refused unchanged {old:x}");
    }
    for ddl in [
        "CREATE TABLE hub_presence(x)",
        "PRAGMA application_id=0x43525645;PRAGMA user_version=9",
        "PRAGMA application_id=1234;PRAGMA user_version=9",
    ] {
        let path = fresh("foreign")?;
        Connection::open(&path)?.execute_batch(ddl)?;
        let old = Sha256::digest(fs::read(&path)?);
        assert!(carve_db::Sqlite::open(&path).is_err());
        assert_eq!(Sha256::digest(fs::read(&path)?), old);
    }
    let path = fresh("damaged")?;
    drop(carve_db::Sqlite::open(&path)?);
    Connection::open(&path)?.execute_batch("DROP TRIGGER policy_bans_INSERT")?;
    assert!(carve_db::Sqlite::open(&path).is_err());
    Ok(())
}

fn columns(c: &Connection, sql: &str) -> Result<Vec<String>> {
    Ok(c.prepare(sql)?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

// Normalize whitespace only. Include defaults, collations, partial indexes,
// WITHOUT ROWID, generated columns and all automatically created indexes.
fn structure(c: &Connection) -> Result<Vec<String>> {
    let mut objects = columns(
        c,
        "SELECT type||' '||name||' '||sql FROM sqlite_schema
        WHERE name NOT LIKE 'sqlite_%' AND sql IS NOT NULL ORDER BY type,name",
    )?;
    assert_eq!(objects.len(), 55);
    for (kind, expected) in [
        ("table ", 25),
        ("index ", 11),
        ("trigger ", 18),
        ("view records ", 1),
    ] {
        assert_eq!(
            objects.iter().filter(|x| x.starts_with(kind)).count(),
            expected
        );
    }
    for line in &mut objects {
        *line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    for sql in [
        "SELECT printf('%s/%d/%s/%s/%d/%s/%d/%d',s.name,x.cid,x.name,x.type,x.\"notnull\",quote(x.dflt_value),x.pk,x.hidden)
         FROM sqlite_schema s,pragma_table_xinfo(s.name) x WHERE s.type IN ('table','view') ORDER BY s.name,x.cid",
        "SELECT printf('%s/%d/%d/%s/%d/%s/%d',s.name,x.seqno,x.cid,x.name,x.desc,x.coll,x.key)
         FROM sqlite_schema s,pragma_index_xinfo(s.name) x WHERE s.type='index' ORDER BY s.name,x.seqno",
        "SELECT printf('%s/%d/%d/%s/%s/%s/%s/%s/%s',s.name,f.id,f.seq,f.\"table\",f.\"from\",f.\"to\",f.on_update,f.on_delete,f.match)
         FROM sqlite_schema s,pragma_foreign_key_list(s.name) f WHERE s.type='table' ORDER BY s.name,f.id,f.seq",
    ] { objects.extend(columns(c,sql)?); }
    assert_eq!(
        c.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?,
        9
    );
    assert_eq!(
        c.query_row("PRAGMA application_id", [], |r| r.get::<_, u32>(0))?,
        0x43525645
    );
    assert!(
        c.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none()
    );
    Ok(objects)
}

fn snapshot(path: &Path) -> Result<(Vec<String>, [u8; 32])> {
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let names = columns(
        &c,
        "SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name",
    )?;
    let counts = names
        .iter()
        .map(|t| {
            c.query_row(
                &format!("SELECT count(*) FROM \"{}\"", t.replace('"', "\"\"")),
                [],
                |row| row.get::<_, i64>(0),
            )
        })
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut h = Sha256::new();
    let mut stmt = c.prepare("SELECT * FROM runs ORDER BY id")?;
    let width = stmt.column_count();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        for col in 0..width {
            let value = row.get_ref(col)?;
            h.update(format!("{value:?}\n"));
        }
    }
    let hash: [u8; 32] = h.finalize().into();
    println!(
        "{} tables counts {counts:?}, complete runs sha256 {}",
        names.len(),
        carve_db::blob::hex(hash)
    );
    Ok((
        names
            .into_iter()
            .zip(counts)
            .map(|(name, n)| format!("{name}={n}"))
            .collect(),
        hash,
    ))
}

#[test]
fn sqlite_baseline_matches_installed_legacy_and_owner_copy() -> Result<()> {
    let path = fresh("baseline")?;
    drop(carve_db::Sqlite::open(&path)?);
    let db = Connection::open(&path)?;
    let installed = structure(&db)?;
    let digest = |v: &[String]| format!("{:x}", Sha256::digest(v.join("\n")));
    // Computed from an untouched 0.4.11 (1f1f8bf) v1→v9 installation,
    // including the Rust-installed publication, control and proof DDL.
    assert_eq!(
        digest(&installed),
        "228cfd351d503d027654092efc35e327d5d9699a75da0f0546525a85e353ec57"
    );
    println!("fresh v9 shape {}", digest(&installed));
    for label in ["CARVE_LEGACY_V9", "CARVE_OWNER_V9_COPY"] {
        let Some(reference) = std::env::var_os(label) else {
            continue;
        };
        let path = fresh("reference")?;
        fs::copy(reference, &path)?;
        let previous = structure(&Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)?;
        println!("{label} v9 shape {}", digest(&previous));
        assert_eq!(installed, previous);
        let before = snapshot(&path)?;
        drop(carve_db::Sqlite::open(&path)?);
        assert_eq!(snapshot(&path)?, before);
        assert_eq!(structure(&Connection::open(&path)?)?, previous);
    }
    db.execute_batch("PRAGMA foreign_keys=ON; INSERT INTO players VALUES(1,'test'); INSERT INTO maps VALUES(1,'test',1);")?;
    let insert = |n, hash: Option<Vec<u8>>| {
        db.execute(
        "INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,cin_sha256,cin_inline)
        VALUES(1,zeroblob(32),zeroblob(32),zeroblob(32),0,0,0,1,10000000,100,1000000000,1,1,0,?1,zeroblob(?2))",
        rusqlite::params![hash,n])
    };
    assert!(insert(8, Some(vec![7; 32])).is_err());
    insert(9, Some(vec![7; 32]))?;
    insert(4096, Some(vec![7; 32]))?;
    assert!(insert(4097, Some(vec![7; 32])).is_err());
    assert!(insert(4096, None).is_err());
    Ok(())
}
