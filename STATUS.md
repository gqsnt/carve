# Carve v0.2 · 16 December 2026

**V02_STRUCTURAL_COMPLETE** on `codex/carve-v02`, from `9d608cf` through tested code `c5e46dd29ba37459ca6b07fe470f97ef73011510`. This closeout changes documentation only. Local commits, no push or merge. [Design](DESIGN.md) · [Gate definitions](TARGETS.md) · [Measurements and reproduction](BENCHMARKS.md)

Three distinctions matter for playtesting. **All five frozen drives finish under their original SDK math. Only one finishes on portable defaults without retuning.** The 32-player command workload passed the existing median-of-three p99 metric, with individual surf repetitions above 55 µs. Ten-minute Carve RSS reached 26,960 KiB. See the matrix and limitations below.

## Launch on this machine

The default release binaries use SQLite. Existing root TOMLs are preserved. The tracked [client](config/client.toml) and [server](config/server.toml) examples include new settings that may be absent from older profiles. Rebuild if necessary with `cargo build --locked --release --workspace`.

### Lobby and local play

Import reads the owner's cfg, updates supported bindings and mouse values in `client.toml`, and exits. The next command opens the lobby. To keep existing customizations, start with the last line only.

```bash
cd /home/canarit/projects/carve
CSS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source'
MAPS="$CSS/cstrike/download/maps"
test -f client.toml || cp config/client.toml client.toml
./target/release/carve-client --config client.toml --game "$CSS" --maps "$MAPS" \
  --import-cfg "$CSS/cstrike/cfg/bhop.cfg" &&
./target/release/carve-client --config client.toml
```

The isolated import saved 25 binds and three settings. It ignored 31 unsupported binds and 46 other lines. The owner's setup uses ESDF, Shift walk, Ctrl duck, Space or wheel up jump, wheel down use, sensitivity 1.25, yaw and pitch 0.022. F5 saves, F6 restores, F9/F10 select saves, F8 shows volumes and F12 shows stats. Tab opens standings, Y chat, backquote the console and Esc the menu.

Use **Play Local** or launch a map directly. Local play runs authority and plugins in process. The default local database is `carve.sqlite`. Opening a v4 file migrates it to v5. Keep a backup of any valued v4 database for use with earlier builds.

```bash
./target/release/carve-client surf_santorini_ksf
./target/release/carve-client surf_me
./target/release/carve-client bhop_lego2
```

### KSF-style surf server · 66⅔ Hz

```bash
cd /home/canarit/projects/carve
CSS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source'
MAPS="$CSS/cstrike/download/maps"
test -f server.toml || cp config/server.toml server.toml
./target/release/carve-server --config server.toml --maps-dir "$MAPS" --props-dir props \
  --mode surf --tick 66.666 --map surf_me --mapcycle surf_me,surf_santorini_ksf,surf_ace \
  --plugins practice,zones,replays,mapvote,admin,anticheat --max-players 32 \
  --name 'Carve • Surf' --bind 127.0.0.1:27025 --db carve-surf.sqlite --console
```

### SourceJump-style bhop server · 100 Hz

```bash
cd /home/canarit/projects/carve
CSS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source'
MAPS="$CSS/cstrike/download/maps"
test -f server.toml || cp config/server.toml server.toml
./target/release/carve-server --config server.toml --maps-dir "$MAPS" --props-dir props \
  --mode bhop --tick 100 --map bhop_lego2 --mapcycle bhop_lego2,bhop_octagon,bhop_eazy_v2 \
  --plugins practice,zones,replays,mapvote,admin,anticheat --max-players 32 \
  --name 'Carve • Bhop' --bind 127.0.0.1:27026 --db carve-bhop.sqlite --console
```

Use separate server terminals. The explicit plugin list also works with the owner's older four-module config. **Remote guests are unranked by default.** Choose Favorites, Direct Connect or one of the following. Both peers need CRV13. The client follows level changes and checks the map, supplements and course. Client console commands include `connect 127.0.0.1:27025`, `disconnect`, `map surf_me` and `quit`. Server stdin accepts `status`, `changelevel <map>`, `say <text>` and `quit`.

```bash
./target/release/carve-client --connect 127.0.0.1:27025
./target/release/carve-client --connect 127.0.0.1:27026
```

### Signed play and moderation

For a private playtest, issue a ticket from this checkout. The command creates or reuses the issuer seed, writes a new private ticket, and prints public policy fields. The sample lifetime is one day. Protect both files. Only the public issuer key belongs in the server configuration.

```bash
./target/release/carve-lab mint-token issuer.seed runner.ticket 42001 bench runner carve 86400 dev
```

- In `client.toml` set the top-level `name = "runner"` and `auth_ticket = "runner.ticket"` before the first table. The name must match the certificate. Paths in TOML are relative to its directory.
- In `server.toml` set top-level `owners = [42001]` for this example owner. Under `[auth]` set the printed `issuer`, `kid` and `audience` values. Create the table if missing. Set `allow_guest = false` for signed-only admission. Use `revoked = [42001]` to revoke this example account. Restart the server after changing the policy.
- Remove the ticket setting to connect as a guest to a server allowing guests. Untrusted display names cannot claim a legacy account or grant a role.

Both real binaries were also tested from isolated TOMLs with guests disabled. Mapless clients authenticated to `surf_ace` and `bhop_lego2` on separate loopback ports and rendered their loaded maps. Both server logs show one admission and join, zero invalid packets, input gaps, plugin errors or I/O overflows.

| Role | Commands and limits |
| --- | --- |
| Player | `!report <player> <reason>` retains up to 30 seconds of applied commands. |
| ZoneMapper | `!zone` and `!settier 1` through `!settier 8` or `!settier unset`. |
| Moderator | `!kick`, `!mute` and `!ban` on lower roles. Timed actions up to 24 h, no network scope. |
| Admin | Also permanent and network bans, `!unban #id`, `!delwr <reason>` and `!invalidate <run-id> <reason>`. |
| Owner | Bootstrap signed accounts or database grants with owner authority. Local editor has owner authority in the private session. |

Use an online name or `#account` to select a runner. Examples include `!mute runner 15m flooding` and `!ban runner 1h conduct`. Admins may insert `ip` or `cidr=<network>/<bits>` after the duration. Scope must include the selected player's address. Guests require explicit network scope. Use `perm` for permanent duration. The anticheat extension can only flag telemetry for review. It cannot kick or ban.

For shared records build with `cargo build --locked --release -p carve-server --features postgres`. Set both `postgres_env = "CARVE_POSTGRES"` and `blob_dir` at the top level of the relevant server profiles. Set the named environment variable to a PostgreSQL connection string for a pre-existing, user-owned database. All participating servers need the same blob store. Use a private socket or trusted tunnel for the NoTLS driver. The test-cluster helper is temporary and isolated. Rebuild the default workspace to restore the SQLite-only binary.

### Course setup and race controls

The standard CS:S body has 62/45-unit hull heights, 64/47-unit eyes and an 8.5-unit airborne duck adjustment. Surf has air acceleration 150 and a 1.2× takeoff cap outside AutoBhop. For an uncapped server like the staged KSF recording, set `bunnyhop_cap = 0` under `[physics]`. Bhop has air acceleration 1000 and autobhop. The 72/54 SDK body is explicit. Rules and collision digests separate leaderboards.

For the seven `surf_ace` pads, import the pinned data into the **specific database** used for play. The following example makes a dedicated local practice file. To use the surf server above, change `db` to `carve-surf.sqlite` and import while it is stopped. Validation used separate databases and left the owner's live settings and boards alone.

```bash
cd /home/canarit/projects/carve
MAPS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source/cstrike/download/maps'
db=ace-practice.sqlite
./target/release/carve-lab import-zones "$MAPS/surf_ace.bsp" \
  scratch/ref_zones/surf-zones-51025635e19b833c00bb69c88559cea087434e0d/z/surf_ace.json "$db" &&
./target/release/carve-client --db "$db" surf_ace
```

- `!r` restarts. `!m`, `!b` and `!stage 2` select the main, bonus and stage. Practice uses `!save`, `!tele`, `!prev`, `!next` and `!noclip`. Use `!pr`, `!bot`, `!spec`, `!rank` and `!rtv` where enabled.
- `!wr` or `!top` and `!style` open paginated keyboard menus. 1–5 select rows, 6 selects PR or Normal, 7/8 page and 9 closes. Try `!ssj all` on bhop and `!strafetrainer on` on either mode. Customize `[hud.surf]` and `[hud.bhop]` independently. Keypresses are opt-in.
- Editors can place `!zone start`, `!zone end`, `!zone stage 1`, `!zone autobhop 1`, `!zone nobhop 1` and `!zone antiprespeed 1 350/250`. The last example applies a timer exit limit of 350 and a physical horizontal clamp of 250. F8 distinguishes the three movement policies. Edits invalidate old attempts.
- `carve-lab cook-sim MAP.bsp MAP.cvmap-sim --check-repeat` creates a local simulation cache. Include `--props FILE.cvp` when needed. Use top-level `cooked_dir` to prefer these files. The client still needs BSP visuals. For external FastDL use `[[fastdl]]` entries in [server.toml](config/server.toml) only for material you can distribute. Local-cache files are ineligible. No web server is embedded.
- `carve-lab verify-run MAP.bsp DB.sqlite RUN_ID [FILE.cvp]` verifies a stored run. The file variant accepts `MAP.bsp FILE.cin [FILE.cvp]`. Keep `DB.sqlite.blobs` with the SQLite database. `carve-lab gc-blobs DB.sqlite` previews orphan collection. Use `--delete` only with the store quiescent.

## Acceptance results

The release gates ran on Ubuntu 26.04.1 x86-64, i5-13600K and Rust 1.100.1. All measurements below use `--release` except the standard workspace and lint checks. [BENCHMARKS.md](BENCHMARKS.md) lists the evidence, inputs, failure cases and reproduction commands. Checkpoint commits are P0 `3c892e7`, P1 `c6b6d9c`, P2 `caadbc0`, P3 `73d2060`, P4 `ad7e817`, P5 `2597f41`, P6 `c8a8383` and P7 `c5e46dd`.

| ID | Result | Evidence |
| --- | --- | --- |
| M01 | PASS · reference drives | Three portable golden traces, SHA-256 rules and typed movement/timer cues. 2,040,000 exact C++ comparisons in each math build, all three demos passed continuous gates. Five SDK drives passed. See the portable limitation below. |
| M02 | PASS | Independent immutable course rules with stable movement IDs and multiple starts. Cap, held jump, Scroll, duck, ramp, clamp and exit tests. All seven imported pads passed positive and negative controls. |
| M03 | PASS | Six-tier restart resolver. Synthetic lobby, authored `surf_ace` and supported returns on `surf_boring` and `surf_aether`. |
| M04 | PASS | Both pinned exports validated in the one baseline pass. Of 154 maps, 57 accepted, one rejected, two ambiguous, 16 unsupported and 78 unmatched. Existing main protected. |
| M05 | PASS | SQLite v4→v5 migration, independent accounts and names, SHA-256 content and board keys, sourced optional tier and trusted service tables. |
| M06 | PASS | Run history, transactional projections, prior PB, ghost and rank recovery after invalidation. Failure rolls back. |
| M07 | PASS | 50 ms injected storage delay, 32 joins, 256 ticks, longest foreground call 100.417 µs. Persistent server reads use projections. |
| M08 | PASS | Atomic synced publication before SQL linkage, concurrent writer, integrity, unavailable ghost and orphan collection tests. |
| M09 | PASS | One bounded applied stream. 23 reference recordings plus 12 portable local and UDP runs verified by CLI. 15 actual gap fills on the portable main and identical nanoseconds. |
| M10 | PASS | Nine repeated `.cvmap-sim` cooks matched. Provenance, bounded malformed and mutated inputs, standalone dedicated load and BSP fallback passed. |
| M11 | PASS | 102,381 commands per arithmetic profile matched raw/cooked across five drives. 154/154 final map pass, 59,136 additional matched steps, zero asset reads. |
| M12 | PASS | CRV13 negotiation, ≤352 B discovery, authenticated packet replay window and bidirectional fragment recovery. Loss, duplication and reordering converged at all three rates. |
| M13 | PASS | 513 signed snapshots, 132 relay drops, no unexpected correction across a1–a7 and restriction tests. Two live course changes invalidated old state. |
| M14 | PASS | Cookie first, strict signed credential and fresh proof. Expired, revoked, audience, nonce and replay negatives. Signed-only client and dedicated binary joins in both modes. |
| M15 | PASS | Empty catalog and Steam disabled. External loopback HTTP, verified BSP and simulation, cache reuse, digest rejection, cancellation and rotation. |
| M16 | PASS | Standalone ABI. 8,193 SSJ/StrafeTrainer loopback events matched native dispatch with zero steady allocations. |
| M17 | PASS | Mode TOML round trip, two keyboard menus, stale and focus checks. Four inspected Lavapipe frames, 15 / 7 / 15 / 16 draws including one HUD, 100% opaque, zero validation errors. |
| M18 | PASS | Real PostgreSQL 18.7 and two servers sharing blobs. Both tie submissions saved. Remote WR playback, ban propagation and cursor 14→16 recovery in 286.2 ms. All ephemeral clusters stopped. |
| M19 | PASS | Role hierarchy, expiry, pre-slot account and network bans, live sanctions, reports, tiers, edit permissions, invalidation and immutable audit. |
| M20 | PASS | Log-only telemetry detected all 9 synthetic rate/pattern combinations with zero foreground allocations. 5 flags in 18,803 human samples and 173 in 102,381 synthetic pilot samples, all yaw. |
| M21 | PASS | Both fmt invocations, strict default and PostgreSQL Clippy, release build. 208 passed in each of default, DB-feature and server-feature workspaces. All five distinct environment cases separately passed. Clean dependency and unsafe checks. |
| M22 | PASS | Both database workloads, 8-map control, separate process memory, synchronized saves and full post-cookie path measured. Optimization counts B01/B02/B04 were 2/2/0. |
| B01 | PASS | `surf_4am` 66⅔ Hz, warm median 4.898 ms, cold 5.384 ms. Stored 887,272 B, decoded 2,688,013 B. |
| B02 | PASS · median p99 | At 32 players, comparable codec maximum cell 36.326 µs. Expanded `surf_me` 66⅔ Hz 54.603 / 53.904 µs and `bhop_lego2` 100 Hz 46.782 / 47.047 µs for SQLite / PostgreSQL. |
| B03 | MEASURED | Paced 32-player capture 25,436–26,960 KiB Carve RSS. PG process sums reached 153,012 KiB sampled. 32/32 simultaneous finish records and ghosts per backend. |
| B04 | PASS | `surf_me` 66⅔ Hz SQLite, 1,000 fresh certificates. Single strict verify 24.175 µs and total post-cookie 105.763 µs median. p99 27.969 / 113.352 µs. |

## Limits and interpretation

- **Arithmetic matters.** The immutable `course_run` routes and assertions pass on x86-64 with `--features sdk-fixtures`. With the new portable physics only `bhop_eazy_v2` finishes unmodified. `bhop_lego2` times out at tick 8,022, `bhop_octagon` resets at 4,608 and `surf_me` / `surf_santorini_ksf` diverge at portals at 3,799 / 560. No route adjustments. Raw/cooked agreement covers both profiles. No cross-architecture execution was available.
- **Performance is workload-specific.** B02 uses the existing median of three p99s. Individual expanded `surf_me` repetitions reached 55.753 and 58.543 µs, above 55. The 15 MiB historical target holds for the empty suite and comparable codec tests. Expanded surf, longer capture and synchronized saves exceed it. B03 measures these costs. Raw `surf_4am` BSP took 104.047 ms, cached 16.605 ms.
- **Evidence is bounded.** The accelerated stress loop dropped telemetry under backpressure. All 16,990 flags persisted across four real-time ten-minute tests. Signals are review aids. The five human yaw flags show why automatic enforcement would be inappropriate.
- **Coverage has limits.** The v0.1 built-in catalog had 114 timed mains and 40 incomplete surf maps. No hand mapping was added. External imports are per database and overlap the existing catalog. No combined coverage count was inferred. The final sweep still reports unsupported entity I/O and 42 obstructed spawn-hull checks. Live replay outliers, including plugin teleports, remain in the full tables.
- **Trust and portability.** Session MACs provide packet integrity. Traffic is readable and the game server has no certified identity. FastDL was tested on a local HTTP fixture. Windows, macOS, ARM and the declared Rust 1.89 minimum were not run here. Live Wayland 360 Hz feel and physical mouse lock remain `UNTESTABLE_IN_LAB`.

## Parking Lot

- The historical raw BSP startup exception and community map quirks remain outside the v0.2 optimization and mapping scope.
- Rendering still uses a local or verified BSP for visuals. The visual cooker is deferred to v0.3.
