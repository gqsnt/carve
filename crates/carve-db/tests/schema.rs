//! Exact v9, v10 and v11 SQLite layouts, PostgreSQL upgrades and common administrative semantics.
use anyhow::{Context, Result};
use carve_db::{
    Principal, RecordId,
    admin::Role,
    authority::{Banned, Eligibility, Operation, Provision, SanctionKey, manage, manage_with_key},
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
                assert!(matches!(version, 9 | 10));
                self.exec(include_str!("../src/sqlite/v9.sql"))?;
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
                self.exec(include_str!("../src/pg/v5.sql"))?;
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
        self.seed_runs(42, 43, false)?;
        self.exec("INSERT INTO splits(record,ordinal,kind,number,tick,elapsed_ns,speed) VALUES(1,0,1,1,20,200000000,1000);")?;
        let sha = self.sha_literal("a5");
        self.exec(&format!("INSERT INTO reports(reporter,account_id,reason,cin_sha256) VALUES(43,42,'report',{sha})"))?;
        if version >= 7 {
            self.exec("UPDATE reports SET chat_context='keep original'")?
        }
        #[cfg(feature = "postgres")]
        if version >= 8 && matches!(self, Self::Pg(_)) {
            self.exec(include_str!("../src/pg/v8.sql"))?;
            self.exec(
                "ALTER TABLE hub_commands ADD COLUMN request_key TEXT;
                ALTER TABLE hub_commands ADD COLUMN activated BIGINT;
                ALTER TABLE hub_commands ADD COLUMN verb TEXT NOT NULL DEFAULT 'rotate';
                CREATE UNIQUE INDEX hub_request ON hub_commands(hub,request_key);",
            )?;
        }
        #[cfg(feature = "postgres")]
        if version >= 9 && matches!(self, Self::Pg(_)) {
            self.exec(include_str!("../src/pg/009.sql"))?;
            self.exec(
                "ALTER TABLE runs ADD COLUMN cin_inline BYTEA CHECK(cin_inline IS NULL
                  OR (cin_sha256 IS NOT NULL AND octet_length(cin_inline) BETWEEN 9 AND 4096));
                CREATE TRIGGER entitlement_change AFTER INSERT OR UPDATE OR DELETE
                ON account_entitlements FOR EACH STATEMENT EXECUTE FUNCTION policy_changed();
                UPDATE meta SET schema_version=9;",
            )?;
            self.exec(include_str!("../src/pg/publication.sql"))?;
        }
        if version == 10 {
            match self {
                Self::Lite(_) => self.exec(include_str!("../src/sqlite/v10.sql"))?,
                #[cfg(feature = "postgres")]
                Self::Pg(_) => {
                    self.exec(include_str!("../src/pg/schema.sql"))?;
                    self.exec(include_str!("../src/pg/010.sql"))?;
                }
            }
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
    fn seed_runs(&mut self, a: i64, b: i64, v10: bool) -> Result<()> {
        // Unmounted synthetic rows must never claim a verified object.
        let (column, value) = if v10 {
            (",provenance", ",'unknown_legacy'")
        } else {
            ("", "")
        };
        for (i, (player, ticks)) in [(a, 125), (b, 113), (a, 102)].into_iter().enumerate() {
            let h = self.sha_literal("ab");
            let g = self.sha_literal("cf");
            self.exec(&format!("INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,played,finish_speed,cgh_sha256,cin_sha256,sim_version{column})
                VALUES(1,{h},{g},{h},0,0,0,{player},10000000,{ticks},{ticks}0000000,4,9,8000,100,14,{g},{h},'css_bhop_v1'{value})"))?;
            if i > 0 {
                self.exec("INSERT INTO personal_bests SELECT max(id) FROM runs")?;
            }
        }
        Ok(())
    }
}
fn revocations(db: &mut Inspect, source: &Source) -> Result<()> {
    let epoch = "SELECT coalesce(max(epoch),0) FROM publication";
    let before = db.scalar(epoch)?;
    let revoke = |issuer: &str, kid: &str, reason: &str| {
        manage(
            source.clone(),
            Operation::RevokeKey {
                issuer: issuer.into(),
                kid: kid.into(),
                reason: reason.into(),
            },
        )
    };
    let clear = || {
        manage(
            source.clone(),
            Operation::UnrevokeKey {
                issuer: "east".into(),
                kid: "one".into(),
            },
        )
    };
    for (iss, kid, reason) in [
        ("@outside", "one", "why"),
        ("east", "", "why"),
        (
            "east", "one", "
",
        ),
        ("east", "one", &"x".repeat(513)),
    ] {
        assert!(revoke(iss, kid, reason).is_err());
    }
    assert!(clear().is_err());
    assert_eq!(db.scalar(epoch)?, before);
    revoke("east", "one", "rotation")?;
    assert_eq!(db.scalar(epoch)?, before + 1);
    assert_eq!(db.scalar("SELECT count(*) FROM revoked_keys WHERE issuer='east' AND kid='one' AND reason='rotation' AND revoked_at>0")?,1);
    revoke("east", "one", "retire")?;
    assert_eq!(db.scalar(epoch)?, before + 2);
    revoke("west", "one", "rotation")?;
    revoke("east", "two", "rotation")?;
    assert_eq!(db.scalar("SELECT count(*) FROM revoked_keys")?, 3);
    clear()?;
    assert_eq!(db.scalar(epoch)?, before + 5);
    assert_eq!(
        db.scalar("SELECT count(*) FROM revoked_keys WHERE issuer='west' OR kid='two'")?,
        2
    );
    assert_eq!(
        db.scalar("SELECT count(*) FROM revoked_keys WHERE issuer='east' AND kid='one'")?,
        0
    );
    assert_eq!(
        db.scalar("SELECT count(*) FROM audit_log WHERE action IN ('revoke-key','unrevoke-key')")?,
        5
    );
    assert_eq!(
        db.scalar("SELECT epoch FROM publication WHERE scope=0 AND subject=0")?,
        before + 5
    );
    Ok(())
}

fn exercise(mut db: Inspect, source: Source, version: u8) -> Result<()> {
    db.seed(version)?;
    let digest = db.run_digest()?;
    let pa = Principal::new("A", "test", "42")?;
    let pb = Principal::new("B", "test", "42")?;
    let key = SanctionKey::from_bytes([42; 32]);
    let operate = |p: &Principal, action| -> Result<i64> {
        Ok(manage_with_key(
            source.clone(),
            Operation::Account(p.clone(), action),
            Some(&key),
        )?
        .context("missing account")?
        .0)
    };
    let a = operate(&pa, Provision::Reserve)?;
    let b = operate(&pb, Provision::Reserve)?;
    assert!(a > 0 && b > 0 && a != b && a != 42 && b != 42);
    assert_eq!(operate(&pa, Provision::Role(Role::Moderator))?, a);
    assert_eq!(
        db.scalar("SELECT count(*) FROM hub_commands WHERE channel='' AND map='course'")?,
        1
    );
    assert_eq!(db.scalar("SELECT count(*) FROM account_entitlements")?, 0);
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
    db.seed_runs(a, b, true)?;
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
    let missing = manage(
        source.clone(),
        Operation::Account(pa.clone(), Provision::Erase),
    )
    .unwrap_err();
    assert!(missing.to_string().contains("sanction_hmac_key_file"));
    assert_eq!(db.scalar("SELECT count(*) FROM audit_log")?, events);
    assert_eq!(
        db.scalar("SELECT count(*) FROM identities WHERE issuer='A'")?,
        1
    );
    db.exec(&format!(
        "INSERT INTO account_entitlements(account_id,tag,source) VALUES({a},'member','private');
          UPDATE bans SET network='127.0.0.1',reason='private ban' WHERE account_id={a}"
    ))?;
    operate(&pa, Provision::Erase)?;
    assert_eq!(db.scalar("SELECT count(*) FROM sanction_blocks")?, 1);
    let known = "f48ffb84a83213aec68990717b485a62e511241dcc52106bdbdc97764b8ff0f9";
    let token = match db {
        Inspect::Lite(_) => format!("x'{known}'"),
        #[cfg(feature = "postgres")]
        Inspect::Pg(_) => format!("decode('{known}','hex')"),
    };
    assert_eq!(db.scalar(&format!("SELECT count(*) FROM sanction_blocks WHERE token_hmac={token} AND expires IS NULL AND reason='active ban'"))?,1);
    for table in ["roles", "mutes", "identities", "account_entitlements"] {
        assert_eq!(
            db.scalar(&format!(
                "SELECT count(*) FROM {table} WHERE account_id={a}"
            ))?,
            0
        );
    }
    assert_eq!(db.scalar(&format!("SELECT count(*) FROM bans WHERE account_id={a} AND network IS NULL AND reason='[erased]'"))?,1);
    assert_eq!(
        db.scalar(&format!(
            "SELECT count(*) FROM players WHERE id={a} AND display_name='[erased]'"
        ))?,
        1
    );
    let players = db.scalar("SELECT count(*) FROM players")?;
    assert!(operate(&pa, Provision::Reserve).unwrap_err().is::<Banned>());
    assert!(
        manage(
            source.clone(),
            Operation::Account(pa.clone(), Provision::Reserve)
        )
        .is_err()
    );
    let service = match &source {
        Source::Sqlite(path) => {
            carve_db::StorageService::sqlite_with_key(path, &[], Some(key.clone()))?
        }
        #[cfg(feature = "postgres")]
        Source::Postgres(dsn) => carve_db::StorageService::postgres_with_key(
            dsn,
            carve_db::FileBlobStore::new(Path::new(&std::env::var("PGHOST")?).join("sanctions"))?,
            &[],
            Some(key.clone()),
        )?,
    };
    let lookup = |p: &Principal| -> Result<i64> {
        let ticket = service.lookup(p.clone())?;
        let limit = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if let Some(admission) = ticket.poll()? {
                return Ok(admission.id.0);
            }
            anyhow::ensure!(std::time::Instant::now() < limit, "lookup timeout");
            std::thread::yield_now()
        }
    };
    assert!(lookup(&pa).unwrap_err().is::<Banned>());
    assert_eq!(db.scalar("SELECT count(*) FROM players")?, players);
    assert_eq!(db.scalar("SELECT count(*) FROM audit_log")?, events + 1);
    assert_eq!(db.scalar("SELECT count(*) FROM account_entitlements")?, 0);
    assert_eq!(db.scalar("SELECT count(*) FROM hub_presence")?, 1);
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
    assert_eq!(db.scalar("SELECT count(*) FROM sanction_blocks")?, 1);
    assert_eq!(
        manage_with_key(
            source.clone(),
            Operation::Account(pa.clone(), Provision::Unban),
            Some(&key)
        )?,
        None
    );
    assert_eq!(db.scalar("SELECT count(*) FROM sanction_blocks")?, 0);
    let again = lookup(&pa)?;
    assert!(again > a);
    assert_eq!(operate(&pa, Provision::Reserve)?, again);
    assert_eq!(operate(&pb, Provision::Reserve)?, b);
    // Expired and revoked bans retain nothing, even when both existed.
    db.exec(&format!(
        "INSERT INTO bans(account_id,expires,reason,revoked)
         VALUES({b},1,'old',NULL),({b},NULL,'revoked',1)"
    ))?;
    manage(
        source.clone(),
        Operation::Account(pb.clone(), Provision::Erase),
    )?;
    assert_eq!(db.scalar("SELECT count(*) FROM sanction_blocks")?, 0);
    let new_b = lookup(&pb)?;
    assert!(new_b > b);
    // Two identities and multiple finite active bans retain two keyed
    // tokens to the latest deadline. The shorter one cannot win.
    let later = i64::try_from(std::time::UNIX_EPOCH.elapsed()?.as_secs())? + 3600;
    db.exec(&format!(
        "INSERT INTO identities VALUES('B','test','43',{new_b});
        INSERT INTO bans(account_id,expires,reason)
          VALUES({new_b},{later},'a'),({new_b},{later}-1,'b')"
    ))?;
    operate(&pb, Provision::Erase)?;
    assert_eq!(
        db.scalar(&format!(
            "SELECT count(*) FROM sanction_blocks WHERE expires={later}"
        ))?,
        2
    );
    assert!(lookup(&pb).unwrap_err().is::<Banned>());
    assert!(
        lookup(&Principal::new("B", "test", "43")?)
            .unwrap_err()
            .is::<Banned>()
    );
    db.exec("UPDATE sanction_blocks SET expires=1")?;
    assert!(lookup(&pb)? > new_b);
    assert_eq!(db.scalar("SELECT count(*) FROM sanction_blocks")?, 0);
    println!(
        "active-ban erasure: plaintext gone, HMAC vector exact, unkeyed erase rolled back, blocked login allocated no ID, operator unban, no active ban, two linked subjects, max expiry and purge passed"
    );
    drop(service);
    revocations(&mut db, &source)?;
    db.exec("ALTER TABLE hub_commands RENAME COLUMN outcome TO unsupported")?;
    assert!(operate(&pb, Provision::Reserve).is_err());
    println!(
        "schema {version}->11 rows and SHA-256 preserved {digest:x?}, two issuers, prior PB, review, erasure, incompatible Hub rejected"
    );
    Ok(())
}
#[test]
fn sqlite_conformance() -> Result<()> {
    for v in [9, 10] {
        let path = fresh(&format!("schema-{v}"))?;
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
    for version in [6, 7, 8, 9, 10] {
        let name = format!("conformance_{version}_{}", std::process::id());
        admin.batch_execute(&format!("CREATE DATABASE {name}"))?;
        let uri = dsn.replace("dbname=postgres", &format!("dbname={name}"));
        let c = postgres::Client::connect(&uri, postgres::NoTls)?;
        exercise(Inspect::Pg(Box::new(c)), Source::Postgres(uri), version)?;
    }
    migrations::postgres(&mut admin, &dsn, &host)?;
    Ok(())
}

#[path = "schema/migrations.rs"]
mod migrations;

fn fresh(label: &str) -> Result<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scratch/w24");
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
        "PRAGMA application_id=0x43525645;PRAGMA user_version=10",
        "PRAGMA application_id=0x43525645;PRAGMA user_version=11",
        "PRAGMA application_id=0x43525645;PRAGMA user_version=12",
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
fn structure(c: &Connection, version: u32) -> Result<Vec<String>> {
    let mut objects = columns(
        c,
        "SELECT type||' '||name||' '||sql FROM sqlite_schema
        WHERE name NOT LIKE 'sqlite_%' AND sql IS NOT NULL ORDER BY type,name",
    )?;
    let (tables, indexes, triggers) = match version {
        9 => (25, 11, 18),
        10 => (28, 16, 25),
        11 => (29, 17, 28),
        _ => anyhow::bail!("unexpected version"),
    };
    assert_eq!(objects.len(), tables + indexes + triggers + 1);
    for (kind, expected) in [
        ("table ", tables),
        ("index ", indexes),
        ("trigger ", triggers),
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
        version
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
        "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT IN ('map_packages','sanction_blocks','sim_revision_objects','revoked_keys') ORDER BY name",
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
    let width = stmt.column_index("cin_inline")? + 1;
    assert_eq!(width, 22);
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
    let installed = structure(&db, 11)?;
    let digest = |v: &[String]| format!("{:x}", Sha256::digest(v.join("\n")));
    let v9 = Connection::open_in_memory()?;
    v9.execute_batch(include_str!("../src/sqlite/v9.sql"))?;
    let old = structure(&v9, 9)?;
    // Untouched 0.4.11 (1f1f8bf) v1→v9 installation, including the
    // Rust-installed publication, control and proof DDL.
    assert_eq!(
        digest(&old),
        "228cfd351d503d027654092efc35e327d5d9699a75da0f0546525a85e353ec57"
    );
    let path = fresh("installed-v10")?;
    let v10 = Connection::open(&path)?;
    v10.execute_batch(include_str!("../src/sqlite/v9.sql"))?;
    v10.execute_batch(include_str!("../src/sqlite/v10.sql"))?;
    let ten = structure(&v10, 10)?;
    assert_eq!(
        digest(&ten),
        "f13f4fe67af50a1e68460e07885651b5df4e87848c43008b57628c4dde72cd86"
    );
    drop(v10);
    drop(carve_db::Sqlite::open(&path)?);
    assert_eq!(
        structure(
            &Connection::open(path.with_extension("sqlite.v10.bak"))?,
            10
        )?,
        ten
    );
    assert_eq!(structure(&Connection::open(&path)?, 11)?, installed);
    // The audit lookup is the sole addition to an already installed v11.
    let mut previous = installed.clone();
    previous.retain(|line| {
        !line.starts_with("index audit_by_detail ") && !line.starts_with("audit_by_detail/")
    });
    assert_eq!(
        digest(&previous),
        "bb5490d8ddd4cda942c86fab3a61b7b4d74796a28183c709811d152ce1bb542d"
    );
    assert_eq!(
        digest(&installed),
        "5609f581998b3d28b5ac60ab56ba7b53c2863cb9cf0b588120db889c3b05359d"
    );
    Connection::open(&path)?.execute_batch("DROP INDEX audit_by_detail")?;
    drop(carve_db::Sqlite::open(&path)?);
    assert_eq!(structure(&Connection::open(&path)?, 11)?, installed);
    println!("fresh v11 shape {}", digest(&installed));
    println!(
        "installed v10 {} → v11 {}",
        digest(&ten),
        digest(&installed)
    );
    for label in ["embedded", "CARVE_LEGACY_V9", "CARVE_OWNER_V9_COPY"] {
        let path = if label == "embedded" {
            let path = fresh("embedded")?;
            Connection::open(&path)?.execute_batch(include_str!("../src/sqlite/v9.sql"))?;
            path
        } else {
            let Some(reference) = std::env::var_os(label) else {
                continue;
            };
            let reference = Path::new(&reference);
            let path = fresh("reference")?;
            fs::copy(reference, &path)?;
            let root = reference.with_extension("sqlite.blobs");
            if root.is_dir() {
                for entry in fs::read_dir(root)? {
                    let shard = entry?;
                    if !shard.file_type()?.is_dir() {
                        continue;
                    }
                    let dest = path.with_extension("sqlite.blobs").join(shard.file_name());
                    fs::create_dir_all(&dest)?;
                    for file in fs::read_dir(shard.path())? {
                        let file = file?;
                        if file.file_type()?.is_file() {
                            fs::copy(file.path(), dest.join(file.file_name()))?;
                        }
                    }
                }
            }
            path
        };
        let previous = structure(
            &Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
            9,
        )?;
        assert_eq!(previous, old);
        let before = snapshot(&path)?;
        drop(carve_db::Sqlite::open(&path)?);
        assert_eq!(snapshot(&path)?, before);
        let backup = path.with_extension("sqlite.v9.bak");
        assert_eq!(snapshot(&backup)?, before);
        assert_eq!(structure(&Connection::open(&backup)?, 9)?, previous);
        let upgraded = Connection::open(&path)?;
        let current = structure(&upgraded, 11)?;
        println!(
            "{label} v9 {} → v11 {}",
            digest(&previous),
            digest(&current)
        );
        assert_eq!(installed, current);
        if label == "CARVE_OWNER_V9_COPY" {
            for (query, expected) in [
                ("SELECT count(*) FROM maps", 71),
                ("SELECT count(*) FROM map_packages", 71),
                ("SELECT count(*) FROM runs", 66),
                (
                    "SELECT count(*) FROM runs WHERE provenance='unknown_legacy' AND sim_version='legacy' AND revision_sha256 IS NULL",
                    2,
                ),
                (
                    "SELECT count(*) FROM runs WHERE provenance='verified_carve' AND revision_sha256 IS NOT NULL",
                    64,
                ),
                (
                    "SELECT count(*) FROM runs WHERE cin_inline IS NULL AND cin_sha256 IS NOT NULL",
                    37,
                ),
                ("SELECT count(*) FROM sim_revision_objects", 2),
            ] {
                assert_eq!(
                    upgraded.query_row(query, [], |r| r.get::<_, i64>(0))?,
                    expected,
                    "{query}"
                );
            }
        }
        let saved = Sha256::digest(fs::read(&backup)?);
        drop(upgraded);
        drop(carve_db::Sqlite::open(&path)?);
        assert_eq!(Sha256::digest(fs::read(&backup)?), saved);
        if label != "embedded" {
            fs::remove_file(backup)?;
            fs::remove_file(&path)?;
            fs::remove_dir_all(path.with_extension("sqlite.blobs"))?;
        }
    }
    db.execute_batch("PRAGMA foreign_keys=ON; INSERT INTO players VALUES(1,'test'); INSERT INTO maps(id,name,revision) VALUES(1,'test',1);")?;
    let insert = |n, hash: Option<Vec<u8>>| {
        db.execute(
        "INSERT INTO runs(map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,cin_sha256,cin_inline,provenance)
        VALUES(1,zeroblob(32),zeroblob(32),zeroblob(32),0,0,0,1,10000000,100,1000000000,1,1,0,?1,zeroblob(?2),'unknown_legacy')",
        rusqlite::params![hash,n])
    };
    assert!(insert(8, Some(vec![7; 32])).is_err());
    insert(9, Some(vec![7; 32]))?;
    insert(4096, Some(vec![7; 32]))?;
    assert!(insert(4097, Some(vec![7; 32])).is_err());
    assert!(insert(4096, None).is_err());
    Ok(())
}
