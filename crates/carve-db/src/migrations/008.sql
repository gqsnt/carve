
-- No v7 row records an issuer. Never implicitly let the first issuer
-- presenting an equal number claim an older player's history/privileges.
ALTER TABLE identities RENAME TO pre8_identities;
CREATE TABLE identities (
    issuer TEXT NOT NULL, provider TEXT NOT NULL, subject TEXT NOT NULL,
    account_id INTEGER NOT NULL REFERENCES players(id),
    PRIMARY KEY (issuer,provider,subject)
) STRICT, WITHOUT ROWID;
INSERT INTO identities SELECT CASE WHEN account_id < 0 THEN '@device' ELSE '@pre8' END,
    provider,subject,account_id FROM pre8_identities;
DROP TABLE pre8_identities;
CREATE INDEX identity_account ON identities(account_id);

-- SQLite cannot widen a CHECK constraint in place. All referring tables
-- keep their IDs. The caller runs foreign_key_check before commit.
DROP VIEW records;
CREATE TABLE revised_runs (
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
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','pending_review','restored','invalidated','legacy')),
    sim_version TEXT NOT NULL DEFAULT 'legacy'
) STRICT;
INSERT INTO revised_runs SELECT * FROM runs;
UPDATE revised_runs SET status='legacy' WHERE status='active' AND sim_version='legacy';
UPDATE sqlite_sequence SET seq=max(seq,ifnull((SELECT seq FROM sqlite_sequence WHERE name='runs'),0))
 WHERE name='revised_runs';
DROP TABLE runs;
ALTER TABLE revised_runs RENAME TO runs;

CREATE VIEW records AS SELECT r.* FROM runs r JOIN personal_bests p ON p.id=r.id
 WHERE r.status IN ('active','restored','legacy');
CREATE INDEX retained_runs ON runs(map_sha256,supplement_sha256) WHERE cin_sha256 IS NOT NULL;
CREATE INDEX leaderboard ON runs(map,rules_sha256,sim_version,track,stage,style,map_sha256,supplement_sha256,elapsed_ns,id)
 WHERE status IN ('active','restored','legacy');
CREATE INDEX completed ON runs(player,style,map) WHERE stage=0 AND track=0 AND status IN ('active','restored','legacy');
CREATE TRIGGER immutable_run BEFORE UPDATE OF sim_version,id,map,map_sha256,supplement_sha256,rules_sha256,
 track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,played,finish_speed,cgh_sha256,cin_sha256
 ON runs BEGIN SELECT RAISE(ABORT,'immutable attempt'); END;
CREATE TRIGGER invalidation_only BEFORE UPDATE OF status ON runs
 WHEN NOT ((OLD.status IN ('active','restored') AND NEW.status IN ('pending_review','invalidated'))
 OR (OLD.status='pending_review' AND NEW.status IN ('active','invalidated'))
 OR (OLD.status='invalidated' AND NEW.status IN ('active','restored'))
 OR (OLD.status='restored' AND NEW.status='active')) BEGIN SELECT RAISE(ABORT,'invalid eligibility transition'); END;
CREATE TRIGGER keep_run BEFORE DELETE ON runs BEGIN SELECT RAISE(ABORT,'append-only attempts'); END;

DROP TRIGGER immutable_audit;

-- v7 could have free-form reasons, names and IPs in the immutable log.
-- Preserve the event IDs and timeline. Move private text into erasable rows.
CREATE TABLE audit_detail (
    event INTEGER PRIMARY KEY REFERENCES audit_log(id),
    target INTEGER, body TEXT NOT NULL
);
INSERT INTO audit_detail(event,body) SELECT id,detail FROM audit_log;
UPDATE audit_log SET detail='pre-v8' WHERE detail<>'';
CREATE TABLE erased_accounts (
    account_id INTEGER PRIMARY KEY REFERENCES players(id)
);

-- v7 incidents have no proof of origin. A missing pin means unqualified.
CREATE TABLE incident_pins (
    report INTEGER UNIQUE REFERENCES reports(id),
    flag INTEGER UNIQUE REFERENCES anticheat_flags(id),
    map_sha256 BLOB NOT NULL, supplement_sha256 BLOB NOT NULL,
    rules_sha256 BLOB NOT NULL CHECK(length(rules_sha256)=32),
    sim_version TEXT NOT NULL, CHECK((report IS NULL) <> (flag IS NULL)),
    FOREIGN KEY(map_sha256,supplement_sha256) REFERENCES sim_revisions
);
CREATE INDEX incident_revision ON incident_pins(map_sha256,supplement_sha256);

CREATE TRIGGER immutable_audit BEFORE UPDATE ON audit_log BEGIN SELECT RAISE(ABORT,'immutable audit'); END;

CREATE TABLE IF NOT EXISTS hub_presence(
 hub TEXT PRIMARY KEY, label TEXT NOT NULL, endpoint TEXT NOT NULL,
 players INTEGER NOT NULL, capacity INTEGER NOT NULL, seen BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS hub_commands(
 seq INTEGER PRIMARY KEY, hub TEXT NOT NULL, map TEXT NOT NULL, submitted BIGINT NOT NULL,
 completed BIGINT, outcome TEXT);
CREATE INDEX IF NOT EXISTS hub_waiting ON hub_commands(hub,seq) WHERE completed IS NULL;
PRAGMA user_version=8;
