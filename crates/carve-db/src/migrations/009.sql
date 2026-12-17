-- The empty channel denotes the configured landing channel for old commands.
ALTER TABLE hub_commands ADD COLUMN channel TEXT NOT NULL DEFAULT '' CHECK(length(channel)<=48);
CREATE INDEX hub_channel ON hub_commands(hub, channel, seq) WHERE verb='rotate';
CREATE TABLE account_entitlements (
    account_id BIGINT NOT NULL REFERENCES players(id),
    tag TEXT NOT NULL CHECK(length(tag) BETWEEN 1 AND 48),
    expires_at BIGINT CHECK(expires_at IS NULL OR expires_at>0),
    source TEXT NOT NULL CHECK(length(source) BETWEEN 1 AND 80),
    PRIMARY KEY(account_id, tag)
);
