-- Policy changes use the same commit-ordered epoch and transactional
-- NOTIFY as roles and bans. Direct operator changes also wake both Hubs.
CREATE TABLE revoked_keys (
    issuer TEXT NOT NULL,
    kid TEXT NOT NULL,
    revoked_at bigint NOT NULL,
    reason TEXT NOT NULL,
    PRIMARY KEY (issuer, kid)
);
CREATE TRIGGER revoked_key_change AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE
    ON revoked_keys FOR EACH STATEMENT EXECUTE FUNCTION policy_changed();
UPDATE meta SET schema_version=11;
