# Operating a ranked Hub

Start with [Surf EU](../config/deploy/surf-eu.toml) or [Bhop EU](../config/deploy/bhop-eu.toml).
Supply the trusted Ed25519 issuer, PostgreSQL 18 connection variable,
shared blob store and private sanction key described in [Storage](STORAGE.md).
Public ranked deployments must set `competition = "ranked"` and specify
`[hub.ruleset]`. Both templates use static channels. Changing a ranked
public channel to `lazy` or `above` requires `allow_dynamic_channels = true`
in `[hub]`.

The following settings show the defaults for a ranked Surf Hub. Merge them
into the corresponding tables in the template. The metrics path is optional.

```toml
[verifier]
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
generation and leaves its siblings running.

## Monitoring

Choose a dedicated output file in a writable directory. Relative paths
resolve beside the configuration file. A background writer replaces the
file by rename every 1 to 3600 seconds. A slow writer can skip samples.
Alert on stale files even when the last sample reported a healthy worker.
No console or test features are required.

* Watch `carve_storage_alive`, queue depth, charged bytes, errors, retries
  and publications. Growing charged bytes with flat publications merits
  checking database locks, connectivity and free space.
* Watch `carve_verifier_in_flight`, `carve_verifier_queued` and
  `carve_verifier_pending_backfill` alongside verification and rejection
  totals. Pending depth is refreshed during backfill scans.
* `carve_hub_utilization_permille` sums each populated world's mean tick
  body cost over its last 32 releases divided by its own tick interval.
  Above 850 the Hub sheds avatar and ghost traffic across worlds.
  Sibling delay still shows in deadline metrics. Only the world's own
  body time advances its overrun streak. Static channels stay resident.
  Investigate any increase in `carve_hub_worlds_quarantined_total`.
