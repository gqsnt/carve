# Acceptance targets

## v0.4.5 qualification

Frozen baseline `1355370`. Local checks, absolute hardware limits and comparable historical deltas are reported separately in [measurements](BENCHMARKS.md). A missing sensor, failed witness, wrong build, dirty source or more than 2% steal invalidates the run. All times are elapsed times. No floor subtraction or averaging away a failed arm.

| Row | Domain | Contract |
|---|---|---|
| 1 | Occupied world | Scheduled release to completion p99.9 at most half an interval, 7.5 / 5 / 3.90625 ms. At most one miss per 100,000 ticks including skipped deadlines, streak at most one or two at 500 players. Zero skipped simulation steps or cut Overtime runs. Local scheduling and recovery here, target host capacity deferred. |
| 2 | CPU and network | Effective socket limits verified, zero receive-buffer drops. On the external host at 150 players, Hub plus PostgreSQL at most 50% of vCPUs, peak at most 75%, egress p99 at most 30,000 B/s per player. |
| 3 | Resource stability | Eight simulated hours and paced churn after warmup. PSS, live allocator and VRAM slopes within twice noise of zero and at most 1 MiB/h in magnitude. Keep both active and drained allocation readings within the limit. No net FD, thread or connection growth. |
| 4 | Durable commits | Both backends, 100k players, 1M historical runs, 10 worlds and two Hubs. All 3,000 submissions plus a 60 s PostgreSQL outage. Healthy p99 ≤1 s, burst ≤10 s, tick stall ≤10%, cross-Hub policy p99 ≤2 s. PostgreSQL lock hold p99 <5 ms under 50 ms blob delay, including the wait and durable acknowledgement. The 3,500-submission control has the same limit. At most four connections per Hub. Preserve incident replay across updates and collection. |
| 5 | 1080p pacing | RTX 2060 SUPER, `surf_me`, 31 ghosts, HUD and audio. Input to same-frame GPU fence p99.9 ≤2.778 ms at 360 Hz, ≤0.1% misses, streak ≤2, timestamps and zero validation errors. 540 Hz at ≤1.852 ms is a stretch. |
| 6 | Load and transition | On that GPU, 1080p cooked `surf_4am`, ≥95% visible texture coverage with perturbation, <500 ms and peak RSS <256 MiB. Stretch <250 ms and <200 MiB. Preloaded Commit to present p99 <200 ms at 50 ms RTT for 150 players, no refused transfers. |
| 7 | Determinism and parity | Exact three-rate and retained command digests, two 2.04M C++ comparisons, quantized trajectory and exact finish gates, WAV digest and rollback deduplication. Separate human holdouts and four native platforms require external evidence. |
| 8 | Release isolation | Zero steady allocations in the four named scopes. Zero forbidden dependencies, first-party unsafe code or disabled dispatches. One and 31 ghosts use equal draw counts ≤4. Clean tracked text, defaults and asset exclusions. |
| 9 | Diagnostics only | Five mechanical floor probes below 150 nonblank lines each, historical SDK drives, `measure.rs`, bot observations, pass timing, offline audio, lock attribution and syscall context. |

T0 checks exact invariants in under 60 s per case after compilation. T1 uses 4–15 interleaved pairs in under 30 minutes per case, reserving twice the measured noise. T2 samples full resource histories. Loopback and software graphics certify local function only. The historical thresholds below belong to their named releases.

---

## Historical Wave 1 gates

Baseline `01de909`. P0 and P8 each used their sole catalog pass. Both returned 154/154 and 59,136 paired steps with byte-identical CSVs. Keep the original presets' physics cases, timer gates and five x86 SDK pilots. Count at most two evidence-driven optimization passes for each stretch after its baseline, followed by one final measurement. Carry remaining misses as `MEASURED_MISS`.

| Checkpoint | IDs | Required evidence |
| --- | --- | --- |
| P0 | W1-M01 | Dual license, neutral product presets and UI, target inventory and dependency audit. |
| P1 | W1-M02–M04 | Scalar and FP checks, versioned retained runs, portable golden CIN, complete POV and binary replay fixtures, control and cfg tests. |
| P2 | W1-M05–M07 | Reproducible bounded visual cache, material references, proxies, fallbacks and glyphs, raw/cooked scene and image comparisons, incremental uploads. |
| P3 | W1-M08 | Feature-gated sound, device recovery, channel settings, stable rollback identity and offline WAV gate. |
| P4 | W1-M09–M12 | Replay controls, rival beyond top ten, live session spectating, HUD editing and menus, diagnostic opt-in, link confirmation and IPC, protocol and scene handoff. Commit v0.3. |
| P5 | W1-M13–M15 | Hub lifecycle and protected transfers, twelve transition cases, bounded interest, overload, resume, party and shared presence, version, metrics and durable command acknowledgements. |
| P6 | W1-M16 | Server-authorized chat, per-tab preferences, hostile mask tests, abuse controls, name policy, evidence and presence hook. |
| P7 | W1-M17–M19 | Four generic primitives, ghost batching, ABI v2, actual wasm32 build, 32-runner race and knockout with elimination, reconnect and spectator checks. |
| P8 | W1-M20–M24 | Strict build matrix, dependency and unsafe gates, two 2.04M suites, three demos, golden WR, five SDK drives, final catalog, six opaque Lavapipe frames with zero validation errors, Hub soak and operator handoff. Commit v0.4. |

| ID | Measurement | Hard target | Stretch |
| --- | --- | --- | --- |
| W1-B01 | RTX 2060 SUPER, 1080p textured cooked surf_4am, first and controllable frame, slowest streaming frame and process peak RSS | First <500 ms, VmHWM <256 MiB | <250 ms, <200 MiB |
| W1-B02 | Single-world tick p99, wire Mbps and RSS with 32, 64, 150 and 500 active runners, plus concentrated 500 | 32p baseline <50 µs | Report larger cells |
| W1-B03 | 31 ghosts, 1080p RTX FPS and draw count | One instanced ghost draw | Measure |
| W1-B04 | WAV render time and active race, knockout, SSJ, StrafeTrainer and telemetry | Zero steady tick allocations | Measure |

P0 target inventory on Ubuntu 26.04.1 x86-64, i5-13600K, Rust 1.100.1 and mold 2.40.4. Native Linux, stable wasm32 ABI and Windows GNU workspace checks passed. Windows used Rust 1.97.1 and a local Zig 0.14.1 cross-compiler because MinGW was missing. No installed AArch64 Rust target, QEMU or Wine. No Windows execution or physical 360 Hz result can be inferred.

### Wave 1 measured disposition

The [v0.4 test record](BENCHMARKS.md) covers tested code `9054f59`. The [handoff](STATUS.md) maps every gate to evidence. All mandatory gates passed. One time target had a `MEASURED_MISS`, so the outcome is `WAVE1_COMPLETE_WITH_STRETCH_MISSES`.

| ID | Result on the release workload |
| --- | --- |
| W1-B01 | All three first textured draws met 500 ms. First launch 384.907 ms missed 250 ms, despite a 139.725 ms median. Peak 178,976 KiB (174.78 MiB) met both memory limits. Two optimization passes, then the final sample. |
| W1-B02 | Comparable 32p wire p99 medians 36.416 and 27.729 µs. With authenticated packets, extra commands and Hub modules, 57.880 and 50.302 µs. Both expanded cells exceed 50 µs. Larger populations and socket costs are reported separately. |
| W1-B03 | 31 ghosts in one draw. 1,973.65 offscreen FPS on the RTX at 1920 × 1080 on `surf_me`. |
| W1-B04 | 3 s of stereo PCM in 6.407 ms median. Zero foreground allocations across 32 ticks of two active 16-player groups. |

No B02–B04 performance optimization rounds. The queue correction addressed an admission failure. The evidence records its cost. Physical 360 Hz feedback and native Windows remain playtest items.

---

## Historical v0.2 acceptance matrix

The following gates governed v0.2. Preserve the v0.1 thresholds below unless explicitly superseded. Report evidence by ID. One baseline catalog pass is available for import validation, followed by one final paired corpus pass. Intermediate checks use selected fixtures. Do not edit the existing pilots or local course definitions beyond mechanical API changes.

| Phase | MUST | Acceptance evidence |
| --- | --- | --- |
| P1 | M01 | Deterministic canonical math, versioned SHA-256 manifests, golden traces, audio hooks, 2,040,000 C++ comparisons, three demo gates and five full drives. |
| P1 | M02 | Independent course rules and movement IDs, multiple starts, cap, AutoBhop, NoBhop, both AntiPrespeed effects, seven pad poses, ramp and input edge cases, F8 colors. |
| P1 | M03 | Six-tier restart resolver with supported return poses, lobby fixture, surf_ace, surf_boring and surf_aether. |
| P1 | M04 | Pinned wrldspawn and srcwr JSON, CSV and native import, provenance, all 154 dispositions and preserved main courses. |
| P2 | M05 | SQLite v4 to v5, stable identities, SHA-256 board keys, sourced tiers and moderation tables. |
| P2 | M06 | Immutable accepted runs and atomic invalidation restoring PB, WR and ranks. |
| P2 | M07 | Bounded off-tick reads and batched writes. Inject slow storage with 32 active players. |
| P3 | M08 | Crash-consistent content-addressed blobs, integrity, unavailable data handling and orphan GC. |
| P3 | M09 | One applied-input stream, 30 s evidence, Top-10 payloads, exact local and lossy UDP verification. |
| P4 | M10 | Versioned LE simulation cooker, SHA-256, bundled zstd, provenance, deterministic rebuild, bounded hostile input checks and direct loading. |
| P4 | M11 | Paired raw and cooked execution of all five drives and one final 154-map sweep. |
| P5 | M12 | CRV13 negotiation, ≤352 B discovery, manifest, bidirectional reliable recovery and MAC under lossy UDP at all three rates. |
| P5 | M13 | Course activation tick, live zone invalidation and prediction parity on pad and restriction fixtures. |
| P5 | M14 | Cookie first, issuer and nonce proof, guest isolation, mint command, negative admission tests. |
| P5 | M15 | Empty-catalog FastDL with no Steam lookup, guarded download, quotas, cancellation, rotation and digest rejection. |
| P5 | M16 | Isolated byte ABI, SSJ and StrafeTrainer, identical serialized dispatch with zero steady allocations. |
| P5 | M17 | Declarative single-draw HUD, per-mode TOML persistence, two keyboard menus, stale/focus checks and four inspected opaque Lavapipe frames. |
| P6 | M18 | Two live servers, private PostgreSQL 18.7 and shared blobs, concurrent ties, WR playback, ban sync and listener recovery. |
| P6 | M19 | Trusted roles, pre-slot bans, moderation, reports, tiers, zone permissions, expiry and immutable audit. |
| P6 | M20 | Zero-allocation log-only extension, 30 s evidence and separate synthetic anomaly, three human and five synthetic pilot reports. |
| P7 | M21 | Strict formatting and Clippy, both workspace test graphs, release build, dependency and unsafe checks, oracle, demos, drives and final paired sweep. |
| P7 | M22 | Reproducible B01–B04 reports with profiles, backend, modules, command mix, workload, hardware and daemon accounting. |

| ID | MEASURE | MUST | STRETCH |
| --- | --- | --- | --- |
| B01 | surf_4am cold and warm cooked load, stored and decoded sizes | Warm median <15 ms | <5 ms |
| B02 | 32 active players with codecs on surf_me 66⅔ Hz and bhop_lego2 100 Hz, baseline and expanded command mix on SQLite and PostgreSQL | Comparable v0.1 p99 <50 µs | Expanded p99 <55 µs |
| B03 | 32-player steady and peak RSS during ordinary play, ten-minute capture and synchronized finishes, PostgreSQL daemon separately | Report all | None |
| B04 | Ed25519 verification and post-cookie admission | Report both | <50 µs single verification and <150 µs total |

Measure before optimization. Allow at most two evidence-driven passes per stretch and a final measurement. Record any remaining stretch as `MEASURED_MISS` and move on. Keep the 60% audit and 90% closeout deadlines in the ignored state file.

### Reading the release gates

The commands, host, baseline and measurements are in [BENCHMARKS.md](BENCHMARKS.md). [STATUS.md](STATUS.md) maps every ID to its result. The v0.2 contract assigns active memory to B03 measurement. Keep the v0.1 15 MiB comparison visible, including any excursions. No new threshold applies to synchronized save latency, PostgreSQL daemon memory or anomaly signal frequency.

- **M01, M11 and M21.** Both math contracts run the 90,000-case parameter across the original 204 cells, with no error allowance added. The portable profiles must match their committed golden digests. The five frozen v0.1 drives retain their own SDK arithmetic, original timings and ghost checks. Report portable pilot behavior separately. Require bit equality between raw and cooked for each of the five entire input streams in **both** arithmetic modes and for both bodies in the paired catalog pass. A raw/cooked match alone proves no course finish.
- **M02–M04.** All seven pads need positive and negative controls. Check the two fallback maps and the authored control. Count imports by source and disposition, including unmatched maps and rejected tracks. Neither acceptance of every community row nor new hand-authored courses is a release criterion.
- **M05–M09 and M18–M20.** An invalidated record must restore the prior legitimate PB and board order in one transaction. Delay storage 50 ms per operation. Require continued foreground progress, durable evidence on the alert fixtures and nanosecond equality on replay, including filled input gaps. Use separate live database and two-process tests for PostgreSQL.
- **M10 and M12–M17.** Require repeated cook equality and bounded rejection, authenticated transport recovery at 15, 10 and 7.8125 ms, a genuine empty catalog test, no allocations in steady native or byte dispatch, and four inspected opaque GPU fixtures with one HUD draw and zero validation errors.
- **M22.** B01 measures the cooked map interval in a fresh process, with complete ready time reported separately. Use the existing B02 statistic from `tools/bench/server.py`, the median of three nearest-rank p99s, and report the worst repetition as well. Use 1,000 warm-up ticks followed by 12,000 measured ticks per repetition. Keep the original pilots and codec path. Price authenticated command-heavy play separately. B03 includes 600 seconds of paced capture and a 32-way finish on each backend. B04 measures the signature separately and the two server polls together over 1,000 distinct certificates after 100 warm-ups.

## v0.1 baseline

These are pre-implementation targets, not observed measurements. Record exact inputs, build, machine, tick interval, populations, failures and distribution summaries alongside results. Keep this baseline visible when a target is missed.

| Area | Gate |
| --- | --- |
| Synthetic physics | At least 10,000 seeded randomized one-tick comparisons **per** 0.015 and 0.010 s interval against compiled SDK movement, with flat, ramp, step, duck and air cases. No discrete state disagreements. Maximum absolute component error ≤ 0.0001 units for position and ≤ 0.001 units/s for velocity. Report exact matches as well. |
| Live recordings | Decode all staged clips and account for every command and packet, map, rate, gaps and resets. Report Euclidean position and velocity error p50/p95/p99/max on all comparable ticks and separately on continuous gameplay. Aim for continuous open-loop p99 ≤ 0.125 units and ≤ 2 units/s. Contiguous 2 s rollouts without feedback should have p99 endpoint error ≤ 4 units and ≤ 10 units/s. No substitution of estimated motion for measured authoritative state without disclosure. |
| Core | Zero heap allocations for steady movement, traces and map I/O per tick. Bit-identical same-build deterministic prediction with identical histories at all three intervals. No GPU or window dependency reachable from the headless server. |
| Maps | Parse, build collision, compile gameplay and report I/O diagnostics for 100% of local community maps (154 at bootstrap, including the original 150 and v19). Exercise spawns, traces and displacement geometry. Zero panics or silent drops. No server reads from pakfiles, texture or lighting lumps. |
| Load and memory | On i5-13600K Linux x86_64, release, warm filesystem, fresh process per sample. For surf_4am target median map load < 25 ms and peak RSS < 16 MiB. For the eight-map suite target median load < 100 ms and idle RSS < 32 MiB each. Report process peak and steady RSS separately. |
| Server | On surf_me at 66⅔ Hz and bhop_lego2 at 100 Hz, 10,000+ active ticks after warmup per population. Report p50/p95/p99 and RSS for 1 and 32 runners. Aim for p99 < 20 µs and < 200 µs respectively and < 32 MiB steady RSS. Empty dedicated server < 1% of one logical CPU. |
| Transport | Exercise real UDP, duplicate/reordered input, loss (≥ 5%), latency and jitter. No unbounded history. Eventual convergence after delivery resumes, with exact acknowledged state. Verify local channel play without encoding. |
| Services | Integration tests for course and style separation, timer/zone transitions, practice restrictions and commands, simultaneous independent blocks, compact ghost round-trip, WR/PR and maps left after SQLite WAL reopen. |
| Display | At least two distinct views each of Santorini (0811edd6), surf_me, bhop_lego2, bhop_octagon in both BSP-only and textured modes on Lavapipe. Inspect all 16+ PNGs. Zero wgpu validation errors. Aim for ≤ 8 shaded and ≤ 64 textured draws per view including HUD. |
| Client | Aim for typical map startup < 1 s and sustained ≥ 360 fps at 1920×1080 on RTX 2060 SUPER. Report actual frame timing and scope, separately from software renders. Subjective Wayland lock, mouse feel and 360 Hz presentation remain UNTESTABLE_IN_LAB without a direct display playtest. |

Use `cargo fmt --all -- --check`, `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and a release build as final gates. Run local-data checks explicitly. Test fixtures in Git must be original or synthetic. Document unknown behavior and missed thresholds without adjusting the gates to observed results.

## Expanded playtest gates

After the first measurements, stricter server targets were added. Retain the original table. Also check **< 15 MiB** steady RSS for the release suite and active tests, and **< 50 µs** p99 for 32 players on surf_me and bhop_lego2 with CS:S defaults. Include measurements with codecs. Report excursions and peak RSS. Cold decompression on surf_4am remains a documented miss.

Exercise typed feature selection, surf and bhop commands, split comparisons, rankings, bot spectating, map nominations and a live level switch. Round-trip TOML including cfg import and favorites. Check that stateless info requests do not create players. Verify direct connection without a map argument, wrong local revision rejection, disconnect and reconnection. Visually inspect the native renderer's main menu, server favorites with real loopback status, and both movement HUDs on Lavapipe.

## Additional camera check

The surf clip exposes variable standing view offsets in low tunnels. After inspecting geometry and before changing playback, set a supplementary open-loop target of p99 ≤ 0.02 units for continuous one-step vertical view-offset error, both overall and for standing observations below 63.99 units. This is a fit to the supplied data. Keep the shared movement and CSS hull C++ fixtures unchanged, and report discontinuities and two-second eye errors separately.
