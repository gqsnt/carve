# Storage and recovery

## Choose the authority

Local practice uses SQLite WAL. A ranked dedicated server requires PostgreSQL, a shared blob directory, a trusted issuer and a sanction key. Both EU Hubs must use **the same database, blob tree and sanction key** throughout their lifetime. The application cannot detect two operators supplying different keys or connecting to different databases. Keep the two Hub signing seeds distinct.

Build the operator tools and server with the PostgreSQL feature.

```sh
cargo build --locked --release -p carve-server -p carve-lab \
  --features carve-server/postgres,carve-lab/postgres
```

1. Provision a private PostgreSQL 18 database and an application role that owns the `carve` schema and can create it. Restrict schema writes to that role. Keep the PostgreSQL 18 client utilities on `PATH`.
2. Place private copies of [Surf EU](../config/deploy/surf-eu.toml) and [Bhop EU](../config/deploy/bhop-eu.toml) together. The examples below use `deploy/`. Set `maps_dir`, the cycles and channel pools. Set `[auth] issuer` to the real Ed25519 public key in hex, or configure trusted `auth.keys`. The templates intentionally contain no trust anchor. TOML paths resolve beside each configuration file. CLI paths resolve from the working directory.
3. Create `deploy/shared/sanction.key` once. It must contain exactly 32 random **raw bytes**. Keep it private and recoverable separately from the database, together with the other deployment secrets. A replacement key cannot identify existing blocks after erasure.

```sh
# First installation only. Refuse to overwrite an existing key.
(umask 077 && mkdir -p deploy/shared && set -C && openssl rand 32 >deploy/shared/sanction.key)
export CARVE_EU_DATABASE_URL='host=/var/run/postgresql dbname=carve user=carve'
# Run each Hub under its own supervisor with the same environment.
target/release/carve-server --config deploy/surf-eu.toml
target/release/carve-server --config deploy/bhop-eu.toml
```

Use local storage with working cross-process file locks and atomic rename. Keep the blob directory private and dedicate it to this database. Never remove or replace `.carve-realm.lock` while a process is running.

### Connection policy

Only an explicit list of Unix socket directories can use plaintext. Socket routes with a `hostaddr` override, mixed routes and missing hosts fail. TCP, including loopback, always requires a valid certificate and hostname or IP address. Use a DSN such as `host=db.example.org dbname=carve user=carve sslmode=require` and inject any credentials privately. The server forces TLS even for `prefer` and rejects `disable`. Set `CARVE_PG_SSLROOTCERT` to a PEM CA bundle for a private issuer. This replaces the built-in WebPKI roots. The adapter authenticates the server and does not provide client certificates or SCRAM channel binding.

Connections request a 3 s connect timeout, TCP keepalive after 15 s with 5 s intervals and three retries, a 10 s statement timeout and a 5 s lock timeout. The rustls handshake has a 3 s timeout. These are individual limits. They do not form an end-to-end request deadline.

For backups supply one explicit host. The server runs `pg_dump` on the same instance and passes the [exported snapshot](https://www.postgresql.org/docs/18/app-pgdump.html#APP-PGDUMP-OPTIONS) from the transaction that collected the blob references. Over TCP, the dump uses [libpq verify-full](https://www.postgresql.org/docs/18/libpq-ssl.html#LIBPQ-SSL-CERTIFICATES) with the same explicit CA bundle or the system roots. If the system and application trust stores differ, configure the CA explicitly. The password, if supplied, goes in the child process environment. Protect operator access to that environment.

## Upgrade together

Stop old writers and take a separate recovery copy of the complete realm before the first writable open. Rehearse on a copy. Both backends now use **schema v11**. To roll back, restore the complete pre-upgrade backup and matching blobs before starting the old version.

- **SQLite** starts fresh databases from the frozen v9 layout. A writable v9 open applies the [v10 simulation migration](../crates/carve-db/src/sqlite/v10.sql) and [v11 key revocations](../crates/carve-db/src/baseline.sql) in one transaction. A v10 open applies only the final step. The migrator reserves the writer and saves the original database including committed WAL pages as `<database>.v9.bak` or `<database>.v10.bak` before changing it. It preserves any existing backup. Keep the adjacent `<database>.blobs` tree with this database-only backup. Use Carve 0.4.11 on a copy to bring earlier writable schemas to v9. For stopped, checkpointed v8 through v11 recordings use `carve-lab verify-run --immutable DATABASE RUN_ID` to avoid migration.
- **PostgreSQL 18** upgrades schemas 5 through 10 in one transaction under a migration advisory lock. Fresh and migrated installations apply the [same v11 delta](../crates/carve-db/src/pg/011.sql). Mount the shared blob directory and run `--manage check` before restarting both Hubs.
- **Both stores** read every v9 simulation pointer, check the exact packed SHA-256 and decode the object during the v10 step. A missing, corrupt or mismatched simulation aborts the whole upgrade. Restore the original object from a trusted copy and retry. The v11 step adds no new simulation data and leaves runs, records and proof bytes in place. A check on v9 or v10 includes the writable upgrade. Use the dry run below for a read-only retention estimate.

## Revoke a credential key

Use the signed issuer name (`iss`, up to 64 bytes) and key ID (`kid`, up to 32 bytes). They identify the credential issuer key across both EU Hubs. The separate [Hub signing key](UDP.md#hub-identity-and-key-rotation) identifies the server to players.

```sh
target/release/carve-server --config deploy/bhop-eu.toml --manage revoke-key league spring "issuer rotation"
```

The optional reason is a single argument up to 512 bytes and defaults to `operator`. Revoking again updates the reason and time. The command commits the audit entry and the `revoked_keys` row together. The primary key is `(issuer, kid)`. The other columns are `revoked_at` in Unix seconds and `reason`.

A table trigger advances the policy publication epoch. PostgreSQL uses transactional NOTIFY to wake the listeners on both Hubs. SQLite uses its local publication table. Each Hub installs the refreshed access snapshot. New joins, transfers and Resume requests using the pair fail with `AuthRevoked`, and active sessions using it close. Other key IDs remain valid. No Hub restart is required. Publication is asynchronous, so allow both Hubs to consume the change before verifying enforcement.

To undo a mistaken revocation, use either Hub's configuration against the same database.

```sh
target/release/carve-server --config deploy/surf-eu.toml --manage unrevoke-key league spring
```

This removes the row and publishes the change. It fails if the pair was absent. Only still-valid tickets under configured keys can be used again. Previously disconnected players must reconnect. For a compromised key, keep the old ID revoked and issue replacement CET3 tickets under a new ID.

## Interpret the records

A directory revision names a package. A new package with the same case-insensitive map name and gameplay SHA-256 reuses the map, zones and standings. Changed gameplay gets a separate ID. Reusing an existing package with a different digest fails. If several v9 boards already share gameplay, their directory lookups and IDs survive. New repacks prefer the catalog's current matching ID, then the oldest. An unknown digest can be established on first mount. Supplement, simulation version and rules still distinguish boards.

`sim_revision_objects` records the SHA-256 of both the exact packed file and the validated decoded sections. The current `sim_revisions` pointer can change. Each verified finish and retained incident keeps its own packed hash. Migration pins only non-legacy runs matching an existing map and supplement pair. A v10 null pin stays unresolved even on a later mount.

| Provenance | Interpretation |
| --- | --- |
| `verified_carve` | Carve attempt. A retained input proof is a separate condition. This includes v9 rows outside the unresolved legacy class. |
| `legacy_imported` | Historical operator import. It may win a board. It has no Carve input, ghost or revision. |
| `unknown_legacy` | Unresolved history, including v9 `legacy` rows without an input digest. |

The privileged Rust API is `carve_db::authority::manage(source, Operation::ImportLegacyRun(run))`. Supply a validated `Run` for a known simulation, existing player and matching gameplay map. It updates the PR and audit in the same transaction. The historical badge survives readback. Proof requests fail with `legacy imported record has no Carve proof`. Use the existing review operation to invalidate an erroneous import.

### Erasure and active bans

Use `--manage erase ISSUER PROVIDER SUBJECT` with the authority configuration. An active ban requires the configured sanction key. Erasure removes plaintext identity links and identifying moderation detail while preserving the account tombstone and run IDs. Only an active ban produces a block for each linked principal. Permanent takes precedence, otherwise the latest active expiry wins. The token is HMAC-SHA256 over `carve/sanction-block/v1\0` (a final zero byte) followed by issuer, provider and subject in order. Each UTF-8 field starts with its byte length as a little-endian u32.

Erasure publishes a policy change. Active sessions are disconnected and later bans or mutes against that account fail. The automatic review marker keeps its non-personal course digest, including when erasing accounts admitted by older v11 writers. After verification, an erased pending candidate is invalidated. Its `release_erased_proof` audit entry permanently prevents restoration and releases that attempt's external ghost and input pins. Other attempts, incidents and immutable simulation objects still retain their references. A digest already removed by a previous version cannot be reconstructed by this change.

Resolution checks blocks before account allocation and purges expired entries. Use `--manage unban ISSUER PROVIDER SUBJECT` for each blocked principal being released. The operation works without the old identity link. Unkeyed admission fails closed while blocks remain. Backups and old recovery files may still contain prior identifying data. Restrict access and carry erasures forward when restoring a historical snapshot.

## Back up and verify

Use a fresh private destination. For a local file replace `--config deploy/surf-eu.toml` in each management command with `--no-config --db practice.sqlite`.

```sh
target/release/carve-server --config deploy/surf-eu.toml --manage check
target/release/carve-server --config deploy/surf-eu.toml --manage backup recovery/point1
(cd recovery/point1 && sha256sum --strict -c MANIFEST.sha256)
```

Backup can run online. SQLite uses `VACUUM INTO` and reads references from that copy. PostgreSQL saves only the `carve` schema in a custom-format dump. The manifest covers the database and each referenced blob. Inline inputs stay in the database. **A backup without the final manifest is incomplete.** Keep a trusted copy of the manifest apart from the files. Configuration, roles on the PostgreSQL server, secrets and source maps need separate backups.

`check` verifies database integrity or PostgreSQL constraints, pin and package consistency, inline inputs, every referenced file and the decoded simulation hashes. It lists failed files and exits nonzero. After verifying the donor, repair from its **blobs** directory.

```sh
target/release/carve-server --config deploy/surf-eu.toml --manage check --repair-from recovery/point1/blobs
target/release/carve-server --config deploy/surf-eu.toml --manage check
```

Each valid donor file is installed by a synced temporary write and rename, then reread. Directory sync is available on Unix. Other failures still fail the command. Repair cannot change a bad database row or recover an inline input from a blob. Use a complete restore for those cases.

## Restore to a fresh destination

Verify the manifest first. Keep both Hubs stopped until checks and representative replay succeed. Never overlay a live database, stale WAL or another realm's blobs.

**SQLite** uses a fresh directory and the adjacent blob name.

```sh
mkdir -m 700 restored
cp recovery/point1/carve.sqlite restored/practice.sqlite
cp -R recovery/point1/blobs restored/practice.sqlite.blobs
target/release/carve-server --no-config --db restored/practice.sqlite --manage check
target/release/carve-lab verify-run --immutable restored/practice.sqlite 1
```

Replace `1` with an ID retaining its original inputs. **PostgreSQL** needs an empty database owned by the restore role, the original keys, and a fresh shared blob directory. Configure the PostgreSQL tools for the target socket or verified TLS. Replacing the transaction marker avoids carrying a publisher transaction ID across clusters.

```sh
pg_restore --exit-on-error --single-transaction --no-owner --no-acl \
  --dbname=carve_restore recovery/point1/carve.dump
psql -X -v ON_ERROR_STOP=1 -d carve_restore -c 'UPDATE carve.meta SET publisher=NULL'
cp -R recovery/point1/blobs restore-deploy/shared/blobs
export CARVE_EU_DATABASE_URL='host=/var/run/postgresql dbname=carve_restore user=carve'
target/release/carve-server --config restore-deploy/surf-eu.toml --manage check
```

Use the restored settings for both Hubs. The PostgreSQL restore regression also replays the original retained WR through the archive API on a new cluster.

## Collect orphans offline

```sh
target/release/carve-lab gc-blobs practice.sqlite
target/release/carve-lab gc-blobs --postgres-env CARVE_EU_DATABASE_URL deploy/shared/blobs
```

Preview is read-only and can run alongside a live v11 server. Stop **all** processes using the realm, verify the database and blob path belong together, then repeat with `--delete` at the end. Destructive collection requires an exclusive file lock plus a PostgreSQL advisory lock on that backend. It retains all immutable simulation objects, including superseded cooks, and all live payload pins. It removes only correctly named unreferenced objects. A failed publication can leave such files. Budget space for every successful cook.

## Admission and verification under load

The storage worker prioritizes lookups and map opens ahead of queued
writes. It also checks for lookups between PostgreSQL retries. An
individual in-progress SQL operation still has to return. Loader boot,
subscription, blocking queue admission and receipt waits have 30-second
limits. The live tick retries a full write queue without waiting.
Idle worlds keep dispatching and consuming receipts during maintenance.

[Verifier limits](OPERATIONS.md) include queued and executing live work.
Depth and per-account and per-world limits accept 1 through 1024, with
the global limit taking precedence. The live byte allowance is 1 through
256 MiB. The input limit can be lowered from 4,000,000 ticks. Selection
rotates across worlds, then across accounts within each world.

When a live slot is unavailable, the publisher rechecks standings under
the write lock. An attempt still in scope commits as `pending_review` with
`verified_carve` provenance, input and ghost references, split rows and
the original packed revision. The same transaction records a system
`verify_wr` audit event for a WR or `verify_run` for a scoped PB, with
the pinned course digest. The runner receives
a saved notice only after commit. Pending rows have no leaderboard entry.

Withdrawing a PB can expose an earlier personal best or move other
players into a required standing. The same transaction holds newly
promoted, unverified `verified_carve` runs with retained inputs.
A `verify_run` marker with detail `promoted` selects the archived board
rules digest, which binds the decoded course. Legacy rows remain eligible.
Successful replays leave a `verified_run` audit entry with the command
count and any cadence, reversal or yaw snap observations. These signals
are informational and never disqualify an otherwise valid proof.

The Hub checks for backlog at startup, after overflow and after leaderboard
resets, including external moderation. It reads one
marked recording at a time when the live lane and inbox are idle. Replay
uses the retained simulation and proof. Publication checks eligibility
again under the database lock. Success activates the attempt, rebuilds
the personal best and publishes a reset epoch. Failure invalidates the
attempt with an audit reason. Another Hub's decision or an intervening
operator review takes precedence. Manual review rows are never selected
by the automatic queue. An unreadable object or unsupported proof format stays pending for retry.
Check the storage log and use the backup repair procedure above.

This uses the existing v11 audit and eligibility tables. Keep audit
details with the database and retain the whole blob store in backups.
