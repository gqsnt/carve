ALTER TABLE runs ADD COLUMN sim_version TEXT NOT NULL DEFAULT 'legacy';
DROP INDEX leaderboard;
CREATE INDEX retained_runs ON runs(map_sha256,supplement_sha256) WHERE cin_sha256 IS NOT NULL;
CREATE INDEX leaderboard ON runs(map,rules_sha256,sim_version,track,stage,style,map_sha256,supplement_sha256,elapsed_ns,id) WHERE status='active';
CREATE TABLE sim_revisions (
 map_sha256 bytea NOT NULL CHECK(length(map_sha256)=32),
 supplement_sha256 bytea NOT NULL CHECK(length(supplement_sha256)=32),
 revision_sha256 bytea NOT NULL CHECK(length(revision_sha256)=32),
 PRIMARY KEY (map_sha256,supplement_sha256)
);
CREATE OR REPLACE VIEW records AS SELECT r.* FROM runs r JOIN personal_bests p ON p.id=r.id WHERE r.status='active';
UPDATE meta SET schema_version=6;
