-- Executed once under a transaction-scoped schema lock.
CREATE TABLE meta (
 singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
 schema_version integer NOT NULL,
 epoch bigint NOT NULL DEFAULT 0
);
INSERT INTO meta(schema_version) VALUES(5);

-- A transactional counter, not nextval(). Subsequent writers wait for the
-- previous transaction, so visibility can never skip a slower prior commit.
CREATE FUNCTION changed() RETURNS void LANGUAGE plpgsql AS $$
DECLARE n bigint;
BEGIN
 UPDATE meta SET epoch=epoch+1 RETURNING epoch INTO STRICT n;
 PERFORM pg_notify('carve_changed',n::text);
END $$;

CREATE TABLE players (
 id bigint PRIMARY KEY,
 display_name text NOT NULL CHECK(octet_length(display_name) BETWEEN 1 AND 48)
);
CREATE TABLE identities (
 provider text NOT NULL, subject text NOT NULL,
 account_id bigint UNIQUE NOT NULL REFERENCES players(id),
 PRIMARY KEY(provider,subject)
);
CREATE TABLE maps (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
 name text NOT NULL, revision bigint NOT NULL, UNIQUE(name,revision)
);
CREATE TABLE catalog (name text PRIMARY KEY, current_id bigint REFERENCES maps(id));
CREATE TABLE zones (
 map bigint REFERENCES maps(id), track integer, kind integer, number integer, branch integer,
 brush integer NOT NULL, coords real[] NOT NULL CHECK(cardinality(coords) IN (6,11)),
 timer_limit real NOT NULL, phys_clamp real NOT NULL, source_id bigint NOT NULL, target text NOT NULL,
 PRIMARY KEY(map,track,kind,number,branch)
);
CREATE TABLE map_tiers (
 map bigint PRIMARY KEY REFERENCES maps(id), tier integer CHECK(tier BETWEEN 1 AND 8),
 provenance text NOT NULL
);
CREATE TABLE runs (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, map bigint NOT NULL REFERENCES maps(id),
 map_sha256 bytea NOT NULL CHECK(octet_length(map_sha256)=32),
 supplement_sha256 bytea NOT NULL CHECK(octet_length(supplement_sha256)=32),
 rules_sha256 bytea NOT NULL CHECK(octet_length(rules_sha256)=32),
 track integer NOT NULL, stage integer NOT NULL, style integer NOT NULL,
 player bigint NOT NULL REFERENCES players(id),
 tick_ns bigint NOT NULL, ticks bigint NOT NULL, elapsed_ns bigint NOT NULL CHECK(elapsed_ns>0),
 jumps bigint NOT NULL, strafes bigint NOT NULL, sync integer NOT NULL,
 played bigint NOT NULL DEFAULT (extract(epoch from now())::bigint), finish_speed bigint,
 cgh_sha256 bytea CHECK(octet_length(cgh_sha256)=32),
 cin_sha256 bytea CHECK(octet_length(cin_sha256)=32),
 status text NOT NULL DEFAULT 'active' CHECK(status IN ('active','invalidated'))
);
CREATE TABLE personal_bests(id bigint PRIMARY KEY REFERENCES runs(id));
CREATE VIEW records AS SELECT r.* FROM runs r JOIN personal_bests p ON p.id=r.id WHERE r.status='active';
CREATE TABLE splits (
 record bigint REFERENCES runs(id), ordinal integer,
 kind integer NOT NULL, number integer NOT NULL, tick bigint NOT NULL,
 elapsed_ns bigint NOT NULL, speed bigint, PRIMARY KEY(record,ordinal)
);
CREATE INDEX leaderboard ON runs(map,rules_sha256,track,stage,style,map_sha256,supplement_sha256,elapsed_ns,id) WHERE status='active';
CREATE INDEX completed ON runs(player,style,map) WHERE stage=0 AND track=0 AND status='active';
CREATE TABLE roles (
 account_id bigint REFERENCES players(id), role text NOT NULL,
 expires bigint, PRIMARY KEY(account_id,role)
);
CREATE TABLE bans (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, account_id bigint, network text, expires bigint, reason text NOT NULL,
 revoked bigint, CHECK(account_id IS NOT NULL OR network IS NOT NULL)
);
CREATE TABLE mutes (
 account_id bigint PRIMARY KEY REFERENCES players(id), expires bigint, reason text NOT NULL
);
CREATE TABLE reports (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, reporter bigint NOT NULL, account_id bigint NOT NULL, reason text NOT NULL,
 cin_sha256 bytea NOT NULL CHECK(octet_length(cin_sha256)=32), created bigint NOT NULL DEFAULT (extract(epoch from now())::bigint)
);
CREATE TABLE anticheat_flags (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, account_id bigint NOT NULL, kind text NOT NULL, tick bigint NOT NULL,
 cin_sha256 bytea NOT NULL CHECK(octet_length(cin_sha256)=32), created bigint NOT NULL DEFAULT (extract(epoch from now())::bigint)
);
CREATE TABLE audit_log (
 id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, actor bigint NOT NULL, action text NOT NULL, detail text NOT NULL,
 created bigint NOT NULL DEFAULT (extract(epoch from now())::bigint)
);
CREATE FUNCTION immutable() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 RAISE EXCEPTION 'append-only table %', TG_TABLE_NAME;
END $$;
CREATE FUNCTION invalidation_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF OLD.status <> 'active' OR NEW.status <> 'invalidated'
  OR (to_jsonb(OLD) - 'status') IS DISTINCT FROM (to_jsonb(NEW) - 'status') THEN
    RAISE EXCEPTION 'only invalidation is permitted';
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER immutable_audit BEFORE UPDATE OR DELETE OR TRUNCATE ON audit_log FOR EACH STATEMENT EXECUTE FUNCTION immutable();
CREATE TRIGGER keep_run BEFORE DELETE OR TRUNCATE ON runs FOR EACH STATEMENT EXECUTE FUNCTION immutable();
CREATE TRIGGER invalidation_only BEFORE UPDATE ON runs FOR EACH ROW EXECUTE FUNCTION invalidation_only();
CREATE FUNCTION policy_changed() RETURNS trigger LANGUAGE plpgsql SET search_path=carve,pg_catalog AS $$
BEGIN
 PERFORM changed();
 RETURN NULL;
END $$;
-- Privileges may also be granted directly by the database owner.
CREATE TRIGGER role_change AFTER INSERT OR UPDATE OR DELETE ON roles FOR EACH STATEMENT EXECUTE FUNCTION policy_changed();
CREATE TRIGGER ban_change AFTER INSERT OR UPDATE OR DELETE ON bans FOR EACH STATEMENT EXECUTE FUNCTION policy_changed();
CREATE TRIGGER mute_change AFTER INSERT OR UPDATE OR DELETE ON mutes FOR EACH STATEMENT EXECUTE FUNCTION policy_changed();
