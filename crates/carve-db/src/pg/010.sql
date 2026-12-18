ALTER TABLE sim_revisions ADD FOREIGN KEY (revision_sha256) REFERENCES sim_revision_objects(packed_sha256);
ALTER TABLE maps ADD COLUMN map_sha256 bytea CHECK(length(map_sha256)=32);
CREATE UNIQUE INDEX map_gameplay ON maps(lower(name),map_sha256) WHERE map_sha256 IS NOT NULL;
ALTER TABLE runs ADD COLUMN revision_sha256 bytea REFERENCES sim_revision_objects(packed_sha256);
ALTER TABLE runs ADD COLUMN provenance text NOT NULL DEFAULT 'verified_carve'
 CHECK(provenance IN ('verified_carve','legacy_imported','unknown_legacy'))
 CHECK(provenance<>'legacy_imported' OR (cin_sha256 IS NULL AND cgh_sha256 IS NULL
       AND cin_inline IS NULL AND revision_sha256 IS NULL));
ALTER TABLE runs DISABLE TRIGGER invalidation_only;
UPDATE runs SET revision_sha256=s.revision_sha256 FROM sim_revisions s
 WHERE runs.sim_version<>'legacy' AND runs.map_sha256=s.map_sha256
 AND runs.supplement_sha256=s.supplement_sha256;
UPDATE runs SET provenance='unknown_legacy' WHERE sim_version='legacy' AND cin_sha256 IS NULL;
ALTER TABLE runs ENABLE TRIGGER invalidation_only;
-- The existing row guard compares all non-status fields. Also reject
-- explicit assignments to these identity columns, including no-op updates.
-- An insert guard leaves unresolved historical rows reviewable.
CREATE FUNCTION require_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'verified run requires revision';
END $$;
CREATE TRIGGER insert_run BEFORE INSERT ON runs FOR EACH ROW
 WHEN (NEW.provenance='verified_carve' AND NEW.revision_sha256 IS NULL)
 EXECUTE FUNCTION require_revision();
CREATE TRIGGER immutable_run BEFORE UPDATE OF revision_sha256,provenance ON runs
 FOR EACH STATEMENT EXECUTE FUNCTION immutable();
CREATE OR REPLACE VIEW records AS SELECT r.* FROM runs r JOIN personal_bests p ON p.id=r.id
 WHERE r.status IN ('active','restored','legacy');

ALTER TABLE incident_pins ADD COLUMN revision_sha256 bytea REFERENCES sim_revision_objects(packed_sha256);
UPDATE incident_pins SET revision_sha256=s.revision_sha256 FROM sim_revisions s
 WHERE incident_pins.map_sha256=s.map_sha256 AND incident_pins.supplement_sha256=s.supplement_sha256;
ALTER TABLE incident_pins ALTER COLUMN revision_sha256 SET NOT NULL;
CREATE TRIGGER immutable_pin BEFORE UPDATE OR DELETE OR TRUNCATE ON incident_pins
 FOR EACH STATEMENT EXECUTE FUNCTION immutable();
UPDATE meta SET schema_version=10;
