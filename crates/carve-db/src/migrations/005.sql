-- Keep old IDs for foreign keys. A legacy ID has no verified login.
ALTER TABLE players RENAME TO old_players;
ALTER TABLE records RENAME TO old_records;
ALTER TABLE ghosts RENAME TO old_ghosts;
ALTER TABLE splits RENAME TO old_splits;
CREATE TABLE players (
    id INTEGER PRIMARY KEY,
    display_name TEXT NOT NULL CHECK(length(display_name) BETWEEN 1 AND 48)
) STRICT;
CREATE TABLE identities (
    provider TEXT NOT NULL, subject TEXT NOT NULL,
    account_id INTEGER NOT NULL REFERENCES players(id),
    PRIMARY KEY(provider,subject), UNIQUE(account_id,provider)
) STRICT, WITHOUT ROWID;
INSERT INTO players SELECT id,name FROM old_players;
INSERT INTO identities SELECT 'legacy',CAST(id AS TEXT),id FROM old_players;

CREATE TABLE runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    map INTEGER NOT NULL REFERENCES maps(id),
    map_sha256 BLOB NOT NULL CHECK(length(map_sha256)=32),
    supplement_sha256 BLOB NOT NULL CHECK(length(supplement_sha256)=32),
    rules_sha256 BLOB NOT NULL CHECK(length(rules_sha256)=32),
    track INTEGER NOT NULL, stage INTEGER NOT NULL, style INTEGER NOT NULL,
    player INTEGER NOT NULL REFERENCES players(id),
    tick_ns INTEGER NOT NULL, ticks INTEGER NOT NULL,
    elapsed_ns INTEGER NOT NULL CHECK(elapsed_ns>0),
    jumps INTEGER NOT NULL, strafes INTEGER NOT NULL, sync INTEGER NOT NULL,
    played INTEGER NOT NULL DEFAULT (unixepoch()), finish_speed INTEGER,
    cgh_sha256 BLOB CHECK(length(cgh_sha256)=32),
    cin_sha256 BLOB CHECK(length(cin_sha256)=32),
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','invalidated'))
) STRICT;
-- legacy_rules is a transaction-local, domain-separated conversion table.
-- Zero content hashes mean unknown pre-v5 geometry.
INSERT INTO runs(id,map,map_sha256,supplement_sha256,rules_sha256,track,stage,style,player,
                 tick_ns,ticks,elapsed_ns,jumps,strafes,sync,played,finish_speed)
    SELECT r.id,r.map,zeroblob(32),zeroblob(32),m.digest,r.track,r.stage,r.style,r.player,
           r.tick_ns,r.ticks,r.elapsed_ns,r.jumps,r.strafes,r.sync,r.played,r.finish_speed
    FROM old_records r JOIN legacy_rules m ON m.rules=r.rules;
UPDATE sqlite_sequence SET seq=max(seq,ifnull((SELECT seq FROM sqlite_sequence WHERE name='old_records'),0)) WHERE name='runs';
DROP TABLE legacy_rules;
CREATE TABLE personal_bests(id INTEGER PRIMARY KEY REFERENCES runs(id)) STRICT;
INSERT INTO personal_bests SELECT id FROM runs;
CREATE VIEW records AS SELECT r.* FROM runs r JOIN personal_bests p ON p.id=r.id WHERE r.status='active';
CREATE TABLE ghosts (
    record INTEGER PRIMARY KEY REFERENCES runs(id), frames BLOB NOT NULL
) STRICT;
CREATE TABLE splits (
    record INTEGER REFERENCES runs(id), ordinal INTEGER,
    kind INTEGER NOT NULL, number INTEGER NOT NULL, tick INTEGER NOT NULL,
    elapsed_ns INTEGER NOT NULL, speed INTEGER, PRIMARY KEY(record,ordinal)
) STRICT, WITHOUT ROWID;
INSERT INTO ghosts SELECT * FROM old_ghosts;
INSERT INTO splits SELECT * FROM old_splits;
DROP TABLE old_ghosts;
DROP TABLE old_splits;
DROP TABLE old_records;
DROP TABLE old_players;
CREATE INDEX leaderboard ON runs(map,rules_sha256,track,stage,style,map_sha256,supplement_sha256,elapsed_ns,id) WHERE status='active';
CREATE INDEX completed ON runs(player,style,map) WHERE stage=0 AND track=0 AND status='active';
CREATE TRIGGER immutable_run BEFORE UPDATE OF id,map,map_sha256,supplement_sha256,rules_sha256,
 track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,played,finish_speed,cgh_sha256,cin_sha256
 ON runs BEGIN SELECT RAISE(ABORT,'immutable attempt'); END;
CREATE TRIGGER invalidation_only BEFORE UPDATE OF status ON runs
 WHEN OLD.status!='active' OR NEW.status!='invalidated' BEGIN SELECT RAISE(ABORT,'one-way invalidation'); END;
CREATE TRIGGER keep_run BEFORE DELETE ON runs BEGIN SELECT RAISE(ABORT,'append-only attempts'); END;

CREATE TABLE IF NOT EXISTS zone_meta (
    map INTEGER NOT NULL,track INTEGER NOT NULL,kind INTEGER NOT NULL,number INTEGER NOT NULL,branch INTEGER NOT NULL,
    source_id INTEGER NOT NULL,target TEXT NOT NULL,phys_clamp REAL NOT NULL,
    PRIMARY KEY(map,track,kind,number,branch),
    FOREIGN KEY(map,track,kind,number,branch) REFERENCES zones ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE TABLE map_tiers (
    map INTEGER PRIMARY KEY REFERENCES maps(id), tier INTEGER CHECK(tier BETWEEN 1 AND 8),
    provenance TEXT NOT NULL
) STRICT;
CREATE TABLE roles (
    account_id INTEGER REFERENCES players(id), role TEXT NOT NULL,
    expires INTEGER, PRIMARY KEY(account_id,role)
) STRICT, WITHOUT ROWID;
CREATE TABLE bans (
    id INTEGER PRIMARY KEY, account_id INTEGER, network TEXT, expires INTEGER, reason TEXT NOT NULL,
    revoked INTEGER, CHECK(account_id IS NOT NULL OR network IS NOT NULL)
) STRICT;
CREATE TABLE mutes (
    account_id INTEGER PRIMARY KEY REFERENCES players(id), expires INTEGER, reason TEXT NOT NULL
) STRICT;
CREATE TABLE reports (
    id INTEGER PRIMARY KEY, reporter INTEGER NOT NULL, account_id INTEGER NOT NULL, reason TEXT NOT NULL,
    cin_sha256 BLOB NOT NULL CHECK(length(cin_sha256)=32), created INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
CREATE TABLE anticheat_flags (
    id INTEGER PRIMARY KEY, account_id INTEGER NOT NULL, kind TEXT NOT NULL, tick INTEGER NOT NULL,
    cin_sha256 BLOB NOT NULL CHECK(length(cin_sha256)=32), created INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
CREATE TABLE audit_log (
    id INTEGER PRIMARY KEY, actor INTEGER NOT NULL, action TEXT NOT NULL, detail TEXT NOT NULL,
    created INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
CREATE TRIGGER immutable_audit BEFORE UPDATE ON audit_log BEGIN SELECT RAISE(ABORT,'immutable audit'); END;
CREATE TRIGGER keep_audit BEFORE DELETE ON audit_log BEGIN SELECT RAISE(ABORT,'append-only audit'); END;
PRAGMA user_version=5;
