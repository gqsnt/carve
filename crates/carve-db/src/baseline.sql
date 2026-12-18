-- Every database reaches v11 through this delta, after v9.sql and
-- v10.sql where needed, under the same BEGIN IMMEDIATE reservation.
CREATE TABLE revoked_keys (
    issuer TEXT NOT NULL,
    kid TEXT NOT NULL,
    revoked_at INTEGER NOT NULL,
    reason TEXT NOT NULL,
    PRIMARY KEY (issuer, kid)
) STRICT, WITHOUT ROWID;

CREATE TRIGGER policy_revoked_keys_INSERT AFTER INSERT ON revoked_keys
BEGIN
    INSERT INTO publication(scope,subject,epoch)
    VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
    ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch;
END;
CREATE TRIGGER policy_revoked_keys_UPDATE AFTER UPDATE ON revoked_keys
BEGIN
    INSERT INTO publication(scope,subject,epoch)
    VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
    ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch;
END;
CREATE TRIGGER policy_revoked_keys_DELETE AFTER DELETE ON revoked_keys
BEGIN
    INSERT INTO publication(scope,subject,epoch)
    VALUES (0,0,(SELECT coalesce(max(epoch),0)+1 FROM publication))
    ON CONFLICT(scope,subject) DO UPDATE SET epoch=excluded.epoch;
END;

PRAGMA user_version = 11;
