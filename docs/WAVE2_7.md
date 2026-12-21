# Wave 2.7 pre-Alpha architecture

Wave 2.7 is a local qualification milestone toward [3.0-Alpha](ADR_V3_FREEZE.md).
The Cargo packages remain `0.5.0-alpha.1`. The [live wire protocol](UDP.md) is
CRV20, both storage engines use schema 11, and experimental extensions speak
ABI v4. Each changes on its own compatibility boundary.

## Ownership during a turn

| Authority | Inputs and committed outputs |
| --- | --- |
| Simulation | Live course identity uses effective launch rules. Only archived input and incident playback select legacy launch rules. The checkpoint carries effective noclip suppression. HUD word 27 carries the user's preference. |
| Competitive core | Move, capture the transition and proof, compare against the **old** personal record, then submit. Match asynchronous results by owner, board and attempt. A retained WR candidate remains pending until verified. |
| Optional modules | Practice proposes a transition. Replay requests a view. Observers receive borrowed facts and a bounded notice sink. Observer failures discard their own effects. The in-process Rust plugin interface has changed. |
| Storage | Poll scoped revisions. Refresh everyone on each affected board, sharing immutable WR splits and preserving personal lines by record ID. A lost cursor or an overfull change set requests a full refresh. Policy enforcement precedes optional reads. |
| Channel | One [controller](../crates/carve-server/src/runtime/rotation.rs) owns lease, winner, reservation and retry state. The ballot owns membership, nominations and tally. A world can fail in isolation. Hub routing and admission commit outside that unwind boundary. |
| Network | Ballot lane 28 publishes stage timing, changes and explicit closure. Subject context carries world and view epochs. Follow resolves at command execution. A successful Tools publish commits the revision. |
| Client | Interaction reconciles ownership and classifies typed actions. The console editor moves between screens. Hit testing consumes the submitted frame, with viewport, generation and vote identity checks. |

EU templates use 900 s leases, 360 s overtime and a 15 s countdown.
The initial offsets are 0, 300 and 600 s for Surf and 0 and 450 s for Bhop.
A successful manual extension adds up to 300 s within the representable
horizon. The automatic Extend ballot resets the configured duration.
Network demos without an issuer run in Practice. Deployment templates
require explicit issuer provisioning and disallow guests.

## Boundaries for future changes

- Keep published collision v1 and visual v2–v4 readable. The private pair
  cache hashes local salt 2 and the current visual writer version separately.
  The historical hex witnesses use the project's synthetic scene with older
  writers. Water tint, blend passes and material-name fallbacks are visual
  approximations. They have no authority over collision or triggers.
- Keep the two existing movement modes and their board and proof encodings.
  A third mode requires a versioned identity design. New WorldMode effects
  belong to a future ABI revision with its own readers, writers and fixtures.
- Keep storage ports and the competitive core inside the existing workspace.
  Revisit extraction and multi-process sharding separately when measured
  requirements justify them.

## Reproducing the focused checks

Run at repository root with a local target directory. The architecture check
compares production edges and frozen witnesses to the audited base. The
closure check resolves shipping profiles separately, including the silent
client, headless server and both no_std extension crates.

```sh
python3 tools/qualify/architecture.py
python3 tools/qualify/closures.py
cargo test --locked --release -p carve-server --features test-support --test rank_refresh -- --nocapture
cargo test --locked --release -p carve-server --features test-support --test runtime -- --ignored --nocapture --test-threads=1 hub_population_soak ballot_delivery_500 multichannel_500
CARVE_SEEK_VIEWERS=500 CARVE_SEEK_RATE=100 cargo test --locked --release -p carve-server --features test-support --test runtime paced_concurrent_seek -- --ignored --nocapture
```

The population tests drive the scheduler clock explicitly. Their work
histograms separate server slices and transfer handshakes. The paced seek
test measures release-to-completion latency including sibling interference
on Linux. The rank probe counts only the publication turn on the calling
thread. It excludes setup, storage commits and instrumentation output.

For the Vulkan gallery, set `CSS` and `MAPS` to an installed read-only game
tree and its BSP directory and `CARVE_CAPTURE_DIR` to a new output directory.
Use the actual pending notice emitted by the writer test. The gallery submits
controlled views on a local map and checks each card button against its
command. The shipped client excludes the capture harness.

```sh
export CARVE_WR_CANDIDATE="$(cargo test --locked --release -p carve-plugins --lib retained_candidate_is_never_an_awarded_record -- --nocapture | sed -n 's/^.*CANDIDATE //p')"
cargo test --locked --release -p carve-client --lib --features qualification wave27_gallery -- --ignored --nocapture --test-threads=1
```
