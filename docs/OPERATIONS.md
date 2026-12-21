# Operating a ranked Hub

**Wave 2.5 upgrade.** On maps without an explicit start pose, a teleport destination now takes precedence over a generic `info_target`, including destinations flush with the floor. If this changes the resolved pose, the course digest changes too. Review the spawn and board before reopening ranked play.

Start with [Surf EU](../config/deploy/surf-eu.toml) or [Bhop EU](../config/deploy/bhop-eu.toml).
Supply the trusted Ed25519 issuer, PostgreSQL 18 connection variable,
shared blob store and private sanction key described in [Storage](STORAGE.md).
Public ranked deployments must set `competition = "ranked"` and specify
`[hub.ruleset]`. Both templates use static channels. Changing a ranked
public channel to `lazy` or `above` requires `allow_dynamic_channels = true`
in `[hub]`.

## Seed a pool

Build the PostgreSQL variant for both backends. For SQLite alone, the default build suffices.

```sh
cargo build --locked --release -p carve-lab --features postgres
target/release/carve-lab seed-pool --sqlite pool.sqlite zones/manifest.json maps --props-dir props
target/release/carve-lab seed-pool --postgres-env CARVE_DATABASE_URL zones/manifest.json maps --props-dir props
```

Pass the environment variable’s name and keep the connection string out of the command line. Each entry names a BSP stem, its matching mode, a tier from 1 to 5 and a zone source. For example, a small manifest could contain these two entries.

```json
{
  "surf": [{"name": "surf_example", "mode": "surf", "tier": 2, "zone_source": "json", "zone_file": "surf_example.json"}],
  "bhop": [{"name": "bhop_example", "mode": "bhop", "tier": 1, "zone_source": "bsp"}]
}
```

JSON paths are relative to the manifest. The optional props folder supplies matching `.cvp` hulls. The seeder validates the inputs before opening the database. A JSON entry with `"validated": false` logs a skip and still registers its map and tier. BSP entries retain their native zones. Neither case clears existing saved zones.

Different saved zones require `--replace`. Writes and readback happen per map. A database error or conflict can leave earlier entries applied. Resolve the cause and rerun the same manifest. Unchanged tiers and zones do not advance their publication epochs.

## Hub capacity

A connected lobby member uses a Hub admission slot and no world seat.
Set `solo_reserve` in `[hub]` to the number of simultaneous private rooms.
It defaults to zero. The EU templates reserve four. Each enabled room
requires a ranked Hub with a ruleset, and an owner or an account with
an active `vip` entitlement. A room admits only its creator. Its runs
use the same proof checks and boards as the public channels.

Keep `max_worlds + 2 × solo_reserve ≤ 32`. Public heads and
`tail_reserve` share `max_worlds`. A private map switch can briefly
hold both the old and prepared worlds. The previous map remains playable
until the client commits. Retirement drains pending proofs off the clock.
Closing the room returns the player to the Hub Lobby.

The following settings show the defaults for a ranked Surf Hub. Merge them
into the corresponding tables in the template. The metrics path is optional.

```toml
[verifier]
scope = "top10"
top_n = 10
max_depth = 32
max_bytes_mb = 64
max_per_principal = 2
max_per_world = 16
max_ranked_ticks = 4000000

[hub]
metrics_file = "hub.prom"
metrics_interval_seconds = 5
allow_dynamic_channels = false

[hub.ruleset]
mode = "surf"
tickrate = 66.666
styles = ["normal", "scroll"]
proof = { require_cin = true, require_ghost = true, verify_wr = true }
```

Bhop uses mode `bhop` and tickrate 100. Styles must be a nonempty
subset of Normal and Scroll, without duplicates. Replays must be enabled
when ghosts are required. A ranked Hub rejects disabled input retention
or WR verification. Each attempt pins the selected rules and course.
The Hub and replay worker check rounding, subnormals and both shipped
movement traces before accepting work.

Both ranked templates verify the top ten. Older configs that omit
`scope` keep WR-only verification. Set `scope = "wr"` for that policy,
or `scope = "all_pbs"` to verify every improved personal best. Only
`"top10"` takes the optional `top_n` (1–1024, default 10). All policies
verify a new WR. Use the same policy for each writer and for `--manage`
on a shared realm. An earlier tie keeps its position.

For a new run the map-specific TOML velocity takes precedence over
`--max-velocity` or the explicit base physics setting. These override the
BSP default, followed by the mode preset. Local play uses the same order.
The last valid startup assignment in entity order wins. Only a
`logic_auto` output for OnMapSpawn, OnNewGame or OnMultiNewRound targeting
a named `point_servercommand` can set it, with input Command and the single
assignment `sv_maxvelocity N` where N is finite and between 1 and 1000000.
Cooked levels preserve these entity pairs. Archived runs use their recorded
physics.

## Shutdown and recovery

Use SIGTERM or SIGINT on Unix, or Ctrl-C on Windows. The console quit
command and the seconds limit use the same path. The Hub closes sessions,
drains active worlds and waits for retirement. The record drain has a
25-second budget. The binary exits with failure if shutdown is still
blocked after 30 seconds. Set systemd `TimeoutStopSec` above that ceiling
(for example 40 seconds) and `Restart=on-failure`. A timeout means some
in-memory work may be unconfirmed. Check the log and durable rows before
announcing results. A terminated storage worker closes the Hub with an
error so the supervisor can restart it. A world panic quarantines that
generation and leaves its siblings running. Shutdown logs every quarantined
generation and skips its callbacks. Unconfirmed work there causes a nonzero
exit. A panic during drain also fails shutdown while healthy worlds finish
flushing. Check the log and durable rows for the affected generation.

A ban, invalid proof or over-limit attempt can reject a record after its
player has disconnected. These are normal rejections. They leave healthy
records in the batch eligible to commit and permit exit status 0. Storage
or I/O failures during drain still cause a nonzero exit.

## Admission and replay inspection

Each loaded world reports one `map_compat` line after collision compilation
and course selection. It counts tracks, main stages (zero for a linear
course), bonuses, missing destinations, landmarks and filters, unsupported
triggers, and malformed, unsupported or unresolved outputs. Investigate
warnings on the intended route. A warning alone never rejects a map.

To inspect the inputs of a retained run, use
`carve-lab verify-run --immutable practice.sqlite 1 --csv run-1.csv`.
A standalone proof also works with `verify-run map.bsp run.cin [props.cvp] --csv run.csv`.
The destination must be new. After verification the first four comment lines
give the simulation version, course and board rules digests, and SHA-256 of
the complete CIN1 file. Rows start at applied command zero, including any
pre-start commands. Yaw deltas use the previous command and wrap to
[−180, 180) degrees, with zero on the first row. Buttons are decimal masks.

## Pending proof recovery

A live verifier panic or an unavailable worker puts the candidate into
`PendingReview`. An unsupported proof version, simulation profile or map
format stays pending for a compatible worker. A rejected proof, ban or
erased account can invalidate the attempt at publication. After an
infrastructure error, failed scan or failed publication, the worker
waits five seconds before scanning again. Check the database, blob store
and verifier log if the same error recurs. PostgreSQL reconnects before
handling queued account lookups on a retry. Backfill success and rejection
counts advance only after the database accepts the decision.

PostgreSQL uses a 10-second statement timeout for live storage, listeners
and Hub connections. Archive, preview and operator statements get 10 minutes.
Both paths retain a five-second lock timeout.

The first writable open creates `audit_by_detail` on `audit_log(detail)`
if missing, including on existing v11 databases. Allow time to build the
index on a large audit log. The schema version stays at 11.

## Monitoring

Choose a dedicated output file in a writable directory. Relative paths
resolve beside the configuration file. A background writer replaces the
file by rename every 1 to 3600 seconds. Give each Hub its own file. The
writer uses a unique sibling `.<name>.<pid>.<sequence>.tmp` for each
sample and removes stale numbered and legacy temporary files for its PID
at startup. Failed writes are logged and cleaned up. Shutdown closes the
queue and joins the writer after its queued sample. A slow writer can
skip samples.
Alert on stale files even when the last sample reported a healthy worker.
No console or test features are required.

* Watch `carve_storage_alive`, queue depth, charged bytes, errors, retries
  and publications. Growing charged bytes with flat publications merits
  checking database locks, connectivity and free space. A resident
  single-world server without a shared worker reports
  `carve_storage_alive 1`. A zero indicates a stopped shared worker.
* Watch `carve_verifier_in_flight`, `carve_verifier_queued` and
  `carve_verifier_pending_backfill` alongside verification and rejection
  totals. `carve_verifier_oldest_pending_secs` and depth refresh on
  backfill scans. `carve_verifier_deferred_total` counts capacity and
  infrastructure deferrals separately from rejections.
* `carve_verifier_candidates_total` splits live work by `scope`
  (`wr`, `top_n`, `pb`). Each candidate counts once, with WR taking
  precedence. `carve_verifier_commands_total` counts successfully
  replayed applied commands, including pre-start input. The cumulative
  `carve_verifier_live_duration_ms` and `carve_verifier_backfill_duration_ms`
  include failed attempts and exclude queue waits.
* `carve_hub_utilization_permille` sums each populated world's mean tick
  body cost over its last 32 releases divided by its own tick interval.
  Above 850 the Hub sheds avatar and ghost traffic across worlds.
  Sibling delay still shows in deadline metrics. Only the world's own
  body time advances its overrun streak. Static channels stay resident.
  Investigate any increase in `carve_hub_worlds_quarantined_total`.
