-- Final SQLite layout. Fresh databases and installed v9 databases both
-- apply this delta to the frozen v9 shape in the same transaction. The
-- caller validates and inserts the packed objects before checking all FKs.
CREATE TABLE sim_revision_objects (
    packed_sha256 BLOB PRIMARY KEY CHECK(length(packed_sha256)=32),
    canonical_sha256 BLOB NOT NULL CHECK(length(canonical_sha256)=32),
    map_sha256 BLOB NOT NULL CHECK(length(map_sha256)=32),
    supplement_sha256 BLOB NOT NULL CHECK(length(supplement_sha256)=32),
    created INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
CREATE INDEX revision_canonical ON sim_revision_objects(canonical_sha256);
CREATE INDEX revision_content ON sim_revision_objects(map_sha256,supplement_sha256);
-- SQLite REPLACE skips DELETE triggers for connections with recursive
-- triggers disabled. A duplicate object remains a no-op on every handle.
CREATE TRIGGER insert_revision BEFORE INSERT ON sim_revision_objects
 WHEN EXISTS(SELECT 1 FROM sim_revision_objects WHERE packed_sha256=NEW.packed_sha256)
 BEGIN SELECT RAISE(IGNORE); END;
CREATE TRIGGER immutable_revision BEFORE UPDATE ON sim_revision_objects
 BEGIN SELECT RAISE(ABORT,'append-only revision objects'); END;
CREATE TRIGGER keep_revision BEFORE DELETE ON sim_revision_objects
 BEGIN SELECT RAISE(ABORT,'append-only revision objects'); END;

CREATE TABLE current_revisions (
    map_sha256 BLOB NOT NULL CHECK(length(map_sha256)=32),
    supplement_sha256 BLOB NOT NULL CHECK(length(supplement_sha256)=32),
    revision_sha256 BLOB NOT NULL REFERENCES sim_revision_objects(packed_sha256),
    PRIMARY KEY (map_sha256,supplement_sha256)
) STRICT;
INSERT INTO current_revisions SELECT * FROM sim_revisions;
DROP TABLE sim_revisions;
ALTER TABLE current_revisions RENAME TO sim_revisions;

ALTER TABLE runs ADD COLUMN revision_sha256 BLOB REFERENCES sim_revision_objects(packed_sha256);
ALTER TABLE runs ADD COLUMN provenance TEXT NOT NULL DEFAULT 'verified_carve'
    CHECK(provenance IN ('verified_carve','legacy_imported','unknown_legacy'))
    CHECK(provenance<>'legacy_imported' OR (cin_sha256 IS NULL AND cgh_sha256 IS NULL
          AND cin_inline IS NULL AND revision_sha256 IS NULL));
UPDATE runs SET revision_sha256=s.revision_sha256 FROM sim_revisions s
 WHERE runs.sim_version<>'legacy' AND runs.map_sha256=s.map_sha256
 AND runs.supplement_sha256=s.supplement_sha256;
UPDATE runs SET provenance='unknown_legacy' WHERE sim_version='legacy' AND cin_sha256 IS NULL;
-- Unresolved v9 rows stay reviewable, but no new verified run may be
-- inserted without its exact revision. Protect against REPLACE as well.
CREATE TRIGGER insert_run BEFORE INSERT ON runs BEGIN
 SELECT RAISE(ABORT,'verified run requires revision')
  WHERE NEW.provenance='verified_carve' AND NEW.revision_sha256 IS NULL;
 SELECT RAISE(ABORT,'immutable attempt') WHERE EXISTS(SELECT 1 FROM runs WHERE id=NEW.id);
END;
DROP TRIGGER immutable_run;
CREATE TRIGGER immutable_run BEFORE UPDATE OF sim_version,id,map,map_sha256,supplement_sha256,rules_sha256,
 track,stage,style,player,tick_ns,ticks,elapsed_ns,jumps,strafes,sync,played,finish_speed,cgh_sha256,cin_sha256,
 revision_sha256,provenance ON runs BEGIN SELECT RAISE(ABORT,'immutable attempt'); END;

-- Retain the content FK and additionally require one exact packed object.
CREATE TABLE pinned_incidents (
    report INTEGER UNIQUE REFERENCES reports(id),
    flag INTEGER UNIQUE REFERENCES anticheat_flags(id),
    map_sha256 BLOB NOT NULL, supplement_sha256 BLOB NOT NULL,
    rules_sha256 BLOB NOT NULL CHECK(length(rules_sha256)=32),
    sim_version TEXT NOT NULL,
    revision_sha256 BLOB NOT NULL REFERENCES sim_revision_objects(packed_sha256),
    CHECK((report IS NULL) <> (flag IS NULL)),
    FOREIGN KEY(map_sha256,supplement_sha256) REFERENCES sim_revisions
);
INSERT INTO pinned_incidents SELECT i.*,s.revision_sha256
 FROM incident_pins i LEFT JOIN sim_revisions s USING(map_sha256,supplement_sha256);
DROP TABLE incident_pins;
ALTER TABLE pinned_incidents RENAME TO incident_pins;
CREATE INDEX incident_revision ON incident_pins(map_sha256,supplement_sha256);
CREATE TRIGGER insert_pin BEFORE INSERT ON incident_pins
 WHEN EXISTS(SELECT 1 FROM incident_pins WHERE report=NEW.report OR flag=NEW.flag OR rowid=NEW.rowid)
 BEGIN SELECT RAISE(ABORT,'immutable incident pin'); END;
CREATE TRIGGER immutable_pin BEFORE UPDATE ON incident_pins
 BEGIN SELECT RAISE(ABORT,'immutable incident pin'); END;
CREATE TRIGGER keep_pin BEFORE DELETE ON incident_pins
 BEGIN SELECT RAISE(ABORT,'immutable incident pin'); END;

ALTER TABLE maps ADD COLUMN map_sha256 BLOB CHECK(length(map_sha256)=32);
CREATE UNIQUE INDEX map_gameplay ON maps(name COLLATE NOCASE,map_sha256) WHERE map_sha256 IS NOT NULL;
CREATE TABLE map_packages (
    name TEXT COLLATE NOCASE NOT NULL,
    directory_revision INTEGER NOT NULL,
    map_id INTEGER NOT NULL REFERENCES maps(id),
    map_sha256 BLOB CHECK(length(map_sha256)=32),
    first_seen INTEGER NOT NULL,
    PRIMARY KEY(name,directory_revision)
) STRICT, WITHOUT ROWID;
CREATE INDEX package_map ON map_packages(map_id);

CREATE TABLE sanction_blocks (
    token_hmac BLOB PRIMARY KEY CHECK(length(token_hmac)=32),
    expires INTEGER, reason TEXT NOT NULL, created INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE INDEX sanction_expiry ON sanction_blocks(expires) WHERE expires IS NOT NULL;

PRAGMA user_version = 10;
