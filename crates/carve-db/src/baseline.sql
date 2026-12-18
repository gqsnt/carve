-- Installed v9 layout, including the archival and control tables.
-- Preserve physical column order, type affinity and STRICT boundaries.
PRAGMA application_id = 0x43525645;

CREATE TABLE catalog (
    name TEXT PRIMARY KEY COLLATE NOCASE,
    current_id INTEGER REFERENCES maps(id)
) STRICT, WITHOUT ROWID;

CREATE TABLE maps (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL COLLATE NOCASE,
    revision INTEGER NOT NULL,
    UNIQUE(name, revision)
) STRICT;

CREATE TABLE zones (
    map INTEGER REFERENCES maps(id),
    track INTEGER,
    kind INTEGER,
    number INTEGER,
    x0 REAL NOT NULL, y0 REAL NOT NULL, z0 REAL NOT NULL,
    x1 REAL NOT NULL, y1 REAL NOT NULL, z1 REAL NOT NULL,
    spawn_x REAL, spawn_y REAL, spawn_z REAL,
    pitch REAL, yaw REAL,
    speed_limit REAL NOT NULL,
    branch INTEGER, brush INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(map, track, kind, number, branch)
) STRICT, WITHOUT ROWID;

CREATE TABLE players (
    id INTEGER PRIMARY KEY,
    display_name TEXT NOT NULL CHECK(length(display_name) BETWEEN 1 AND 48)
) STRICT;

CREATE TABLE personal_bests(id INTEGER PRIMARY KEY REFERENCES runs(id)) STRICT;

CREATE TABLE ghosts (
    record INTEGER PRIMARY KEY REFERENCES runs(id), frames BLOB NOT NULL
) STRICT;

CREATE TABLE splits (
    record INTEGER REFERENCES runs(id), ordinal INTEGER,
    kind INTEGER NOT NULL, number INTEGER NOT NULL, tick INTEGER NOT NULL,
    elapsed_ns INTEGER NOT NULL, speed INTEGER, PRIMARY KEY(record,ordinal)
) STRICT, WITHOUT ROWID;

CREATE TABLE zone_meta (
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
, chat_context TEXT NOT NULL DEFAULT '') STRICT;

CREATE TABLE anticheat_flags (
    id INTEGER PRIMARY KEY, account_id INTEGER NOT NULL, kind TEXT NOT NULL, tick INTEGER NOT NULL,
    cin_sha256 BLOB NOT NULL CHECK(length(cin_sha256)=32), created INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;

CREATE TABLE audit_log (
    id INTEGER PRIMARY KEY, actor INTEGER NOT NULL, action TEXT NOT NULL, detail TEXT NOT NULL,
    created INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;

CREATE TRIGGER keep_audit BEFORE DELETE ON audit_log BEGIN SELECT RAISE(ABORT,'append-only audit'); END;

CREATE TABLE sim_revisions (
 map_sha256 BLOB NOT NULL CHECK(length(map_sha256)=32),
 supplement_sha256 BLOB NOT NULL CHECK(length(supplement_sha256)=32),
 revision_sha256 BLOB NOT NULL CHECK(length(revision_sha256)=32),
 PRIMARY KEY (map_sha256,supplement_sha256)
) STRICT;

CREATE TABLE identities (
    issuer TEXT NOT NULL, provider TEXT NOT NULL, subject TEXT NOT NULL,
    account_id INTEGER NOT NULL REFERENCES players(id),
    PRIMARY KEY (issuer,provider,subject)
) STRICT, WITHOUT ROWID;

CREATE INDEX identity_account ON identities(account_id);

CREATE TABLE "runs" (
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
, cin_inline BLOB CHECK(cin_inline IS NULL
                      OR (cin_sha256 IS NOT NULL AND length(cin_inline) BETWEEN 9 AND 4096))) STRICT;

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

CREATE TABLE audit_detail (
    event INTEGER PRIMARY KEY REFERENCES audit_log(id),
    target INTEGER, body TEXT NOT NULL
);

CREATE TABLE erased_accounts (
    account_id INTEGER PRIMARY KEY REFERENCES players(id)
);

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

CREATE TABLE hub_presence(
 hub TEXT PRIMARY KEY, label TEXT NOT NULL, endpoint TEXT NOT NULL,
 players INTEGER NOT NULL, capacity INTEGER NOT NULL, seen BIGINT NOT NULL);

CREATE TABLE hub_commands(
 seq INTEGER PRIMARY KEY, hub TEXT NOT NULL, map TEXT NOT NULL, submitted BIGINT NOT NULL,
 completed BIGINT, outcome TEXT, request_key TEXT, activated BIGINT, verb TEXT NOT NULL DEFAULT 'rotate', channel TEXT NOT NULL DEFAULT '' CHECK(length(channel)<=48));

CREATE INDEX hub_waiting ON hub_commands(hub,seq) WHERE completed IS NULL;

CREATE UNIQUE INDEX hub_request ON hub_commands(hub,request_key);

CREATE TABLE publication(scope INTEGER NOT NULL,subject INTEGER NOT NULL,epoch INTEGER NOT NULL,PRIMARY KEY(scope,subject)) STRICT, WITHOUT ROWID;

CREATE INDEX publication_cursor ON publication(epoch);

CREATE INDEX personal_times ON runs(player,map,track,stage,style,elapsed_ns,id) WHERE status IN ('active','restored','legacy');

CREATE INDEX map_delta ON runs(map,id);

CREATE TRIGGER policy_roles_INSERT AFTER INSERT ON roles BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

CREATE TRIGGER policy_roles_UPDATE AFTER UPDATE ON roles BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

CREATE TRIGGER policy_roles_DELETE AFTER DELETE ON roles BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

CREATE TRIGGER policy_bans_INSERT AFTER INSERT ON bans BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

CREATE TRIGGER policy_bans_UPDATE AFTER UPDATE ON bans BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

CREATE TRIGGER policy_bans_DELETE AFTER DELETE ON bans BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

CREATE TRIGGER policy_mutes_INSERT AFTER INSERT ON mutes BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

CREATE TRIGGER policy_mutes_UPDATE AFTER UPDATE ON mutes BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

CREATE TRIGGER policy_mutes_DELETE AFTER DELETE ON mutes BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

CREATE INDEX hub_channel ON hub_commands(hub, channel, seq) WHERE verb='rotate';

CREATE TABLE account_entitlements (
    account_id BIGINT NOT NULL REFERENCES players(id),
    tag TEXT NOT NULL CHECK(length(tag) BETWEEN 1 AND 48),
    expires_at BIGINT CHECK(expires_at IS NULL OR expires_at>0),
    source TEXT NOT NULL CHECK(length(source) BETWEEN 1 AND 80),
    PRIMARY KEY(account_id, tag)
);

CREATE TRIGGER immutable_proof BEFORE UPDATE OF cin_inline ON runs
                     BEGIN SELECT RAISE(ABORT,'immutable attempt'); END;

CREATE TRIGGER policy_account_entitlements_INSERT AFTER INSERT ON account_entitlements BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

CREATE TRIGGER policy_account_entitlements_UPDATE AFTER UPDATE ON account_entitlements BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

CREATE TRIGGER policy_account_entitlements_DELETE AFTER DELETE ON account_entitlements BEGIN INSERT INTO publication(scope,subject,epoch)
 VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
 ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch; END;

PRAGMA user_version = 9;
