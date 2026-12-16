
-- No v7 row records an issuer. Never implicitly let the first issuer
-- presenting an equal number claim an older player's history/privileges.
ALTER TABLE identities RENAME TO pre8_identities;
CREATE TABLE identities (
    issuer TEXT NOT NULL, provider TEXT NOT NULL, subject TEXT NOT NULL,
    account_id BIGINT NOT NULL REFERENCES players(id),
    PRIMARY KEY (issuer,provider,subject)
);
INSERT INTO identities SELECT CASE WHEN account_id < 0 THEN '@device' ELSE '@pre8' END,
    provider,subject,account_id FROM pre8_identities;
DROP TABLE pre8_identities;
CREATE INDEX identity_account ON identities(account_id);

DROP VIEW records;
DROP INDEX retained_runs;
DROP INDEX leaderboard;
DROP INDEX completed;
ALTER TABLE runs DROP CONSTRAINT runs_status_check;
ALTER TABLE runs ADD CONSTRAINT runs_status_check CHECK(status IN ('active','pending_review','restored','invalidated','legacy'));
ALTER TABLE runs DISABLE TRIGGER invalidation_only;
UPDATE runs SET status='legacy' WHERE status='active' AND sim_version='legacy';
ALTER TABLE runs ENABLE TRIGGER invalidation_only;

CREATE VIEW records AS SELECT r.* FROM runs r JOIN personal_bests p ON p.id=r.id
 WHERE r.status IN ('active','restored','legacy');
CREATE INDEX retained_runs ON runs(map_sha256,supplement_sha256) WHERE cin_sha256 IS NOT NULL;
CREATE INDEX leaderboard ON runs(map,rules_sha256,sim_version,track,stage,style,map_sha256,supplement_sha256,elapsed_ns,id)
 WHERE status IN ('active','restored','legacy');
CREATE INDEX completed ON runs(player,style,map) WHERE stage=0 AND track=0 AND status IN ('active','restored','legacy');

CREATE OR REPLACE FUNCTION invalidation_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NOT ((OLD.status IN ('active','restored') AND NEW.status IN ('pending_review','invalidated'))
 OR (OLD.status='pending_review' AND NEW.status IN ('active','invalidated'))
 OR (OLD.status='invalidated' AND NEW.status IN ('active','restored'))
 OR (OLD.status='restored' AND NEW.status='active'))
 OR (to_jsonb(OLD) - 'status') IS DISTINCT FROM (to_jsonb(NEW) - 'status') THEN
    RAISE EXCEPTION 'invalid eligibility transition or immutable attempt';
 END IF;
 RETURN NEW;
END $$;

ALTER TABLE audit_log DISABLE TRIGGER immutable_audit;

-- v7 could have free-form reasons, names and IPs in the immutable log.
-- Preserve the event IDs and timeline. Move private text into erasable rows.
CREATE TABLE audit_detail (
    event BIGINT PRIMARY KEY REFERENCES audit_log(id),
    target BIGINT, body TEXT NOT NULL
);
INSERT INTO audit_detail(event,body) SELECT id,detail FROM audit_log;
UPDATE audit_log SET detail='pre-v8' WHERE detail<>'';
CREATE TABLE erased_accounts (
    account_id BIGINT PRIMARY KEY REFERENCES players(id)
);

-- v7 incidents have no proof of origin. A missing pin means unqualified.
CREATE TABLE incident_pins (
    report BIGINT UNIQUE REFERENCES reports(id),
    flag BIGINT UNIQUE REFERENCES anticheat_flags(id),
    map_sha256 BYTEA NOT NULL, supplement_sha256 BYTEA NOT NULL,
    rules_sha256 BYTEA NOT NULL CHECK(length(rules_sha256)=32),
    sim_version TEXT NOT NULL, CHECK((report IS NULL) <> (flag IS NULL)),
    FOREIGN KEY(map_sha256,supplement_sha256) REFERENCES sim_revisions
);
CREATE INDEX incident_revision ON incident_pins(map_sha256,supplement_sha256);

ALTER TABLE audit_log ENABLE TRIGGER immutable_audit;

CREATE TABLE IF NOT EXISTS hub_presence(
 hub TEXT PRIMARY KEY, label TEXT NOT NULL, endpoint TEXT NOT NULL,
 players INTEGER NOT NULL, capacity INTEGER NOT NULL, seen BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS hub_commands(
 seq BIGSERIAL PRIMARY KEY, hub TEXT NOT NULL, map TEXT NOT NULL, submitted BIGINT NOT NULL,
 completed BIGINT, outcome TEXT);
CREATE INDEX IF NOT EXISTS hub_waiting ON hub_commands(hub,seq) WHERE completed IS NULL;
UPDATE meta SET schema_version=8;
