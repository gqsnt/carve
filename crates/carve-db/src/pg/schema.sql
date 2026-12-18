-- v10 storage objects. Both empty and deployed authorities arrive through
-- the versioned schema chain under the migration advisory lock. Rust
-- verifies each existing blob before 010.sql binds its foreign keys.
-- 011.sql adds revoked_keys and its publication trigger to this layout
-- for both fresh installs and existing v10 realms in the same transaction.
CREATE TABLE sim_revision_objects (
    packed_sha256 bytea PRIMARY KEY CHECK(length(packed_sha256)=32),
    canonical_sha256 bytea NOT NULL CHECK(length(canonical_sha256)=32),
    map_sha256 bytea NOT NULL CHECK(length(map_sha256)=32),
    supplement_sha256 bytea NOT NULL CHECK(length(supplement_sha256)=32),
    created bigint NOT NULL
);
CREATE INDEX revision_canonical ON sim_revision_objects(canonical_sha256);
CREATE INDEX revision_content ON sim_revision_objects(map_sha256,supplement_sha256);
CREATE FUNCTION keep_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'append-only revision objects';
END $$;
CREATE TRIGGER immutable_revision BEFORE UPDATE OR DELETE OR TRUNCATE ON sim_revision_objects
 FOR EACH STATEMENT EXECUTE FUNCTION keep_revision();

CREATE TABLE map_packages (
    name text NOT NULL CHECK(name=lower(name)),
    directory_revision bigint NOT NULL,
    map_id bigint NOT NULL REFERENCES maps(id),
    map_sha256 bytea CHECK(length(map_sha256)=32),
    first_seen bigint NOT NULL,
    PRIMARY KEY(name,directory_revision)
);
CREATE INDEX package_map ON map_packages(map_id);

CREATE TABLE sanction_blocks (
    token_hmac bytea PRIMARY KEY CHECK(length(token_hmac)=32),
    expires bigint, reason text NOT NULL, created bigint NOT NULL
);
CREATE INDEX sanction_expiry ON sanction_blocks(expires) WHERE expires IS NOT NULL;
