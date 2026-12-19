# Carve v0.4.5 measurements

## How to read the evidence

With Wave 2.4 and later, build `cargo build --release -p carve-client --features qualification` before using historical commands with `--render`, `--camera` or `--benchmark`. Use the same feature for the `views` example. The measurements below retain their original revision and build settings.

The Wave 2.4 transfer fixture spaces preflights and joins within the [single-address admission budget](docs/UDP.md#discovery-and-admission) and continues presenting the source on each surface during Prepare. All clients have independent scenes ready before the timed batch. The fixture still includes each destination present and GPU fence in the Commit interval. It checks the live Hub population before quit and an empty Hub afterward. Compare absolute results within this setup. Earlier trials used a different loading schedule.

[Targets](TARGETS.md) define nine rows. Use the local `artifacts/wave1_5/summary.md` for the results at the checked-out SHA. It lists every attempt and links to the hashed raw traces. The JSONL ledger and raw data stay outside Git. Only receipts generated after the source commit with a clean checkout qualify. The earlier checkpoints below document decisions, including failed attempts. The seal, local test data and private term list are required for an authoritative run. Reports for previous releases use different boundaries.

All local release measurements use Linux x86-64 on a Core i5-13600K, 30 GiB RAM, Samsung 980 PRO 1 TB on ext4 and GeForce RTX 2060 SUPER. The system runs Ubuntu 26.04.1, Linux 7.0.0-48-generic, NVIDIA 595.112.07, Rust 1.100.1, release ThinLTO and PostgreSQL 18.7. Graphics tests name their adapter. A virtual Wayland output and Lavapipe test functionality. Neither measures physical scanout.

The `1355370` baseline was sealed before implementation. Its original checkout lacks the new timing and completeness sensors. Its absolute qualification and all deltas against that seal remain `INVALID`. An interleaved comparison on one revision answers a different question. A passing absolute test establishes only its own stated scope.

- T0 checks exact counters, hashes and adverse controls. Compilation is separate from the 60 s execution limit per case.
- T1 uses alternating AB and BA pairs. The noise estimate is 1.4826 times the largest median absolute deviation among the A, B and paired B−A series. Reserve twice that estimate against the median under test. Each arm must also meet the applicable absolute gate. A negative margin cannot be made up in a different row.
- T2 retains warmup data and reports post-warmup least-squares slopes. Noise is the greater of slope standard error and one measurement increment over the duration. Both the two-noise limit and 1 MiB/h ceiling apply. Headless workers have zero GPU residency.
- Localhost networking, including the 150-session transfer, measures local behavior. The generator and Hub share a machine. No host capacity, packet-loss tolerance on the public internet or remote CPU budget follows from these results.

## Reproduction on the qualification host

Use a clean checkout with the original sealed ledger and locally authorized SDK, demos and content. Keep the existing frozen visible reference under the ignored artifact directory. Its SHA-256 begins with `066dc372995b` on this host. `scratch/private-terms.txt` holds the private distribution review terms, one literal per line, outside Git. The hygiene receipt records the list digest and count. A source-only checkout can run the public-pattern check and ordinary suites without access to the private ledger. Use an unprivileged user for the disposable clusters. Each cluster listens only on a fresh socket under `scratch`.

```bash
export CSS='/path/to/Counter-Strike Source'
export MAPS="$CSS/cstrike/download/maps"
export TMPDIR="$PWD/scratch/tmp" CARGO_TARGET_DIR="$PWD/target"
export CARGO_HOME="$PWD/scratch/cargo" XDG_CACHE_HOME="$PWD/scratch/xdg"
export PATH="/usr/lib/postgresql/18/bin:$PATH" PYTHONDONTWRITEBYTECODE=1
export RUSTFLAGS='-C link-arg=-fuse-ld=mold'
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json
export NVIDIA=/usr/share/vulkan/icd.d/nvidia_icd.json
export CARVE_RECEIPTS_OUT="$PWD/artifacts/wave1_5/receipts.jsonl"
export CARVE_PRIVATE_TERMS="$PWD/scratch/private-terms.txt"
mkdir -p "$TMPDIR" "$XDG_CACHE_HOME"
export MESA_SHADER_CACHE_DIR="$XDG_CACHE_HOME" __GL_SHADER_DISK_CACHE_PATH="$XDG_CACHE_HOME"
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo clippy --locked --workspace --all-targets --features carve-server/postgres -- -D warnings
cargo test --locked --workspace
tools/bench/pg-cluster.sh cargo test --locked --workspace --features carve-server/postgres -- --test-threads=1
cargo build --locked --release --workspace
python3 tools/qualify/closures.py
python3 tools/qualify/hygiene.py

export CARVE_FLOOR_MAPS="$(mktemp -d "$PWD/artifacts/wave1_5/rebuild-XXXXXXXX")"
M="$MAPS/surf_4am.bsp"
F="$CARVE_FLOOR_MAPS/surf_4am"
LAB=target/release/carve-lab
"$LAB" import-props "$M" "$F.cvp" "$CSS"
"$LAB" cook-sim "$M" "$F.cvmap-sim" --props "$F.cvp" --check-repeat
"$LAB" cook-vis "$M" "$F.cvmap-vis" --props "$F.cvp" --game "$CSS" --check-repeat

Q=tools/qualify/run.py
python3 "$Q" controls exact oracle protocol wire capture visual hygiene floors
tools/bench/pg-cluster.sh python3 "$Q" storage
tools/bench/pg-cluster.sh python3 "$Q" authority
tools/bench/pg-cluster.sh --million-rows python3 "$Q" durability
tools/bench/pg-cluster.sh python3 "$Q" load
python3 "$Q" seek cold render transfer
tools/bench/pg-cluster.sh python3 "$Q" plateau
tools/bench/pg-cluster.sh python3 "$Q" churn
python3 "$Q" summary
```

The `surf_4am` repro imported 421 hulls. The source reported 252 unresolved solid placements, including sky models. The resulting 1,002,238-byte simulation and 8,382,326-byte visual cache matched the pre-existing input files byte for byte. Their SHA-256 digests were `d898cc7b229c240baf89ae378c599ce320f065235f7974ffa603fa85bf70459b` and `5ba97977f5a0ceda0d62fca0e6f2239846668c7b5fe5ae9cdd936376a2c7b22c`.

## Development checkpoints

Each hash pair names a committed revision and the prefix of its independent raw trace. The final per-revision report takes precedence.

| Test | Revision / trace | Observation |
|---|---|---|
| Controls and calibration | `52552b3 / 65865dcf, c0d7986a` | All eight adverse controls were caught. Two independent 2,040,000-command C++ comparisons returned zero differences. Ten continuous gates passed on three staged POV clips. All three strict unbroken diagnostics failed and had no timed finish. |
| Identity and retention | `1c7d7e8 / f86eb345` | Both databases, incident playback after collection, portable proof tampering, issuer separation, sanctions and redaction. |
| Real UDP, 100 Hz | `b4540e3 / c35a7d32` | 16 local repetitions. 2,568,800 inputs and 5,200 durable mains reconciled with no drops. Two 500-runner runs reported 3 and 8 late slots. Keep this failure of the external deadline target visible. |
| 1080p cold launch, `surf_4am` at 66⅔ Hz | `69c42b4` → `485b98b` → `bdace40 / 0676f289` | The first coverage check exposed a roughly 2.25 s wait and 325 MiB peak. Prioritizing the playable spawn and using smaller GPU staging allocations brought the delay to 510–596 ms. Advancing the visible sky layer and comparing mapped pixels in place brought worst qualifying time to 232.72 ms and peak to 210.28 MiB. Two passes. The 200 MiB stretch was a `MEASURED_MISS`. |
| 1080p paced, `surf_me` at 66⅔ Hz | `876f94a / c17529b4` | 31 moving ghosts, HUD, 48 kHz stereo null sink. At 360 Hz the worst p99.9 to fence was 1.715950 ms, zero misses in 6,480 frames. At 540 Hz it was 1.893092 ms with 8 misses in 9,720 frames, longest streak one. `MEASURED_MISS` at 540 Hz. |
| Local Hub transfer | `c9cd13f / 4e87d2c6` | `bhop_eazy_v2` to `bhop_strvfe02`, 100 Hz, 50 ms RTT, 150 independent client sessions and surfaces sharing a GPU. All 1,200 destination frames presented. Worst p99 185.091 ms. |
| Control traffic | `8526afc / c7cd8c1d` | 66⅔, 100 and 128 Hz. The tests covered a 500-entry hidden roster and an encrypted, ordered in-session transfer with one audio device and zero reconnects. |
| Authority | `82f6b85 / 8402d6c3` | Twelve Hub transitions, one recovered PostgreSQL acknowledgement loss, SQLite publication retry, crash recovery and the unchanged-course guard over 10,000 ticks and 50 finishes. The protected Overtime attempt verified at 6,953,279,463 ns. |
| Client checks | `876f94a / 769132ea` | One sim decode and one visual decode, no repeat cook on hit, no visibility rebuilds in four angle wraps. One instanced draw at both one and 31 ghosts. |
| Mechanical floors | `52552b3 / 2bad1079` | Five probes of 42–109 lines. The UDP cases received 130,944 echoes with zero receive-buffer errors. The two databases each completed 32 commits. These checks do not reduce application latency figures. |

### Client measurement boundaries

- Cold load uses four pairs of fresh processes. Arm A warms file data. Arm B requests eviction of only the private copies' pages. The OS may retain pages. The timer includes startup through readback of a frame matching at least 95% of the frozen visible textured region. The RTX reference has 1,898,939 pixels distinguishable from the procedural fallback. Replacing a visible layer lowered the full match count to 1,662,937. Restoring it recovered all reference pixels.
- The allocation gate covers steady Carve frame preparation. Over each 60-frame sample there were zero allocations in that code and 724 allocations inside `wgpu` writes, counted separately. The ghost draw count excludes the map and HUD. The paced run uses six alternating pairs at 360 and 540 Hz, same-frame GPU completion, pass timestamps and null audio output. Device-to-photon timing remains unmeasured.
- The transfer fixture uses four pairs with 150 sessions, separate 720×405 Wayland surfaces, procedural materials, no prop supplement and a shared RTX device. Each latency ends at the destination present call. Arm B injects an extra 8 ms before present. The private virtual display establishes functional presentation, without measuring scanout or external Hub capacity.

### Persistence and memory

A fresh private PostgreSQL 18.7 cluster runs with `fsync`, `synchronous_commit` and `full_page_writes` enabled. Each backend starts with 100,000 players and 1,000,000 historical runs on ten maps. Two Hubs each keep ten worlds open. Four pairs alternate the busy Hub. Each arm submits 500 main finishes and five stages per player at 100 Hz. A separate six-stage control raises the count to 3,500. Readback uses a fresh connection. Outage recovery submits another 3,000 while PostgreSQL is stopped.

Early lock timings failed. At `04bc919 / 4ddc6a2d` one PostgreSQL arm took 5.074 ms at p99 from before the lock request through durable acknowledgement. All runs survived, including the outage. Wait alone stayed below 5 ms. Retain the single ordered cursor. Prepare the publication and revision statements on connection setup. Compression and durable file writes run outside the serialized transaction.

The first paced run failed on PSS. A second (`94114e7 / 55dfa3f5`) rose by 64 KiB after warmup and then leveled out, for a fitted +361,713 B/h against a 155,574 B/h two-noise limit. Mapping-level diagnostics identified repeated incident compression allocations. A worker now reuses the encoder and bounded buffers. The resident cost of reuse counts in the total. The paced test retains the original pre-drain allocator gate and adds a second reading with the entire storage FIFO drained, including flag and account writes. Neither measurement subtracts queue, instrumentation or library memory.

**Seeded storage, `84ed921 / 7745e14f`.** On this SSD the qualifying private cluster used 1 GiB shared buffers, 4 GiB maximum WAL, 32 MiB WAL buffers, LZ4 page compression, `fdatasync` and `wal_init_zero=off`. The last setting skips the initial zero-fill of new WAL segments. All commit data still goes through durable sync. The probe now records the settings before and after the outage. Use `--million-rows` only for this workload on a PostgreSQL 18 build supporting LZ4. The option changes the disposable cluster under `scratch`. It has no effect on a deployed database.

| Worst observed per arm, including the 3,500 control | SQLite | PostgreSQL |
|---|---:|---:|
| Verified submissions, all arms | 27,500 | 27,500 |
| Longest burst through readback | 6.230 s | 7.005 s |
| Healthy finish p99 | 92.750 ms | 234.094 ms |
| Policy p99 | 608.137 ms | 209.188 ms |
| Tick storage p99 | 4.507 µs | 4.122 µs |
| Tick storage maximum | 228.864 µs | 245.081 µs |

PostgreSQL used three connections per Hub. Peak sampled PSS was 943,484,928 bytes across the PostgreSQL processes and 337,991,680 bytes for the two-Hub harness. Lock wait p99 reached 0.095 ms. Lock time through commit reached 4.035 ms p99, with 0.454 ms of headroom after reserving 1.237 ms for noise against the B median. The server admitted and recovered all 3,000 additional submissions through a 60.005 s outage, with zero refusals. Recovery took 5.609 s.

This timing is sensitive to storage configuration and device load. With the larger cache and zero-fill enabled, `7c141580`, `9efdf9ec` and `2a3cff63` still missed one or more lock limits. The four-row experiment (`163ff4f / e9ac9073`) had an `INVALID` receipt due to a report variable shadowing the SQL helper. Its diagnostic samples also showed worse contention. The worker returned to two-row transactions and the report was corrected. No cursor change, asynchronous commit or subtraction of the disk floor was used. The passing profile establishes a local observation. It does not isolate a causal effect for any one database setting.

**Paced memory, `84ed921 / 11ff903c`.** The 32-runner 128 Hz PostgreSQL soak on the synthetic `test` arena passed. It measured 3,840 rejoins and 3,508 new flags over 480 simulated seconds after 180 seconds of warmup. Including warmup, the fixture ran 84,480 ticks, 828,960 restarts and 5,280 joins. Server peak RSS was 29,597,696 bytes. The separately sampled PostgreSQL PSS peaked at 46,657,536 bytes. Server FD, thread and database connection counts held at 11, 3 and 2. GPU residency stayed at zero.

| Server metric | Range in bytes | Fitted B/h | Twice noise in B/h |
|---|---:|---:|---:|
| PSS | 27,194,368–27,195,392 | 0 | 61,440 |
| Rust allocator before drain | 60,362,711–60,363,383 | −675.3 | 3,077.2 |
| Rust allocator after drain | 60,362,903–60,363,175 | +240.0 | 1,639.5 |

The live allocator measures requested bytes across all Rust threads. Reserved pages need not be resident. PSS includes proportional shared mappings, native allocations and stacks. Neither value should be subtracted from the other.

---

## Earlier W15-05 checkpoint · Local capture and replay verification · 16 December 2026

Tested `c7e0eb68a71c6cd8e78a7d207ac839c5c8c5ee86` on Ubuntu 26.04.1 x86-64, Core i5-13600K, 30 GiB RAM and RTX 2060 SUPER, with Rust 1.100.1, `--locked --release` and local `mold`. These synthetic tests measure local scheduling and memory. VPS capacity remains unmeasured. Deltas against the sealed release are `INVALID` because it lacked these sensors.

**T0 capture passed.** Both 128 Hz cases decoded 3,840 visible commands with exact hashes and zero allocations in `Stream::push`. One restarted every tick for 12,000 ticks. The other forced proof eviction over 500,005 ticks and retained a 37-command anchor prefix. Live and ghost spectators accumulated zero capture bytes over 24,000 ticks. The reopened takeoff proof verified at 2,121,687,949 ns.

**T1 seeking passed.** Four alternating AB/BA pairs per rate delivered 6,600,000 accepted seeks. Each arm shared one replay preparation. The equally due 32-runner sibling world ran second and missed zero deadlines. The table shows its worst per-arm p99.9 from scheduled release to completion in ms on `bhop_alpha` and `bhop_beta`. Headroom uses the 500-viewer median after reserving twice the measured noise. A 2 ms delay in the first world registered in the sibling.

| Hz | 50 viewers | 500 viewers | Limit | Headroom |
|---|---:|---:|---:|---:|
| 66.666 | 0.5530 | 3.0638 | 7.5 | 4.3659 |
| 100 | 0.5140 | 3.1388 | 5 | 1.7646 |
| 128 | 0.5771 | 3.0638 | 3.90625 | 0.7865 |

**T2 memory** used 32 runners at 128 Hz on the synthetic `test` arena. SQLite ran eight simulated hours after a 30-minute warmup. PostgreSQL 18.7 ran eight paced minutes after a three-minute warmup, with 3,840 measured rejoins and 3,513 additional flags. The trace retains all warmup samples. The slope columns give server-wide bytes/h followed by twice the measured noise. VRAM stayed at zero. File descriptors, threads and database connections had zero net growth.

| Cell | PSS range (bytes) | PSS slope / 2× noise | Live allocator slope / 2× noise | Final FDs / threads / connections | Gate |
|---|---:|---:|---:|---:|---|
| SQLite | 20,092,928 throughout | +0.0 / 1,024.0 | +321.3 / 371.0 | 3 / 2 / 0 | PASS |
| PostgreSQL | 26,095,616–26,116,096 | +116,555.3 / 73,499.4 | -18,262.4 / 80,763.0 | 11 / 3 / 2 | FAIL |

A separate mapping-level profiling run on the same revision saw one anonymous region grow 32 KiB after warmup. Its overall PSS slope was +222,268 B/h against a 61,440 B/h noise bound, then PSS leveled off. That diagnostic run is separate from the qualification receipt.

**The paced test at this earlier checkpoint failed the PSS slope gate.** The server gained 19 KiB from the first measured sample to the last. Its fitted slope stayed below 1 MiB/h but exceeded twice the measured noise. PostgreSQL processes peaked separately at 46,442,496 bytes of combined PSS.

Run from a clean checkout after sealing the baseline. The ignored `artifacts/wave1_5/receipts.jsonl` indexes all four raw traces by SHA-256.

```sh
tools/bench/pg-cluster.sh python3 tools/qualify/run.py capture seek plateau
tools/bench/pg-cluster.sh python3 tools/qualify/run.py churn
```

# Carve v0.4 · Wave 1 measurements · 16 December 2026

**WAVE1_COMPLETE_WITH_STRETCH_MISSES** · `v0.4` · [Playtest and gate index](STATUS.md) · [Thresholds](TARGETS.md) · [Design](DESIGN.md)

The final code under test is `9054f59df71e20136f7e7e304febf3f8fa92a494`. The previous v0.3 boundary is `ac6da2a` and the starting point is `01de909`. Measurements below are local. Prior release data is preserved under the historical heading at the end.

| Workload | Key result |
| --- | --- |
| W1-B01 · `surf_4am` | Worst first textured frame 384.907 ms. **MEASURED_MISS** for 250 ms on launch one. Median 139.725 ms. Hard 500 ms and both memory goals met. |
| W1-B02 · movement + codecs | 32p baseline p99 36.416 µs on `surf_me` and 27.729 µs on `bhop_lego2`. Expanded authenticated 500p p99 1.630 and 1.324 ms. Full socket results follow separately. |
| W1-B03 · `surf_me` | 31 active ghosts in one instanced draw, 15 draws total, 1,973.65 offscreen FPS. |
| W1-B04 · audio and extension cost | Median 6.407 ms per 3 s WAV. Zero foreground allocations in 1,024 measured runner steps with both events active. |

## Environment and reproduction

All timed rows use **release with ThinLTO**, Ubuntu 26.04.1 x86-64, Linux 7.0.0-48-generic, glibc 2.43, i5-13600K, 20 logical CPUs under normal scheduling, 30 GiB RAM, Rust/Cargo 1.100.1, GCC/G++ 15.2 and mold 2.40.4. Vulkan used either the RTX 2060 SUPER 8 GiB with 595.112.07 or Mesa 26.2.4 Lavapipe with LLVM 22.1.2. SQLite was bundled with file-backed WAL. The separate PostgreSQL tests used temporary socket-only 18.7 clusters. Unless specified, `surf_*` is 15 ms (66⅔ Hz) and `bhop_*` is 10 ms (100 Hz). Timing is elapsed wall time. Compile and correctness checks use their stated profiles.

The local evidence root is `artifacts/wave1`. See `p8/final` for gates, `p8/physics` for oracles and drives, `p8/final-live` for service tests, `p8/b01-final` and `p8/b02-final` for per-process measurements and `renders` for the six fixed frames. Use Bash from this checkout with the read-only local SDK, game, demos, existing `props` and staged zone sources. Scratch inputs and outputs are intentionally absent from Git. The examples share these variables and use a fresh destination. The local mold setting is optional. Do not mix the legacy prop fixtures used by the frozen pilots with freshly imported playtest data.

```bash
cd "$(git rev-parse --show-toplevel)"
export ROOT="$PWD"
export CSS='/path/to/Counter-Strike Source'
export MAPS="$CSS/cstrike/download/maps" SDK="$ROOT/scratch/ref_sdk"
export SURF_FIXTURE="$(python3 tools/bench/fixture.py "$MAPS")"
export TMPDIR="$ROOT/scratch/tmp" CARGO_HOME="$ROOT/scratch/cargo" CARGO_TARGET_DIR="$ROOT/target"
export XDG_CACHE_HOME="$ROOT/scratch/xdg" RUSTFLAGS="-C link-arg=-fuse-ld=mold"
export __GL_SHADER_DISK_CACHE_PATH="$XDG_CACHE_HOME" MESA_SHADER_CACHE_DIR="$XDG_CACHE_HOME"
export PATH="/usr/lib/postgresql/18/bin:$PATH" PYTHONDONTWRITEBYTECODE=1
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json
NVIDIA=/usr/share/vulkan/icd.d/nvidia_icd.json
mkdir -p "$TMPDIR" "$CARGO_HOME" "$XDG_CACHE_HOME" artifacts/wave1
OUT=$(mktemp -d "$ROOT/artifacts/wave1/repro-XXXXXX")
LAB="$ROOT/target/release/carve-lab"
CLIENT="$ROOT/target/release/carve-client"
```

## W1-M01, W1-M18 and W1-M20 · Build, portability and CI

All commands below passed. The full default suite passed 288 tests and deferred 8 environment tests. With `carve-db/postgres` the counts were 288 and 10, with `carve-server/postgres` 288 and 11. The silent client passed 42 with three deferred. The release commands below and in later sections ran all eleven distinct environment tests explicitly, plus the SDK-only scrubber. No ignored result counts toward a pass.

```bash
cargo fmt --check
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --all-targets --features carve-db/postgres -- -D warnings
cargo clippy --workspace --all-targets --features carve-server/postgres -- -D warnings
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo clippy -p carve-client --all-targets --features audio -- -D warnings
cargo clippy -p carve-client --all-targets --no-default-features -- -D warnings
cargo test --workspace
cargo test --workspace --features carve-db/postgres
cargo test --workspace --features carve-server/postgres
cargo test -p carve-client --no-default-features
cargo build --release --workspace --locked
cargo test --locked --release -p carve-server --test dedicated golden_cin_wr_regression
cargo test --locked --release -p carve-ext-abi -p carve-extensions
env -u RUSTFLAGS cargo check --locked --target wasm32-unknown-unknown -p carve-ext-abi -p carve-extensions
env -u RUSTFLAGS cargo build --locked --release --target wasm32-unknown-unknown -p carve-ext-abi -p carve-extensions
```

The local Windows target check used the existing Rust 1.97.1 toolchain. The private `wincc` driver invokes local Zig 0.14.1 as `zig cc -target x86_64-windows-gnu`, removing a redundant `--target=…` supplied by the build tool. The stock MinGW compiler was unavailable.

```bash
rustup target list --installed
rustup target list --installed --toolchain 1.97.1
export ZIG_GLOBAL_CACHE_DIR="$ROOT/scratch/w1/zig-global" ZIG_LOCAL_CACHE_DIR="$ROOT/scratch/w1/zig-local"
export CC_x86_64_pc_windows_gnu="$ROOT/scratch/w1/bin/wincc" AR_x86_64_pc_windows_gnu=llvm-ar-21
env -u RUSTFLAGS cargo +1.97.1 check --target x86_64-pc-windows-gnu --workspace --locked --all-targets
```

The ABI dependency closure has only `carve-ext-abi`, `carve-extensions`, `arrayvec` and `libm`. Both crates compiled for wasm32. Native and serialized extension tests passed, including 200 entrants. [CI](.github/workflows/verify.yml) defines Linux, Windows and macOS replay/audio jobs plus the wasm32 compilation and dependency check. This session executed the native jobs on Linux only. No AArch64 target, QEMU or Wine was present. A metadata audit found no declared Linux dependency minimum above 1.89. This is separate from building under Rust 1.89.

All 12 Rust 2024 crates inherit `unsafe_code = "forbid"`. A lexical audit of 262 first-party Rust files returned zero `unsafe` words. The default tree had 197 unique names, all features 228, SQLite server 71, core plus lab 81 and PostgreSQL server 111. Zero forbidden sys crates even in the lockfile. No GPU, window or audio package in either server or in core. Tokio was absent from default builds. The PostgreSQL worker brings it into the optional build. zstd uses bundled sources and rustls uses ring. The client uses bundled audio C code and pre-generated bindings. Building the bundled libraries requires a compiler.

```bash
cargo tree --locked --workspace -e normal,build,dev --prefix none >"$OUT/default"
cargo tree --locked --workspace --all-features -e normal,build,dev --prefix none >"$OUT/all"
cargo tree --locked -p carve-server -e normal,build --prefix none >"$OUT/server"
cargo tree --locked -p carve-server --features postgres -e normal,build --prefix none >"$OUT/pg"
cargo tree --locked -p carve-lab -p carve-assets -p carve-bsp -p carve-vis -p carve-sim -p carve-net \
  -p carve-db -p carve-plugins -p carve-ext-abi -p carve-extensions -e normal,build --prefix none >"$OUT/core"
cargo tree --locked -p carve-ext-abi -p carve-extensions -e normal,build
cargo tree --locked --workspace --all-features -e features -i zstd-sys >"$OUT/zstd"
cargo tree --locked --workspace --all-features -e features -i ring >"$OUT/ring"
! grep -E 'libpq-sys|pq-sys|openssl-sys|alsa-sys|aws-lc-sys' "$OUT/all" Cargo.lock
! grep -E '^(tokio|tokio-postgres|postgres) ' "$OUT/default" "$OUT/core" "$OUT/server"
! grep -E '^(wgpu|wgpu-core|wgpu-hal|winit|wayland-client|x11-dl|maudio|maudio-sys|om-fork-.*miniaudio.*) ' "$OUT/server" "$OUT/core" "$OUT/pg"
! grep -F 'zstd-sys feature "pkg-config"' "$OUT/zstd"
grep -F 'rustls feature "ring"' "$OUT/ring"
! rg -w unsafe crates -g '*.rs'
python3 tools/qualify/hygiene.py
```

## W1-M02–M04 and W1-M20 · Physics, proofs and catalog

```bash
python3 tools/oracle/build.py
cargo run --release -p carve-sim --example oracle -- 90000
cargo run --release -p carve-sim --features sdk-fixtures --example oracle -- 90000
cargo build --release -p carve-lab
CARVE_TRACE_DEMO=1 "$LAB" demo-verify "$MAPS" scratch/ref_demos/*.dem >"$OUT/demo.log" 2>"$OUT/demo.err"
for d in scratch/ref_demos/*.dem; do
  CARVE_GAME="$CSS" "$LAB" wr-verify "$d" --maps "$MAPS" --diagnose
done
cargo test --release -p carve-lab --lib -- --nocapture
CARVE_PROPS="$ROOT/props" cargo test --release -p carve-lab --lib real_restarts -- --ignored --nocapture
```

The C++ reference and Rust matched **2,040,000 of 2,040,000** in portable math and **2,040,000 of 2,040,000** in the separate Intel fixture. For each profile 204 cells of 10,000 checks cover 1,080,000 shared and 960,000 CSS-body cases at 66⅔, 100 and 128 Hz. Seed `0x65b4f419b137da61`. Maximum position, velocity and eye component errors were zero. The SDK and Momentum source extractions remain separate from Rust. The portable C++ shim evaluates single-precision square root, reciprocal, epsilon and multiplication in the same order. It evaluates trig through the standard library from the f32 argument. Rust uses libm. The Intel fixture retains SSE normalization. The axial-wall subset uses a measured correction in the adapter. This test constrains the matched code paths and fixtures, with no general equivalence claim for a commercial binary.

The golden test compared newly recorded uncompressed CIN against committed synthetic hex, including checkpoints, finish, board version and retained-map verification. At P1 a private copy of a legacy database also replayed six VFY1 proofs. The real `surf_ace` test passed seven pads, NoBhop, AntiPrespeed and two live edits over 513 snapshots with 132 drops and no unplanned corrections. Two unzoned controls resolved to supported failure returns. Turnbind exemptions affect only the yaw signal. The cfg migration and F7 check are described under native checks.

### Three supplied POV recordings

In filename order the `.dem` clips cover `surf_quirky` (7,316 commands), `bhop_strvfe02` (10,346) and `bhop_eazy_v2` (1,450). No commands were missing. The surf clip's signon enables bunnyhopping. These replay profiles all used no cap. Intervals marked continuous exclude intervals with an observed position discontinuity greater than endpoint speed × time plus 64 units. The gate runs one acknowledged command and 134 or 200 ticks of closed simulation. “All” includes the discontinuities. The separate `wr-verify` diagnostic uses one seed to the end of the selected interval, with no reseeding.

Position in units and velocity in units/s, each **p50 / p95 / p99 / max**. Rows marked ✓ are the six existing movement gates. The four eye checks below also passed.

| Map | Window | n | Position | Velocity |
| --- | --- | ---: | --- | --- |
| `surf_quirky` | open-one-all | 7300 | 0.000000 / 0.000004 / 0.001315 / 39504.800781 | 0.000000 / 0.000017 / 0.000122 / 1458.963135 |
| `surf_quirky` | open-one-continuous ✓ | 7275 | 0.000000 / 0.000004 / 0.001245 / 9.239790 | 0.000000 / 0.000015 / 0.000122 / 615.983337 |
| `surf_quirky` | closed-all | 7167 | 0.001016 / 12739.401367 / 17557.875000 / 39504.968750 | 0.000041 / 258.890839 / 862.112427 / 3771.405518 |
| `surf_quirky` | closed-continuous ✓ | 5139 | 0.000061 / 0.003999 / 1.387320 / 2.514775 | 0.000008 / 0.000586 / 0.399250 / 8.111524 |
| `bhop_strvfe02` | open-one-all | 1521 | 0.000000 / 0.000000 / 0.000031 / 0.000994 | 0.000000 / 0.000015 / 0.000061 / 0.000139 |
| `bhop_strvfe02` | open-one-continuous ✓ | 1520 | 0.000000 / 0.000000 / 0.000031 / 0.000994 | 0.000000 / 0.000015 / 0.000061 / 0.000139 |
| `bhop_strvfe02` | closed-all | 3256 | 0.000031 / 0.700933 / 33.584270 / 35.814354 | 0.000043 / 0.000691 / 12.241803 / 42.809772 |
| `bhop_strvfe02` | closed-continuous ✓ | 2795 | 0.000015 / 0.000977 / 0.000986 / 0.200522 | 0.000061 / 0.000424 / 0.000563 / 0.000780 |
| `bhop_eazy_v2` | open-one-all | 1148 | 0.000000 / 0.000008 / 0.000008 / 0.000008 | 0.000000 / 0.000002 / 0.000015 / 0.000043 |
| `bhop_eazy_v2` | open-one-continuous ✓ | 1145 | 0.000000 / 0.000008 / 0.000008 / 0.000008 | 0.000000 / 0.000002 / 0.000015 / 0.000043 |
| `bhop_eazy_v2` | closed-all | 980 | 0.000011 / 9.659247 / 9.659247 / 9.659247 | 0.000000 / 8.082394 / 12.049473 / 45.424244 |
| `bhop_eazy_v2` | closed-continuous ✓ | 447 | 0.000004 / 0.000017 / 0.000026 / 0.000038 | 0.000000 / 0.000016 / 0.000031 / 0.000031 |
| `surf_quirky` | one seed | 7310 | 1002.921875 / 16299.603516 / 16998.951172 / 39504.207031 | 148.668671 / 3159.662842 / 3337.035889 / 3384.485107 |
| `bhop_strvfe02` | one seed | 10186 | 0.000977 / 28.590441 / 28.590452 / 28.590452 | 0.000034 / 0.000611 / 2.898054 / 401.220337 |
| `bhop_eazy_v2` | one seed | 1304 | 1.268444 / 9.399193 / 9.399193 / 9.399193 | 0.000000 / 8.197850 / 12.110002 / 45.424095 |

Maximum open-continuous eye errors were 0.001514 on surf (also 0.001514 over 1,013 low-standing observations) and 0.000061 on each bhop clip. The recordings contain 25 / 7 / 3 observed discontinuities and lack matching endpoints for 140 / 2,599 / 247 windows. The surf one-tick maximum includes a large velocity outlier even in continuous data. The log-only telemetry counted 3 / 1 / 1 yaw signals and no cadence or reversal signals over 18,803 human samples.

The unbroken intervals used acknowledgments 9566–16881, 11946–22135 and 1919–3226. All yielded zero main finishes. The surf map has eight pushes and four missing teleport destinations. The recording includes view corrections. A lost portal or off-map service action can move the simulation onto a different part of a course. The errors above do not identify a unique cause or verify a WR. The analytic input-stream test instead matched 202,500,000 ns and rejected an assertion 1 ns away. The `.rec` fixture tests check every truncated prefix, non-finite poses and altered position, angle, button and flag lanes. The two 100 Hz synthetic CLI observations in [the handoff](STATUS.md#verify-a-recording) matched SHA-256 `d0e813fd56912d574ff98eb89275186f5b79a9053f1a4a6f9ffb6ae33cb67b87` in both directions. The 19 ms negative control failed for their 20 ms header. These are trajectory comparisons.

### Five unchanged pilots, retained maps and the final pass

The SDK fixture ran five complete drives plus paired WR/PR playback and restart. Maximum interior coordinate error from ghost quantization was 0.0078125 u. All **23/23** stored main and stage inputs verified both against the mounted BSP and with `--retained`. Nine repeat simulation cooks were deterministic. For each main, `pair-sim` stepped the entire applied stream in both recorded and portable profiles and found no raw/cooked mismatch. Paired stepping checks consistency for a given profile. It does not convert an Intel fixture into a portable finish.

| Map | Hz | Applied commands | Scored ticks | Finish ns | Splits | CIN checkpoints | Proofs |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| bhop_eazy_v2 | 100 | 18,493 | 18,349 | 183,491,307,591 | 4 | 73 | 6 |
| bhop_lego2 | 100 | 59,817 | 59,686 | 596,854,649,850 | 0 | 234 | 1 |
| bhop_octagon | 100 | 7,207 | 7,064 | 70,641,988,296 | 0 | 29 | 1 |
| surf_me | 66⅔ | 11,149 | 10,979 | 164,676,644,774 | 4 | 44 | 6 |
| Santorini (0811edd6) | 66⅔ | 5,715 | 5,577 | 83,660,359,031 | 7 | 23 | 9 |

```bash
export DRIVE="$OUT/drives"
mkdir -p "$DRIVE" "$OUT/pairs"
cargo build --release -p carve-lab --features sdk-fixtures --example course_run
for m in bhop_eazy_v2 bhop_lego2 bhop_octagon surf_me $SURF_FIXTURE; do
  hull=()
  if [[ $m == surf_* ]]; then hull=("props/$m.cvp"); fi
  ./target/release/examples/course_run "$MAPS/$m.bsp" "$DRIVE/$m.sqlite" "${hull[@]}"
done
cargo build --locked --release -p carve-lab --features sdk-fixtures
export PAIRS="$OUT/pairs"
python3 - <<'PY'
from pathlib import Path
import os, sqlite3, subprocess
lab = 'target/release/carve-lab'
maps, drive, pairs = (Path(os.environ[k]) for k in ('MAPS','DRIVE','PAIRS'))
count = 0
for m in 'surf_4am surf_leet_xl_beta7z surf_whiteout surf_ace bhop_lego2 bhop_eazy_v2 bhop_octagon surf_me'.split() + [os.environ['SURF_FIXTURE']]:
    bsp, prop = maps/(m+'.bsp'), Path('props')/(m+'.cvp')
    out, db = pairs/(m+'.cvmap-sim'), drive/(m+'.sqlite')
    hull = [prop] if prop.is_file() else []
    subprocess.run([lab,'cook-sim',bsp,out,'--check-repeat']+(['--props',prop] if hull else []),check=True)
    if db.is_file():
        with sqlite3.connect(db) as conn:
            runs = list(conn.execute('select id,stage from runs where cin_sha256 is not null'))
        for rid, stage in runs:
            subprocess.run([lab,'verify-run',bsp,db,str(rid),*hull],check=True)
            subprocess.run([lab,'verify-run','--retained',db,str(rid)],check=True)
            if stage == 0:
                subprocess.run([lab,'pair-sim',out,bsp,db,str(rid),*hull],check=True)
            count += 1
assert count == 23
PY
CARVE_COOKED="$PAIRS/surf_4am.cvmap-sim" cargo test --release -p carve-server --test local standalone_and_fallback -- --ignored --nocapture
cargo build --locked --release --workspace
```

The two permitted catalog passes are **already consumed**. P0 and P8 CSVs compare byte-for-byte, SHA-256 `b2ff6db3eaa07f75e627210ae4e98c98206bd2c7b4b28868aecdbcea3c378356`. Exactly 154/154 passed, including one v19, 153 v20, 45 compressed and 77 displacement maps. The final pass covered 59,136 paired steps and 2,719,072 collision triangles. It found 15,590 clear spawn probes out of 15,632, one broken pak, 104,937 entities, 17,100 triggers, 12,104 teleports, 18 missing destinations, 86 missing filters and 31 unlinked blocks. Of 6,703 outputs the report includes 2 malformed, 1,608 unsupported and 158 unresolved, with 3,556 delayed actions. There were 31 unsupported triggers. No map was discarded.

```bash
# Recorded command for each of the two historical checkouts, once apiece.
"$LAB" sweep "$MAPS" >"$OUT/sweep.csv" 2>"$OUT/sweep.log"
# Compare the two already captured files without opening the maps.
cmp artifacts/wave1/p0/sweep.csv artifacts/wave1/p8/final/sweep.csv
```

## W1-M05–M07, W1-M09–M11 and W1-M21 · Scenes and presentation

At P2 all six installed/free visual files produced byte-equal repeated cooks and exact decoded scene round trips. The `surf_4am` installed cook was 8,382,326 bytes compressed and 33,659,110 bytes decoded. The cache stores material names and baked lighting, with no external VPK texture pixels. A simulation cache without that cook's 421 prop hulls correctly failed identity validation. The parser tests include 1,024 binary mutations and semantic failures with the digest recomputed. See the [parity matrix](DESIGN.md#visual-parity-matrix) for feature coverage.

At P2 and again on `9054f59`, raw vs. cooked PNG pairs were **byte-identical within each adapter**. This implies zero changed pixels for each pair. The two resolutions are distinct and no cross-adapter equality is claimed. Final PNG SHA-256 prefixes follow.

| Map and source | Lavapipe 960 × 540 | RTX 1280 × 720 |
| --- | --- | --- |
| Santorini (0811edd6) installed | `7613363c5dc77eae` | `ec8a6293f503e373` |
| Santorini (0811edd6) free | `4ba866cc77d86e3c` | `8f22db25982291d8` |
| bhop_lego2 installed | `cde758c00204dac8` | `8470e6d4faa18653` |
| bhop_lego2 free | `ea1cd9a427c628bc` | `7ac8e3b47fabced9` |

`bhop_lego2` covered 20 displacements, three moving brushes, 623 sky faces and fog. Additional P2 game-free checks on `surf_ace` and `surf_me` matched exactly, including two water materials on the latter. No checkerboard was visible. The tests have no independent commercial renderer ground truth.

```bash
python3 tools/bench/visual.py "$CSS" "$MAPS" --size 960x540
VK_ICD_FILENAMES="$NVIDIA" python3 tools/bench/visual.py "$CSS" "$MAPS" --size 1280x720
for m in surf_ace surf_me; do
  hull=()
  if test -f "props/$m.cvp"; then hull=(--props "props/$m.cvp"); fi
  "$LAB" cook-vis "$MAPS/$m.bsp" "$OUT/$m.cvmap-vis" --no-game --check-repeat "${hull[@]}"
  "$CLIENT" --no-config --no-game --size 960x540 "${hull[@]}" --render "$OUT/$m-raw.png" "$MAPS/$m.bsp"
  "$CLIENT" --no-config --no-game --size 960x540 "${hull[@]}" --render "$OUT/$m-vis.png" --vis "$OUT/$m.cvmap-vis" "$MAPS/$m.bsp"
  cmp "$OUT/$m-raw.png" "$OUT/$m-vis.png"
done
```

### Six fixed Lavapipe captures

All six final PNGs in `artifacts/wave1/renders` were opened and visually inspected. All are 1920 × 1080 RGBA. A separate read of every alpha channel gave minimum and maximum 255 in every image. **Zero validation errors** in all six. Draw counts include the HUD. The first pair used the same camera. The two views of the HUD editor and Hub use controlled chat, party and directory fixtures. The multiplayer tests exercise real packets separately.

| File | Scene and inspection | Draws | SHA-256 prefix |
| --- | --- | ---: | --- |
| 01-textured.png | `Santorini (0811edd6)`, visible palms, windmill, ramp, bells and water. 686 model placements and 53 texture layers. | 13 | `4bce597c892451b8` |
| 02-cc0.png | Same view, zero indexed assets and zero texture layers, 6,050 hull proxies. Lit stairs and contrasting ramp edges. Missing decorative tower leaves suspended windmill blades. | 4 | `760873832b41b975` |
| 03-replay.png | `bhop_lego2` stored CIN at tick 21,519 of 59,686. ½×, 282 u/s, Space active, trainer 0%. Keys and scrubber are separate. | 9 | `09144d1a9d528ea5` |
| 04-studio.png | `bhop_lego2`, movement at 105%, handles and chat tabs, Latin and Cyrillic. Stock and edited bounds checked for overlap. | 7 | `25a574a33cf68fa7` |
| 05-hub.png | `surf_me`, Featured, Overtime and Rally, party actions and active Hub recommendation. All three rows clear the footer. | 15 | `f90eab075827c9f5` |
| 06-race.png | `surf_me`, 32 entrants. Translucent moving bodies, bright rims, podium tints and nearer fading against a visible course. | 15 | `7a7bbdf5c6804d23` |

```bash
m=$SURF_FIXTURE
mkdir -p "$OUT/textured"
"$LAB" cook-sim "$MAPS/$m.bsp" "$OUT/$m.cvmap-sim" --props "props/$m.cvp"
"$LAB" cook-vis "$MAPS/$m.bsp" "$OUT/textured/$m.cvmap-vis" --props "props/$m.cvp" --game "$CSS" --check-repeat
"$LAB" cook-vis "$MAPS/$m.bsp" "$OUT/$m.cvmap-vis" --props "props/$m.cvp" --no-game --check-repeat
"$CLIENT" --no-config --no-cfg --sim "$OUT/$m.cvmap-sim" --vis "$OUT/textured/$m.cvmap-vis" \
  --game "$CSS" "$MAPS/$m.bsp" --render "$OUT/01-textured.png" --size 1920x1080 --camera "-11168 -10656 1104 10 180"
"$CLIENT" --no-config --no-cfg --sim "$OUT/$m.cvmap-sim" --vis "$OUT/$m.cvmap-vis" \
  --no-game --render "$OUT/02-cc0.png" --size 1920x1080 --camera "-11168 -10656 1104 10 180"
cargo test --release -p carve-client --lib four_hud_frames -- --ignored --nocapture
# The RTX ghost workload writes the same name. Run the fixed Lavapipe set last.
mkdir -p "$OUT/playback"
cp -r "$DRIVE"/bhop_lego2.sqlite* "$OUT/playback/"
CARVE_DRIVE_DB="$OUT/playback/bhop_lego2.sqlite" cargo test --release --locked -p carve-client \
  --lib --features sdk-fixtures wave1_ -- --ignored --nocapture --test-threads=1
```

## W1-M24 · Release measurements

### W1-B01 · Cooked textured startup

RTX 2060 SUPER, 1920 × 1080 offscreen Vulkan, `surf_4am` at 66⅔ Hz, single local player, a shared SQLite path within each three-process series. The timer begins before GPU initialization and decoding, after option parsing. The first controllable frame is the first completed playable draw. “Textured” requires a submitted surface in the visible set with its material ready. Frustum and PVS inclusion do not test per-pixel occlusion. “All” includes the wait for all 138 layers. Streaming timings include drawing and the per-frame GPU drain. A repeated process can reuse system and driver caches. No system cache was flushed. Launch one is a first launch in the series, with no claim of cold disk or shader cache.

| Final launch | Controllable ms | Textured ms | All ms | Streaming draws | Worst streaming ms | Exit VmHWM KiB | Settled FPS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 383.787 | 384.907 | 3,574.211 | 6,534 | 1.618 | 177,172 | 2,300.47 |
| 2 | 139.725 | 139.725 | 3,208.675 | 6,448 | 1.892 | 178,976 | 2,350.10 |
| 3 | 136.426 | 136.426 | 3,194.104 | 6,556 | 1.458 | 178,636 | 2,322.28 |

The 500 ms hard limit held on all launches. **MEASURED_MISS** for first texture under 250 ms on launch one. The median was 139.725 ms. `VmHWM` max 174.78 MiB met both the 256 MiB and 200 MiB limits. This is process high-water RSS. Device resources are separate. The renderer reported 78,576,872 image bytes and 20,243,340 geometry bytes. All three drew 292,413 triangles with 16 draws including HUD, zero surface errors and zero validation errors.

| Series | Textured ms by process | Exit VmHWM KiB by process | Change |
| --- | --- | --- | --- |
| Baseline | 438.570 / 208.475 / 195.366 | 227348 / 205744 / 205052 | The original metric accepted any resident layer. It is less strict than the next three series. |
| Pass 1 | 347.691 / 199.175 / 209.669 | 203428 / 205532 / 203036 | Index only referenced archive paths (40,131 → 2,364 entries), release upload staging earlier and require a submitted texture. |
| Pass 2 | 373.904 / 128.545 / 135.584 | 206128 / 178812 / 178844 | Overlap local decode with GPU setup. Bound warmup to the same two submissions as settled timing. |
| Final | 384.907 / 139.725 / 136.426 | 177172 / 178976 / 178636 | No further optimization. |

```bash
m=surf_4am
mkdir -p "$OUT/textured" "$OUT/b01"
"$LAB" import-props "$MAPS/$m.bsp" "$OUT/$m.cvp" "$CSS"
"$LAB" cook-sim "$MAPS/$m.bsp" "$OUT/textured/$m.cvmap-sim" --props "$OUT/$m.cvp"
"$LAB" cook-vis "$MAPS/$m.bsp" "$OUT/textured/$m.cvmap-vis" --game "$CSS" --check-repeat
for i in 1 2 3; do
  VK_ICD_FILENAMES="$NVIDIA" "$CLIENT" --no-config --game "$CSS" --no-cfg --db "$OUT/b01/b01.sqlite" \
    --sim "$OUT/textured/$m.cvmap-sim" --vis "$OUT/textured/$m.cvmap-vis" "$MAPS/$m.bsp" \
    --size 1920x1080 --benchmark 360 >"$OUT/b01/$i.log" 2>&1
done
```

### W1-B02 · Single-world tick, outgoing payload and memory

```bash
python3 tools/bench/server.py "$MAPS" --out "$OUT/hub" --suite hub --repeats 3 --ticks 12000
```

This is the SQLite WAL single-world measurement from `carve-server/examples/measure.rs`. For each cell start three fresh processes. After 1,000 warmup ticks, time 12,000 ticks with every runner active. Generate pilot commands and client packets before timing. Include inbound decoding and queueing, world and plugin steps, delta snapshot production, and shared or interest-selected pose packets at the normal roster period. Exclude kernel socket operations from these rows. The Hub soak below measures sockets. Payload Mbps uses actual encoded outbound bytes divided by simulated seconds, excluding UDP/IP headers.

- **wire** is the original 32-player comparison with codecs, restarts and the shared roster. It includes mode, practice, zones, replays, mapvote, admin, anticheat, StrafeTrainer and bhop SSJ. Baseline hard target <50 µs p99. All six repetitions met it.
- **hub** adds the per-session MAC, reliable state acknowledgments, a 65,536 B/s recipient budget, generation-tagged interest above 32, and registered race, knockout and WR pace. The grids stay idle for this cell. The lifecycle soak and allocation test run active grids. Alongside `!r`, stagger `!wr`, `!top`, `!pr`, `!mapsleft`, `!style`, `!strafetrainer on`, `!rank`, `!mapinfo`, `!save` and bhop `!ssj all`. At 500p that adds 45,036 surf and 29,950 bhop command lines per process. Both expanded 32p p99s exceeded 50 µs. No B02 performance passes.

Nearest-rank p50, p95 and p99 in µs are medians of the three per-process statistics. Worst p99 is the slowest process's p99. Memory is median end RSS / maximum VmHWM in KiB, including benchmark clients' crypto state, server inboxes, sample buffers, histories and pilots. Moving means speed above 32 u/s. The last column sums dropped / produced review signals across the three processes including warmup.

| Map | Players | Mode | p50 | p95 | p99 | Worst p99 | Mbps | RSS / HWM KiB | Moving % | Flags dropped / produced |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `surf_me` | 32 | wire | 27.843 | 31.892 | 36.416 | 36.465 | 5.80620 | 15792 / 16024 | 97.37 | 3,296 / 3,477 |
| `surf_me` | 32 | hub | 37.886 | 52.850 | 57.880 | 59.779 | 6.56035 | 18456 / 18560 | 97.37 | 3,240 / 3,477 |
| `surf_me` | 64 | hub | 77.060 | 196.740 | 210.042 | 210.624 | 13.12039 | 24616 / 24640 | 97.39 | 6,750 / 7,137 |
| `surf_me` | 150 | hub | 188.896 | 447.782 | 466.824 | 469.947 | 30.75035 | 41020 / 41100 | 97.46 | 15,834 / 16,959 |
| `surf_me` | 500 | hub | 728.444 | 1562.130 | 1629.527 | 1660.484 | 102.49568 | 107648 / 107776 | 97.42 | 53,175 / 57,180 |
| `bhop_lego2` | 32 | wire | 23.747 | 26.000 | 27.729 | 31.118 | 6.50771 | 14840 / 14852 | 97.27 | 2,952 / 3,159 |
| `bhop_lego2` | 32 | hub | 33.751 | 48.276 | 50.302 | 52.549 | 7.58294 | 16704 / 16844 | 97.27 | 2,869 / 3,159 |
| `bhop_lego2` | 64 | hub | 66.881 | 152.280 | 155.901 | 160.179 | 15.16391 | 21716 / 21772 | 97.22 | 5,932 / 6,390 |
| `bhop_lego2` | 150 | hub | 163.096 | 362.593 | 375.003 | 378.063 | 35.53415 | 35052 / 35076 | 97.17 | 14,344 / 15,243 |
| `bhop_lego2` | 500 | hub | 614.819 | 1293.234 | 1324.144 | 1330.766 | 118.42148 | 88960 / 89000 | 97.17 | 48,783 / 51,726 |

All 30 rows reported zero input gaps, simulation errors, I/O overflows, held poses and avatar sheds. The accelerated run lost **157,175 of 167,907** optional telemetry submissions. The dropped counter covers an unavailable evidence slice or failed evidence enqueue. There is no lossless telemetry claim. This stress loop runs much faster than real time. The 500p end-of-run capture buffers alone occupied 33,184,170 bytes on surf and 30,332,041 bytes on bhop.

The initial 500p admission failed at the 256-entry storage queue. Raising the bounded capacity to 1,024 and adding a 512-player registration, synchronized finish and rank-count regression repaired correctness. The first complete series after repair had 32p baseline p99 37.369 / 28.173 µs and expanded p99 58.166 / 50.498 µs. The final rows above include the new memory cost. Raw baseline failure, repaired series and final data live in `p8/b02-baseline`, `p8/b02-repaired` and `p8/b02-final`.

### W1-B03 · Instanced race ghosts

RTX 2060 SUPER, 1920 × 1080 offscreen Vulkan, `surf_me` textured at 66⅔ Hz, 32 local entrants. Every measured draw asserted 31 moving ghosts in **one instanced draw**, 15 total draws in the captured frame. Zero validation errors. 48 warmup draws, two submissions in flight, then 360 measured frames in **0.182403 s**, **1,973.65 FPS**, CPU submission interval p50 0.438 ms and p99 1.151 ms. The total includes final GPU drain and 66 ticks for each of 32 players. The 360 Hz simulation presentation clock is synthetic. Readback and PNG encoding occur outside timing.

```bash
VK_ICD_FILENAMES="$NVIDIA" CARVE_GHOST_BENCH=1 cargo test --release --locked -p carve-client \
  --lib wave1_ghosts -- --ignored --nocapture
cp artifacts/wave1/renders/06-race.png "$OUT/rtx-race.png"
```

### W1-B04 and W1-M08 · WAV and steady tick allocations

Release client, synthetic material and movement cues at 100 Hz, 300 ticks, 48,000 Hz stereo PCM16. A 3 s WAV was 576,044 bytes. Across 31 renders, median **6.406882 ms**, p95 **6.999773 ms**, maximum **11.616934 ms** excluding file I/O. P3 median was 6.416152 ms. The output is `artifacts/wave1/audio/cues.wav`. The sample-exact replay test exercises rollback and event identity. A mounted synthetic archive drove map music. The device test reopens a null backend. Physical output latency and real device switching remain unmeasured.

The separate server allocation test used the synthetic timed bhop fixture at 100 Hz and in-memory SQLite. 16 Race and 16 Knockout entrants with SSJ, StrafeTrainer, anticheat and WR pace active for 32 measured ticks yielded **zero allocation calls, zero bytes** on the foreground thread. This covers the steady runner loop only. Registration, record storage, networking buffers and renderer setup have separate costs.

```bash
cargo test --locked --release -p carve-client --lib --features audio audio:: -- --include-ignored --nocapture --test-threads=1
cargo test --release -p carve-server --test events -- --nocapture
```

## W1-M12–M19 and W1-M22 · Hub and live services

```bash
cargo test --release -p carve-server --lib hub:: -- --nocapture
cargo test --release -p carve-server --test interest -- --nocapture
cargo test --release -p carve-server --test chat -- --nocapture
cargo test --release -p carve-server --features webhooks --lib outbound
cargo test --release -p carve-server --lib signed_32_full -- --ignored --nocapture
cargo test --locked --release -p carve-server --lib hub_population_soak -- --ignored --nocapture
tools/bench/pg-cluster.sh cargo test --release -p carve-db --features postgres --lib hub:: -- --include-ignored --nocapture
tools/bench/pg-cluster.sh cargo test --release -p carve-db --features postgres --test postgres -- --ignored --nocapture
tools/bench/pg-cluster.sh cargo test --release -p carve-server --features postgres --test cluster -- --ignored --nocapture
cargo build --locked --release --workspace
```

The Hub filter passed 17 tests, with its two long tests run separately. Coverage includes simultaneous Rallies and a 61→14 population drop, AFK and run protection, 120 s draining grace, occupied Overtime promotion, world cap, fail/abort rollback, signed resume and rolling restart, ban during transfer, live main and bonus edits, Featured-only voting, panic isolation, version rejection, party follow, unauthorized chat masks and group reconnect. The authenticated preloaded synthetic rejoin took 0.432 ms on 100 Hz loopback. The eight event tests also exercised 200 participants, 199 DNFs in one tick, a freeze crossing tick wrap, no-slot spectators and the independent 512-registered-runner finish test. The webhook test used only a local fixture.

### Full UDP measurement and lifecycle soak

One real loopback socket per remote client against the Hub on synthetic, flat, timed bhop worlds at 100 Hz. The harness advances the Hub clock by 10 ms a frame independent of the host clock. It sums server poll time every 32 sends and the full Hub step, excluding client work. Each population spends the first 200 frames together, then 1,200 moving ticks measured in a single world, then 3,600 frames exercising multiple worlds. The 12 s bandwidth interval is simulated time. These costs include kernel datagrams and differ from the codec-only baseline. Peak RSS for the single-world server workload is reported in W1-B02. The socket harness also contains hundreds of clients in the same process.

| Players | Coincident probes | Poll + step p50 / p95 / p99 µs | Outgoing Mbps | Snapshots in 1,200 ticks |
| ---: | ---: | ---: | ---: | ---: |
| 32 | 992 | 65.754 / 112.225 / 129.030 | 6.2272 | 38,400 |
| 64 | 1,984 | 145.306 / 310.834 / 328.136 | 12.4545 | 76,800 |
| 150 | 4,650 | 319.434 / 690.031 / 714.418 | 29.1867 | 180,000 |
| 500 | 15,500 | 1,493.034 / 2,889.117 / 2,982.330 | 97.3195 | 600,000 |

Each 5,000-frame run completed three persisted rotations, a Rally, four transfers, two signed resumes and 699 overlapping event ticks. A timed runner remained in Overtime and an observer watched across worlds. All four runs had **zero** invalid packets, send failures, input gaps, late resets, plugin errors or I/O overflows. Under the first transfer fixture five stale Leave messages reached retired routes. Conditioning old-socket retirement on authenticated succession fixed that error before this run.

| Players | Race + Knockout | Overtime ticks | Cross-world view ticks | Max reconnect ms | Max probes anywhere | Optional avatar sheds |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 32 | 14 + 14 | 2,918 | 3,173 | 0.546 | 992 | 2 |
| 64 | 30 + 30 | 3,072 | 3,305 | 0.541 | 4,595 | 1 |
| 150 | 73 + 73 | 3,084 | 3,316 | 0.582 | 6,956 | 3 |
| 500 | 200 + 200 | 3,099 | 3,318 | 0.600 | 22,964 | 6 |

The separate `signed_32_full` test completed a 32-person Race and Knockout seeding through round 9 on `bhop_alpha` at 100 Hz. It ended with one winner and 31 spectators. Over 15,658 frames the server emitted 501,024 snapshots and encoded 12,048 watched feeds for 266,846 recipients. Six optional avatar sends were shed, with zero input gaps, invalid packets, send failures, late resets, plugin errors and I/O overflows.

### Durable coordination

SQLite and PostgreSQL passed the two-Hub outbox and presence tests. PostgreSQL 18.7 also passed storage rollback and report evidence tests. On the synthetic 100 Hz `bhop_pair` fixture, two server processes shared the store, preserved account 71's tied 1,363,528,603 ns result, stored CIN and CGH, played the ghost on the other server, propagated a live ban, rejected a new slot and applied the unban. After listener interruption, cursor 16 advanced to 18 in 266.4 ms. This separate fixture recorded 117 and 80 gap fills. All three PostgreSQL clusters reported `server stopped`.

## W1-M23 · Native and clean-profile checks

```bash
python3 tools/bench/window.py "$MAPS"
python3 tools/bench/handoff.py "$MAPS"
```

These were private GNOME Wayland sessions, 1600 × 900 virtual output at 120 Hz, Lavapipe, 960 × 540 FIFO client. The input check used `bhop_lego2` at 100 Hz and the installed `bhop.cfg`. It observed Wayland pointer lock, 300 / 100 relative counts, yaw 171.75°, pitch 2.75°, movement and a successful F5 save. 146 frames over 3.326 s between presentation requests, 205 ticks, zero stalls, I/O overflows or validation errors. The test quits through the menu. A separate imported-profile check kept F7 bound to `!mapsleft` and used Ctrl+F7, wheel and Enter to persist 105% on just the bhop map widget. Surf settings and binds were unchanged.

The handoff fixture starts with a pinned cache for `bhop_lego2`, then requests `surf_me` and `bhop_lego2`. With a 2 s countdown it measured background readiness in 109.8 / 73.1 ms, then **5.7 / 15.0 ms from Commit** for the preloaded changes. Both were below 200 ms. The host received both Applied acknowledgements. In 360 frames, with a 40 FPS cap, the client requested presentation at 30.40 FPS. Server totals were 1,107 snapshots and 1,070 deltas, with zero gaps, send errors, invalid packets, late resets, plugin errors or I/O overflows.

[Playtest commands](STATUS.md) use the ordinary release build. A fresh copy of the profile loaded a 154-name lobby, `surf_me` and `bhop_lego2` using just the paired files, and those same maps plus `Santorini (0811edd6)` installed. The two free loads indexed zero archive entries. All five fullscreen launch probes reached timed gameplay with a requested 360 FPS cap. The separate two-window check on `surf_me` used Rider with installed assets and Sky with procedural rendering. Both saw two entries for Race and then Knockout. It exercised grid formation, leaving full completion to the 32-client test. The native run recorded 831 snapshots, 803 deltas, seven gap fills, zero send errors and zero invalid packets. The untracked logs are `p8/final/{wayland-input,hud-input,handoff,playtest,fullscreen,two}.log` under the evidence root.

**UNTESTABLE_IN_LAB** for subjective 360 Hz pacing and physical mouse lock. Windows, ARM, macOS and real device hot-swap remain outside the observed native runs.

---

# Historical Carve v0.2 measurements · 16 December 2026

**Release code** `c5e46dd29ba37459ca6b07fe470f97ef73011510` on `v0.2`. The following commit updates documentation only. [Status and launch](STATUS.md) · [Acceptance matrix](TARGETS.md) · [Design](DESIGN.md)

## Environment and sample boundaries

Release measurements use an i5-13600K, 20 logical CPUs with normal Linux scheduling, 30 GiB RAM, Ubuntu 26.04.1 x86-64, Linux 7.0.0-48-generic, glibc 2.43, Rust and Cargo 1.100.1, GCC 15.2 and mold 2.40.4. The v0.2 final release profile includes ThinLTO. SQLite is bundled and file-backed with WAL. PostgreSQL 18.7 used separate user-owned, socket-only clusters. GPU tests used the RTX 2060 SUPER 8 GiB with driver 595.112.07 or Mesa 26.2.4 Lavapipe. All times are elapsed wall time unless stated. A 15 ms tick is 66⅔ Hz, 10 ms is 100 Hz and 7.8125 ms is 128 Hz. All `surf_*` results below use 15 ms and all `bhop_*` results use 10 ms unless a table explicitly lists other rates.

Raw evidence is local and ignored. `artifacts/v02/p7/final` contains gate logs, captures, CSV files and individual repetition data. See also `artifacts/v02/p7/ten-0N5iju` for the four real-time capture processes, `artifacts/v02/p1/import.txt` for every import decision and `artifacts/v02/p5/renders` for the P7 redraws. Generated clips, credentials, map data, downloads and binaries stay outside Git. The commands below assume Bash from the checkout, the staged SDK, three demos, pinned zone archives and local props. Use a fresh output directory for each reproduction. The two permitted whole-catalog passes have already run. The matching commands below are retained for reproducibility.

```bash
cd "$(git rev-parse --show-toplevel)"
export CSS='/path/to/Counter-Strike Source'
export MAPS="$CSS/cstrike/download/maps" SDK="$PWD/scratch/ref_sdk"
export SURF_FIXTURE="$(python3 tools/bench/fixture.py "$MAPS")"
export TMPDIR="$PWD/scratch/tmp" CARGO_HOME="$PWD/scratch/cargo" CARGO_TARGET_DIR="$PWD/target"
export XDG_CACHE_HOME="$PWD/scratch/xdg" RUSTFLAGS="-C link-arg=-fuse-ld=mold"
export __GL_SHADER_DISK_CACHE_PATH="$XDG_CACHE_HOME" MESA_SHADER_CACHE_DIR="$XDG_CACHE_HOME"
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json
export PYTHONDONTWRITEBYTECODE=1 GIT_NO_LAZY_FETCH=1
mkdir -p "$TMPDIR" "$CARGO_HOME" "$XDG_CACHE_HOME" artifacts/v02
out=$(mktemp -d "$PWD/artifacts/v02/repro-XXXXXXXX")
lab=target/release/carve-lab
```

### P0 baseline

The `9d608cf` baseline measured 32-player codec p99 at 34.280 µs on `surf_me` and 26.417 µs on `bhop_lego2`. Worst repetitions were 35.340 and 26.462 µs, steady RSS 9,864 and 9,292 KiB. Raw and cached BSP load for `surf_4am` took 101.737 and 12.916 ms. The same `server.py` synthetic input workload is retained in B02. The P0 offscreen textured `surf_me` check used 1,920 × 1,080 and 15 draws. Lavapipe ran 60 frames at 24.53 FPS (165.483 ms ready), NVIDIA 3,600 frames at 1,871.07 FPS (203.358 ms ready). These are bootstrap observations, with different run lengths. P7 measured HUD correctness. Live 360 Hz scanout and relative mouse feel remain `UNTESTABLE_IN_LAB`.

```bash
target/release/carve-client --no-config --no-cfg --game "$CSS" "$MAPS/surf_me.bsp" --size 1920x1080 --drive --textured --benchmark 60
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/nvidia_icd.json target/release/carve-client --no-config --no-cfg --game "$CSS" "$MAPS/surf_me.bsp" --size 1920x1080 --drive --textured --benchmark 3600
tools/bench/pg-cluster.sh psql -XAtc "select current_database()"
```

## M21 · Build and dependency gates

```bash
cargo fmt --check
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --all-targets --features carve-server/postgres -- -D warnings
cargo test --workspace
cargo test --workspace --features carve-db/postgres
cargo test --workspace --features carve-server/postgres
cargo build --release --workspace
cargo tree --locked --workspace -e normal,build,dev --prefix none >"$out/default"
cargo tree --locked --workspace --all-features -e normal,build,dev --prefix none >"$out/full"
cargo tree --locked -p carve-server -e normal,build --prefix none >"$out/server"
cargo tree --locked -p carve-server --features postgres -e normal,build --prefix none >"$out/pg-server"
cargo tree --locked -p carve-bsp -p carve-sim -p carve-net -p carve-db -p carve-plugins -p carve-ext-abi -p carve-extensions -e normal,build --prefix none >"$out/core"
cargo tree --locked --workspace --all-features -e features -i zstd-sys >"$out/zstd"
cargo tree --locked --workspace --all-features -e features -i ring >"$out/ring"
cargo metadata --offline --locked --all-features --format-version 1 --filter-platform x86_64-unknown-linux-gnu >"$out/metadata.json"
! grep -Eh '^(libpq-sys|pq-sys|openssl-sys|alsa-sys|aws-lc-sys) ' "$out/full"
! grep -Eh '^(wgpu|winit|wgpu-core|wgpu-hal|wayland-client|x11-dl) ' "$out"/{core,server,pg-server}
! grep -Eh '^(tokio|tokio-postgres|postgres) ' "$out"/{core,server,default}
! grep 'zstd-sys feature "pkg-config"' "$out/zstd"
grep 'rustls feature "ring"' "$out/ring"
! rg -n '\bunsafe\b' crates -t rust
```

Formatting, strict Clippy on both feature sets and release build passed. Each workspace invocation passed **208 tests**, zero failures. Default, DB-feature and server-feature runs skipped 3, 4 and 5 environment tests respectively. All **five distinct** cases passed separately in release with real inputs below. Test and lint runs used the standard Cargo test and dev profiles unless `--release` is shown.

The dependency graphs contained 190 unique package names by default, 223 with all features, 67 in the default server, 61 in core and 109 in the PostgreSQL server. No prohibited sys crate in any graph or the lockfile. No GPU/window library in core or either server. No Tokio anywhere in the default workspace. Only the PostgreSQL graph adds it, with database work on `carve-storage`. Bundled zstd, rustls with ring, and bundled SQLite were selected. The default ureq TLS provider failed the P0 dependency probe, so the manifest explicitly uses `rustls-no-provider` plus ring. All 11 crates inherit Rust 2024, MSRV 1.89 and `unsafe_code = "forbid"`. Zero unsafe tokens in 202 first-party Rust files. No Linux dependency declared an MSRV above 1.89. Only Rust 1.100.1 was exercised here.

## M01 · Deterministic reference and human recordings

```bash
python3 tools/oracle/build.py
cargo run --release -p carve-sim --example oracle -- 90000
cargo run --release -p carve-sim --features sdk-fixtures --example oracle -- 90000
cargo build --release -p carve-lab
"$lab" demo-info scratch/ref_demos/*.dem
CARVE_TRACE_DEMO=1 "$lab" demo-verify "$MAPS" scratch/ref_demos/*.dem
```

The portable C++ process matched **2,040,000 / 2,040,000** commands exactly. The separate x86-64 Intel SDK fixture also matched **2,040,000 / 2,040,000**. Each suite used the same seed `0x65b4f419b137da61`, 204 cells of 10,000, two contact rules and all three tick intervals. There were 1,080,000 shared and 960,000 CS:S-body cases. Maximum compared position, velocity and eye component errors were zero. Three portable 4,096-command golden digests passed.

The independent process uses staged SDK game movement and the earlier Momentum duck overrides. For the portable comparison the normalization shim uses single-precision square root, reciprocal, epsilon and multiplication in Rust's order. C++ computes trig in double from the f32 radian argument with the C++ standard library. Rust uses libm. The Intel build retains the original SSE calculation. The shared and CS:S test scenes, controls and thresholds are unchanged. The shared slide response differs from the live response in 68,284 of 540,000 CSS comparisons when deliberately substituted. Another 420,000 cases use the measured axial wall response in the C++ adapter. The live clips independently constrain this approximation. These comparisons do not establish parity with every behavior of the commercial DLL.

The surf signon contains `sv_enablebunnyhopping=1`. Neither bhop signon supplies it. These replays therefore use uncapped physics. The restricted surf preset separately follows the 1.2 factor in Momentum `a299840b`. The first bhop recording is `bhop_strvfe02` and the second is `bhop_eazy_v2`. The recordings supplied 7,316 / 10,346 / 1,450 commands, 7,312 / 10,345 / 1,449 packets and 7,312 / 10,345 / 1,447 states. There were zero missing commands. One-step checks use observed endpoints. Closed rollouts span 134 or 200 ticks. Quantiles are p50 / p95 / p99 / maximum in units and units/s.

| Map | Window | n | Position | Velocity |
| --- | --- | ---: | --- | --- |
| surf_quirky | open-one all | 7300 | 0.000000 / 0.000004 / 0.001315 / 39504.800781 | 0.000000 / 0.000017 / 0.000122 / 1458.963135 |
| surf_quirky | open-one continuous | 7275 | 0.000000 / 0.000004 / 0.001245 / 9.239790 | 0.000000 / 0.000015 / 0.000122 / 615.983337 |
| surf_quirky | closed all | 7167 | 0.001016 / 12739.401367 / 17557.875000 / 39504.968750 | 0.000041 / 258.890839 / 862.112427 / 3771.405518 |
| surf_quirky | closed continuous | 5139 | 0.000061 / 0.003999 / 1.387320 / 2.514775 | 0.000008 / 0.000586 / 0.399250 / 8.111524 |
| bhop_strvfe02 | open-one all | 1521 | 0.000000 / 0.000000 / 0.000031 / 0.000994 | 0.000000 / 0.000015 / 0.000061 / 0.000139 |
| bhop_strvfe02 | open-one continuous | 1520 | 0.000000 / 0.000000 / 0.000031 / 0.000994 | 0.000000 / 0.000015 / 0.000061 / 0.000139 |
| bhop_strvfe02 | closed all | 3256 | 0.000031 / 0.700933 / 33.584270 / 35.814354 | 0.000043 / 0.000691 / 12.241803 / 42.809772 |
| bhop_strvfe02 | closed continuous | 2795 | 0.000015 / 0.000977 / 0.000986 / 0.200522 | 0.000061 / 0.000424 / 0.000563 / 0.000780 |
| bhop_eazy_v2 | open-one all | 1148 | 0.000000 / 0.000008 / 0.000008 / 0.000008 | 0.000000 / 0.000002 / 0.000015 / 0.000043 |
| bhop_eazy_v2 | open-one continuous | 1145 | 0.000000 / 0.000008 / 0.000008 / 0.000008 | 0.000000 / 0.000002 / 0.000015 / 0.000043 |
| bhop_eazy_v2 | closed all | 980 | 0.000011 / 9.659247 / 9.659247 / 9.659247 | 0.000000 / 8.082394 / 12.049473 / 45.424244 |
| bhop_eazy_v2 | closed continuous | 447 | 0.000004 / 0.000017 / 0.000026 / 0.000038 | 0.000000 / 0.000016 / 0.000031 / 0.000031 |

**All ten continuous gates passed.** The 9,940 one-command and 8,381 closed comparisons stayed within the original p99 limits of 0.125 units / 2 units/s open and 4 / 10 closed. Vertical view-offset p99 was 0.001163 on surf, 0.001408 on its 1,013 low-standing observations and 0.000061 on both bhop clips, under 0.02. The surf continuous one-step maximum of 9.239790 units and 615.983337 units/s remains an outlier. Including resets and plugin teleports gives very large errors. The logs report 25 / 7 / 3 discontinuities, seven inferred surf exit events, 140 / 2,599 / 247 absent endpoints, 4 / 4,333 / 78 repeated observations and 0 / 157 / 142 inactive observations. The live clips are also calibration material.

## M02–M04 and M13 · Courses, spawns and imports

The only baseline catalog traversal was the bulk validation at P1. The revision is also the suffix of each staged directory under `scratch/ref_zones`. The archive SHA-256 and per-JSON SHA-256 in the report identify the exact inputs.

| Source | Revision | Archive SHA-256 |
| --- | --- | --- |
| wrldspawn/surf-zones | `51025635e19b833c00bb69c88559cea087434e0d` | `08e87e1adf762189cdca87eaec92bd3656ba4b064c810fe0494260a1772ae18c` |
| srcwr/zones-cstrike | `8bb4dfcfab35a14edd33aa53b047273b3fd27a00` | `ab274942bb07cac0ed44e424e8d48e73e2cf27351c01ffd05cb7b394ea4edd86` |

| Source | Accepted | Rejected | Ambiguous | Unsupported | Missing |
| --- | ---: | ---: | ---: | ---: | ---: |
| wrldspawn | 15 | 0 | 1 | 14 | 124 |
| srcwr | 42 | 1 | 1 | 2 | 108 |
| Across 154 local maps | 57 | 1 | 2 | 16 | 78 |

Both sources together matched 76 maps. No BSP failed and 99 rows were unsupported. `surf_kz_mix_journeys` supplied empty JSON. `bhop_om_final` had an incomplete main and `surf_demise` a duplicate zone. No rejected map was repaired. These figures describe imports, independent of the existing local course catalog. The importer accepts CSV, native zones and the two JSON schemas. It checks bounds, validates support for spawn poses with available CVPs and protects complete main courses.

```bash
(cd scratch/ref_zones && sha256sum -c SHA256SUMS)
# Historical baseline command, one pass only
"$lab" import-zones-bulk "$MAPS" scratch/ref_zones "$out/import.sqlite" >"$out/import.txt"
CARVE_PROPS="$PWD/props" cargo test --release -p carve-lab --lib real_restarts -- --ignored --nocapture
```

`surf_ace` imported 19 volumes, 0 omitted, two complete tracks and seven named AutoBhop pads. Its main retained the authored start at (-1632, -128, 3392). The bonus has a supported approach outside a start box. Pose injection on a1 through a7 passed held takeoff and grounded controls, including Scroll. The signed UDP relay dropped 132 datagrams, delivered 513 snapshots and observed zero unplanned corrections across pad, NoBhop and AntiPrespeed cases. Two live edits caused the expected invalidations. Additional tests cover old button state, duck, ground, ramp, overlapping policies and independent timer versus physical limits.

The authored control used tier two. `surf_boring` resolved a supported failure return at (-2862.89, 1462.54, 314) and `surf_aether` at (-9216, 8336, 14188). The synthetic lobby test disqualifies unsafe, bonus, later-stage, filtered, disabled and landmark candidates. These are bounded spawn checks. No new pilot or coordinate override was added.

## M05–M09 · Persistence and exact verification

The workspace tests cover v4 migration, signed accounts distinct from legacy names, content keys, immutable history, simultaneous ranks, invalidation rollback, `!delwr` / `!invalidate` restoration, lost payloads, concurrent blob publication and safe orphan GC. At P7, delaying each storage operation by 50 ms left the longest foreground call across 32 joins and 256 ticks at **100.417 µs**. Results remain pending until the worker commits. Teardown drains synchronously.

```bash
cargo test --release -p carve-server --test local latency_injected -- --nocapture
cargo test --release -p carve-server --test dedicated stored_local_and_lossy_udp -- --nocapture
```

The local and signed UDP tests each recorded 462 applied commands, two state anchors, 174 scored ticks and **1,731,091,123 ns**. The first stream was 438 B. With 13 authoritative gap fills it was 464 B. Both reproduced the exact score and splits. Corruption and truncation were rejected.

An additional portable `bhop_eazy_v2` test fed the same unaltered 18,534 input lines from `course_run` to a typed local session and through a signed loopback relay. The relay dropped 2,249 input and state datagrams, including two bursts, resulting in 15 genuine input gaps. `verify-run` passed all five stages and the main for each database, **12/12**. Both mains had 18,495 applied commands, 73 checkpoints, 18,351 scored ticks, four splits and **183,511,393,145 ns**. To recheck the retained results with the shipping binary use the following commands. The relay driver lives locally in `scratch/tick-probe/src/bin/verify-udp.rs`. The independent small loss fixture above ships with the test suite.

```bash
for db in artifacts/v02/p7/final/verify-FFc4Kw/{local,udp}.sqlite; do
  for run in {1..6}; do "$lab" verify-run "$MAPS/bhop_eazy_v2.bsp" "$db" "$run"; done
done
```

## M01, M09–M11 and M21 · Drives, cooking and final paired pass

Five original drives passed with the explicit x86-64 `sdk-fixtures` build, including first-person WR restart and both ghost cursors for every frame. Maximum interior axis error was 0.0078125 units. All **23** retained main and stage inputs verified exactly. For each main, `pair-sim` compared every step from raw BSP and cooked data under the recording profile and under portable arithmetic. The two comparisons each covered **102,381 commands**, with zero mismatches.

| Frozen drive | Applied commands | Finish ns | Frames per bot | Portal cuts | Additional shipping-default drive |
| --- | ---: | ---: | ---: | ---: | --- |
| bhop_eazy_v2 | 18,493 | 183,491,307,591 | 18,350 | 4 | Finished in 183,511,393,145 ns |
| bhop_lego2 | 59,817 | 596,854,649,850 | 59,687 | 0 | Leg 99 timeout at tick 8,022 |
| bhop_octagon | 7,207 | 70,641,988,296 | 7,065 | 0 | Leg 64 reset at tick 4,608 |
| surf_me | 11,149 | 164,676,644,774 | 10,980 | 4 | Portal divergence at tick 3,799 |
| Santorini (0811edd6) | 5,715 | 83,660,359,031 | 5,578 | 7 | Portal divergence at tick 560 |

**Interpretation.** Original pilot routes and assertions are frozen. The old timings depend on reciprocal estimates and an uncapped surf policy. Portable math already diverged on three pilots before adding the restricted surf cap. The current portable presets finish **one of five** when driven without adjustment. The five successful reference finishes belong to `intel_fixture_v01`, a separate non-shipping rules identity. Portable raw/cooked equality checks the two loaders against each other. It does not imply five portable finishes.

```bash
mkdir -p "$out/cooked" "$out/drives"
cargo build --release -p carve-lab --features sdk-fixtures --example course_run
cargo build --release -p carve-lab --features sdk-fixtures
for m in surf_4am surf_leet_xl_beta7z surf_whiteout surf_ace bhop_lego2 bhop_eazy_v2 bhop_octagon surf_me $SURF_FIXTURE; do
  (
    set -e
    set --
    if test -f "props/$m.cvp"; then set -- --props "props/$m.cvp"; fi
    "$lab" cook-sim "$MAPS/$m.bsp" "$out/cooked/$m.cvmap-sim" --check-repeat "$@"
  )
done
for m in bhop_eazy_v2 bhop_lego2 bhop_octagon surf_me $SURF_FIXTURE; do
  (
    set -e
    set --
    if test -f "props/$m.cvp"; then set -- "props/$m.cvp"; fi
    db="$out/drives/$m.sqlite"
    target/release/examples/course_run "$MAPS/$m.bsp" "$db" "$@"
    python3 - "$db" <<'PY' >"$db.ids"
import sqlite3, sys
with sqlite3.connect(sys.argv[1]) as db:
    for row in db.execute("select id,stage from runs where cin_sha256 is not null order by id"):
        print(*row)
PY
    while read -r id stage; do
      "$lab" verify-run "$MAPS/$m.bsp" "$db" "$id" "$@"
      if test "$stage" = 0; then
        "$lab" pair-sim "$out/cooked/$m.cvmap-sim" "$MAPS/$m.bsp" "$db" "$id" "$@"
      fi
    done <"$db.ids"
  )
done
cargo build --locked --release -p carve-lab
CARVE_COOKED="$out/cooked/surf_4am.cvmap-sim" cargo test --release -p carve-server --test local standalone_and_fallback -- --ignored --nocapture
# Historical final whole-catalog pass, already used
"$lab" sweep "$MAPS" >"$out/sweep.csv" 2>"$out/sweep.log"
```

All nine repeat cooks were byte-identical. Standalone loading and invalid-cache BSP fallback passed. The fallback fixture used the identical P4 `surf_4am` file. The workspace also checks malformed data, including mutations with recomputed hashes. For the extra portable pilot diagnostic, rebuild the example without `--features sdk-fixtures` and give each example a fresh database.

The **sole final sweep** passed **154/154**, including one v19, 153 v20, 45 compressed and 77 displacement maps. The 192 steps × 2 hulls × 154 maps yielded **59,136** matched raw/cooked steps. Zero server asset reads. The loader produced 2,719,072 collision triangles, 104,937 entities, 12,104 teleports, 1,466 blocks and 3,556 delayed actions. 15,590 of 15,632 spawn-hull checks were clear. One broken pak (`bhop_bihopfun2`), two malformed outputs (`surf_aura` and `surf_sequoia_fix`), 1,608 unsupported outputs, 158 unresolved, 18 missing destinations, 86 missing filters, 31 unlinked blocks and 31 unsupported triggers remain visible in `sweep.csv`. Parse and equivalence success does not imply complete map scripting.

## M12–M17 · Sessions, extensions and HUD

```bash
cargo test -p carve-net --test transport -- --nocapture
cargo test -p carve-net auth::tests
cargo test -p carve-server --test dedicated
cargo test -p carve-client --lib fastdl
cargo test -p carve-extensions
cargo test --release -p carve-client --lib four_hud_frames -- --ignored --nocapture
```

At each of 66⅔, 100 and 128 Hz the signed reliable fixture discarded 43 upstream and 88 downstream datagrams, rejected 50 duplicated packets and completed two full recoveries. It exercised replacement, tombstones, reverse selections and out-of-order fragments. At each rate the separate 1,400-tick UDP movement fixture lost 111 inputs and 169 snapshots, injected 109 duplicates, filled 14 gaps and made 11 corrections. All three converged exactly at tick 1,400. The live course activation and pad test is reported under M13.

The unconnected response stayed within 352 bytes. Pre-cookie invalid traffic produced zero public-key exchanges and zero admissions. Tests accepted a fresh certificate and rejected expiry, revocation, wrong audience, incorrect nonce, replay and packet tampering. Guest sessions have no ranked write authority. The loopback download test started with an empty map directory and Steam discovery disabled. Tampered SHA and rotation during download left no active stale level. Verified BSP and distributable simulation downloads, cache reuse, client/server collision equality and one successful join followed. The original directory stayed empty. This exercised an external HTTP fixture on loopback. A public HTTPS origin was not needed for this test.

The fixed 40-byte event and 112-byte effect loopback matched native SSJ and StrafeTrainer dispatch over 8,193 events, zero steady allocations. Both keyboard menus changed pages over the signed channel and rejected stale selection. Focus, repeat guards and per-mode TOML round trips passed.

P7 regenerated and visually inspected four 1,600 × 900 Lavapipe frames in `artifacts/v02/p5/renders/`. Every pixel was opaque, each frame used one HUD draw, and the total reported validation error count was zero. The records and F8 fixtures use synthetic entries and volumes on real camera views. The real pad activation test is separate.

| PNG | Map | Total draws | Visual check |
| --- | --- | ---: | --- |
| surf.png | surf_me | 15 | Default surf timer and speed, sync and jumps hidden |
| bhop.png | bhop_lego2 | 7 | Jump and sync counters, SSJ #1 at 218.0 u/s and StrafeTrainer at 85% |
| records.png | surf_me | 15 | Page 1 of 2, readable records and number-key actions |
| rules.png | surf_me | 16 | AutoBhop cyan, NoBhop red, AntiPrespeed orange |

An isolated setup imported 25 binds and three settings from `bhop.cfg`, ignored 31 unsupported binds and 46 other lines, reloaded the TOML and rendered the imported `surf_ace` course. Dedicated surf and bhop with the six selected modules reached UDP-ready on loopback. See `launch-Lg9gOF` in the final evidence directory. A second test in `roles-CAlbIm` used `allow_guest = false` and an issuer-backed ticket. Starting the client with only `--config`, `--connect` and `--render` joined and rendered `surf_ace` and `bhop_lego2`. The servers recorded 49 and 73 snapshots with zero gaps, invalid packets, plugin errors or I/O overflows. Desktop feel remains unmeasured.

## M18–M20 · PostgreSQL, moderation and telemetry

```bash
tools/bench/pg-cluster.sh cargo test --release -p carve-db --features postgres --test postgres -- --ignored --nocapture
tools/bench/pg-cluster.sh cargo test --release -p carve-server --features postgres --test cluster -- --ignored --nocapture
cargo test --release -p carve-server --test local log_only -- --nocapture
cargo test -p carve-server --test local signed_roles
cargo test -p carve-server --test dedicated network_bans
```

The PostgreSQL 18.7 storage fixture passed durable ties, ghosts, zones and rollback. The second test ran **two real dedicated processes** on an isolated synthetic course with the same cluster and blob directory. Both accepted 1,363,528,603 ns finishes and retained their inputs and ghosts. The first winner, ID 71, kept the tie. Cross-server ghost travel was 62.094 units. Live ban, pre-slot rejection and unban passed. After disconnecting the listener, the cursor recovered from 14 to 16 in **286.2 ms**. All test clusters were shut down by `pg_ctl`. No production service was installed.

The role and moderation tests cover all five roles, hierarchy, expiration, zone edits, tier provenance, timed and permanent sanctions, network scopes, mute, kick, reports and prior-PB restoration. The SQLite report fixture retained a 3,000-command window at 100 Hz, 560 bytes, with nine audit entries. Audit mutation was refused.

The log-only extension detected all three injected patterns at all three rates. Each rate yielded one cadence, one consecutive reversal burst and one yaw snap, over 2,127 / 3,160 / 4,028 synthetic samples. No foreground allocations or dropped events in those fixtures. The counts below come from the human demo playback and the five **synthetic** main-course streams only, excluding duplicate stage prefixes. They are review signals per 1,000 applied inputs. No automated penalties.

| Source | Map | Samples | Cadence | Reversal | Yaw | All flags per 1,000 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Human | surf_quirky | 7,312 | 0 | 0 | 3 | 0.410 |
| Human | bhop_strvfe02 | 10,187 | 0 | 0 | 1 | 0.098 |
| Human | bhop_eazy_v2 | 1,304 | 0 | 0 | 1 | 0.767 |
| Synthetic pilot | bhop_eazy_v2 | 18,493 | 0 | 0 | 30 | 1.622 |
| Synthetic pilot | bhop_lego2 | 59,817 | 0 | 0 | 110 | 1.839 |
| Synthetic pilot | bhop_octagon | 7,207 | 0 | 0 | 14 | 1.943 |
| Synthetic pilot | surf_me | 11,149 | 0 | 0 | 8 | 0.718 |
| Synthetic pilot | Santorini (0811edd6) | 5,715 | 0 | 0 | 11 | 1.925 |

Totals were 5 / 18,803 human samples (0.266 per 1,000) and 173 / 102,381 synthetic pilot samples (1.690 per 1,000), all yaw signals. These observations cannot establish cheating. Real-time capacity and overload behavior are reported next.

## M22 · Benchmarks

Run in order after the cooking commands. Use a fresh cluster per PostgreSQL invocation. The scripts use Linux procfs. They write each sample to CSV and retain explicit backend, module, command and memory columns.

```bash
python3 tools/bench/server.py "$MAPS" --out "$out/sqlite" --loads 9 --repeats 3 --ticks 12000 --idle 12
python3 tools/bench/cooked.py "$out/cooked/surf_4am.cvmap-sim" "$out/b01" --samples 11
tools/bench/pg-cluster.sh python3 tools/bench/server.py "$MAPS" --out "$out/postgres" --suite active --backend postgres
```

### B01 · Cooked load and raw controls

`surf_4am` at 66⅔ Hz with zero players, fresh process per sample using the same SQLite database file. The cooked file was **887,272 bytes** compressed, **2,688,013 bytes** decoded. Canonical uncompressed SHA-256 was `22ae065d052c7920ba275650599ceb9f71735fb2d6527d9d8fdd75930f207f0d`. Cold uses `POSIX_FADV_DONTNEED` for the data file only. This is advisory and does not simulate a cold boot. Warm uses the same file with the OS cache primed. Map time covers opening, validation, collision, entities and game compilation. Ready adds server setup before socket bind.

| Series | n | Median map ms | Map range ms | Median ready ms |
| --- | ---: | ---: | ---: | ---: |
| Cold | 11 | 5.384 | 4.717–6.104 | 6.340 |
| Warm | 11 | **4.898** | 4.282–5.415 | 5.850 |

Warm median met both 15 ms and 5 ms thresholds. The initial warm/cold medians were 7.282 / 8.008 ms. Geometry decode, validation, hashing and entity parsing dominated. Overlapping geometry decompression brought the medians to 5.467 / 6.164 ms. Fixed-stride reads and overlapping validation with hashing gave 5.043 / 4.978 ms in the second development measurement. The final table above is from the release build. Two optimization passes, no retries.

The original eight-map control uses a warm filesystem, no players and a fresh process for each of nine raw BSP and nine expanded-lump-cache measurements. Each cell below shows raw / cached. Times and RSS are medians, peak is the highest VmHWM. All values include loaded libraries.

| Map | Map ms | Ready ms | RSS KiB | Peak KiB |
| --- | ---: | ---: | ---: | ---: |
| bhop_alos | 0.114 / 0.140 | 1.247 / 1.273 | 7,136 / 7,128 | 7,168 / 7,164 |
| bhop_octagon | 0.598 / 0.664 | 1.615 / 1.639 | 7,312 / 7,292 | 7,336 / 7,344 |
| bhop_lego2 | 9.633 / 9.764 | 10.783 / 10.810 | 9,632 / 9,028 | 10,592 / 10,572 |
| bhop_challenjour_v2 | 9.868 / 9.526 | 10.970 / 10.605 | 10,388 / 10,360 | 10,492 / 10,404 |
| Santorini (0811edd6) | 19.301 / 4.768 | 20.537 / 5.955 | 8,960 / 8,856 | 9,004 / 8,876 |
| surf_classics2 | 12.115 / 12.194 | 13.423 / 13.279 | 10,252 / 10,572 | 10,528 / 10,628 |
| surf_me | 10.902 / 10.835 | 12.174 / 12.032 | 10,092 / 10,124 | 10,720 / 10,728 |
| surf_4am | 104.047 / 16.605 | 105.276 / 17.863 | 11,124 / 10,512 | 12,564 / 12,112 |

The original raw 4am startup remains above both historical limits of 25 and 100 ms. Its expansion cache and cooked path meet those targets. All eight empty servers stayed below 15 MiB. A separate idle `surf_4am` server used 10,880 KiB steady, 12,500 peak, and accumulated zero measurable scheduler ticks at 100 Hz in 11.000 s. This bounds observed CPU to the sampling resolution.

### B02 · Tick cost with 32 active players

The v0.1 statistic is the median of three fresh-process nearest-rank percentiles. Each process runs 1,000 warm-up and 12,000 measured synthetic ticks. Worst p99 and peak RSS are maxima. `sim` directly steps movement and plugins. `wire` adds redundant input decoding, inbox, delta snapshots and periodic remote poses. `secure` adds session MAC processing in both directions, reliable state and ACKs, and a staggered command mix. Pilot generation, client processing, socket calls, rendering, waiting and final DB drain are outside the timed interval. The tick includes server work from input read through encoded output. B04 measures the real socket admission path.

Both backends enable the selected mode, practice, zones, replays, mapvote, admin, anticheat and StrafeTrainer, with SSJ on bhop. Expanded sessions explicitly enable the widgets. All pilots jump, turn, duck, strafe and use `!r`. The expanded workload adds one line per runner every two simulated seconds, staggered, cycling `!wr`, `!top`, `!pr`, `!mapsleft`, `!style`, `!strafetrainer on`, `!rank`, `!mapinfo`, `!save` and, on bhop, `!ssj all`. Restarts win collisions. There were 2,884 extra lines per surf run and 1,918 per bhop run, with zero skipped active slots, input gaps, plugin errors or map I/O overflows.

| Map | Store | Players | Path | p50 µs | p95 µs | p99 µs | Worst p99 µs | Moving % | RSS / peak KiB |
| --- | --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| surf_me | SQLite | 1 | sim | 0.586 | 0.748 | 1.111 | 1.120 | 96.70 | 11,272 / 11,324 |
| surf_me | SQLite | 1 | wire | 0.796 | 1.656 | 1.956 | 1.957 | 97.43 | 11,104 / 11,104 |
| surf_me | SQLite | 32 | sim | 19.992 | 22.653 | 24.445 | 25.124 | 97.42 | 16,740 / 16,752 |
| surf_me | SQLite | 32 | wire | 27.324 | 31.381 | 36.326 | 36.925 | 97.37 | 14,752 / 14,768 |
| surf_me | SQLite | 32 | secure | 37.553 | 50.712 | 54.603 | 55.753 | 97.37 | 17,124 / 17,144 |
| bhop_lego2 | SQLite | 1 | sim | 0.539 | 0.670 | 0.827 | 0.958 | 98.04 | 10,340 / 10,752 |
| bhop_lego2 | SQLite | 1 | wire | 0.748 | 0.909 | 1.043 | 1.138 | 96.38 | 9,960 / 10,468 |
| bhop_lego2 | SQLite | 32 | sim | 16.669 | 17.997 | 19.237 | 24.208 | 95.75 | 15,492 / 15,556 |
| bhop_lego2 | SQLite | 32 | wire | 23.823 | 25.904 | 27.339 | 27.590 | 97.27 | 13,336 / 13,396 |
| bhop_lego2 | SQLite | 32 | secure | 32.600 | 45.319 | 46.782 | 47.255 | 97.27 | 14,916 / 15,104 |
| surf_me | PG | 32 | wire | 27.510 | 31.390 | 35.430 | 35.914 | 97.37 | 13,992 / 14,140 |
| surf_me | PG | 32 | secure | 37.320 | 50.464 | 53.904 | 58.543 | 97.37 | 16,672 / 16,696 |
| bhop_lego2 | PG | 32 | wire | 23.573 | 25.658 | 27.927 | 40.228 | 97.27 | 12,628 / 12,796 |
| bhop_lego2 | PG | 32 | secure | 32.576 | 45.203 | 47.047 | 51.452 | 97.27 | 14,612 / 14,624 |

The comparable codec path met **<50 µs in every repetition**. The highest expanded median p99 was **54.603 µs** on SQLite and **53.904 µs** on PostgreSQL, under 55 µs. Individual `surf_me` repetitions reached 55.753 and 58.543 µs respectively. There is little headroom on surf. These are measurements of the unpaced tick loop, with no scheduler latency guarantee.

| Expanded 32p p99 µs | Baseline SQLite / PG | Pass 1 SQLite / PG | Final after pass 2 SQLite / PG |
| --- | ---: | ---: | ---: |
| surf_me | 58.657 / 58.795 | 53.767 / 55.621 | 54.603 / 53.904 |
| bhop_lego2 | 51.811 / 51.254 | 46.990 / 47.391 | 46.782 / 47.047 |

The initial `surf_me` profile showed about 6.1 µs in protected input, 21.3 in simulation, 10.5 in snapshot send and 13.1 on roster ticks. The first pass appended MACs in place and reused snapshot lanes with sparse mask iteration. The second enabled release ThinLTO for cross-crate calls. The final samples above exhausted that budget. No retest to select faster repetitions.

### B03 · Memory, capture and simultaneous finish

The tick table gives Carve steady RSS and peak in KiB. During short runs, expanded surf and 32-player simulation without codecs exceeded the old 15 MiB steady target. The following table gives PostgreSQL separately. PG RSS sums the private cluster processes and double-counts shared mappings. PSS apportions shared pages. Summed process high-water marks bound memory conservatively and need not be simultaneous.

The unpaced B02 loop generates synthetic reversals much faster than the storage worker can commit evidence. The dropped counts are the number of flag submissions refused by the bounded evidence pool or queue, summed over three runs including warm-up. These losses are real. No unpaced result should be read as durable throughput.

| Map | Store | 32p path | Flag drops / generated | PG RSS / PSS KiB | Max sum HWM KiB |
| --- | --- | --- | ---: | ---: | ---: |
| surf_me | SQLite | sim | 3,514 / 3,696 | — | — |
| surf_me | SQLite | wire | 3,272 / 3,477 | — | — |
| surf_me | SQLite | secure | 3,178 / 3,477 | — | — |
| bhop_lego2 | SQLite | sim | 2,315 / 2,496 | — | — |
| bhop_lego2 | SQLite | wire | 2,951 / 3,159 | — | — |
| bhop_lego2 | SQLite | secure | 2,874 / 3,159 | — | — |
| surf_me | PG | wire | 3,256 / 3,477 | 123,540 / 37,967 | 125,904 |
| surf_me | PG | secure | 3,103 / 3,477 | 123,768 / 38,071 | 123,800 |
| bhop_lego2 | PG | wire | 2,934 / 3,159 | 127,964 / 38,090 | 128,000 |
| bhop_lego2 | PG | secure | 2,783 / 3,159 | 128,044 / 38,222 | 128,148 |

**Ten minutes of real time.** Four concurrent, isolated processes used one SQLite file or private PG cluster each. Each ran the same expanded mix and rate for 600,000 ms after warm-up, 40,000 or 60,000 measured ticks. `cin` is compact occupied input bytes for 32 runners combined. Virtual reservation is shown separately because the input streams, ghost buffers and evidence pool reserve capacity ahead of page faults. PG peak here is sampled from the process tree about once per second. SQLite has no separate daemon.

| Map | Store | Carve warm / end / peak KiB | Virtual KiB | cin warm / end B | PG end / peak / PSS KiB | Flags stored |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| bhop_lego2 | PG | 11,300 / 25,436 / 25,436 | 440,140 | 151,112 / 9,080,025 | 148,840 / 153,012 / 37,948 | 4,886 |
| surf_me | PG | 12,824 / 26,016 / 26,016 | 509,760 | 164,981 / 6,701,942 | 146,820 / 146,820 / 43,156 | 3,609 |
| bhop_lego2 | SQLite | 11,888 / 26,336 / 26,336 | 439,116 | 151,112 / 9,080,025 | — | 4,886 |
| surf_me | SQLite | 13,348 / 26,960 / 26,960 | 508,824 | 164,981 / 6,701,942 | — | 3,609 |

Each surf cell processed 9,606 additional lines and each bhop cell 9,589. Final SQL counts after drain matched **16,990 / 16,990** generated flags including warm-up, zero drops. There were no input gaps, plugin errors or I/O overflows. Recording growth was 6,536,961 bytes on surf and 8,928,913 on bhop. At this duration all four exceeded the old 15 MiB target. The highest paced Carve RSS was 26,960 KiB (26.33 MiB). Peak virtual size among end samples was 509,760 KiB. Memory tests ran concurrently and include paced sleeps. Their active section p99 ranged from 192.275 to 220.358 µs. Do not mix those numbers with the isolated B02 interval.

**Synchronized saves.** The portable `bhop_eazy_v2` workload played 18,534 command ticks for each of 32 authenticated-codec connections with identical input, including stage submissions. All finished at tick 18,495 with **183,511,393,145 ns**. Each backend verified all 32 main records and ghosts. Each held 2,124,064 compact input bytes. In development the previous queue limit of 128 lost 16 submissions. The production bound now admits up to 256 outstanding replies, including unread results.

| Store | p99 µs | Finish tick µs | Pending drain ms | Carve before / finish / after KiB | Highest sampled KiB | PG RSS / PSS KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| SQLite | 42.439 | 1,436.810 | 1,459.878 | 18,752 / 23,500 / 17,320 | 23,500 | — |
| PG | 42.903 | 1,440.981 | 1,332.046 | 17,360 / 22,140 / 20,600 | 22,140 | 131,008 / 39,703 |

Before is the last 1,000-tick sample preceding completion. At finish, VmHWM equaled the highest sample. After draining, the kernel reported lower VmHWM values of 22,980 and 21,476 KiB. The table retains the higher observed values. The synchronous drain occurs after racing. The server tick enqueues without waiting for durability.

```bash
# One command per backend for the same paced cells, in sequence
python3 tools/bench/server.py "$MAPS" --out "$out/ten-sqlite" --suite memory
tools/bench/pg-cluster.sh python3 tools/bench/server.py "$MAPS" --out "$out/ten-pg" --suite memory --backend postgres

cargo build --locked --release -p carve-lab --example course_run
CARVE_INPUTS="$out/inputs.txt" target/release/examples/course_run "$MAPS/bhop_eazy_v2.bsp" "$out/eazy.sqlite"
cargo build --locked --release -p carve-server --example race
target/release/examples/race "$MAPS/bhop_eazy_v2.bsp" "$out/inputs.txt" "$out/race.sqlite" 32 --secure
cargo build --locked --release -p carve-server --example race --features postgres
tools/bench/pg-cluster.sh target/release/examples/race "$MAPS/bhop_eazy_v2.bsp" "$out/inputs.txt" "$out/pg-race-blobs" 32 --secure --postgres
```

The local script that ran all four capture cells together is `scratch/vcapture`, with a unique cluster per PostgreSQL cell and an SQL count after each process. The versioned `--suite memory` command above runs the same cells serially. For the simultaneous launch use `scratch/vcapture "$out"` here in place of the two serial commands.

### B04 · Post-cookie admission

```bash
cargo build --release -p carve-server --example admission
target/release/examples/admission "$MAPS/surf_me.bsp" "$out/auth.sqlite" >"$out/auth.csv"
cargo build --locked --release --workspace
```

On `surf_me`, SQLite WAL, one joining connection at a time, loopback and 32 rotating account IDs, the example mints 100 warm-up and 1,000 measured fresh credentials. Total sums the two real server polls per trial. It includes cookie validation, X25519/HKDF, both strict Ed25519 verifications, admission against local projections, session setup, manifest and initial snapshot sends. The comparison excludes the initial stateless Hello, client signing, round-trip delay and asynchronous SQL completion. The single signature sample verifies the actual proof after key parsing and hashing.

| Stage | p50 µs | p95 µs | p99 µs |
| --- | ---: | ---: | ---: |
| One `verify_strict` | 24.175 | 25.694 | 27.969 |
| Cookie echo and exchange | 41.815 | 44.653 | 47.896 |
| Authenticated join | 63.916 | 68.870 | 70.985 |
| Entire post-cookie server path | **105.763** | 111.839 | **113.352** |

The initial medians were 24.221 and 105.342 µs. No B04 optimization pass was needed. Both targets held even at p99.

---

# Historical v0.1 measurements · 16 December 2026

The remainder is the original v0.1 record. Use that revision for the old commands, protocol and workloads. Current v0.2 measurements end above.

**Tested revision** `c838005570281c6fd8b514ecd5576bcf72c87635` on `v0.1`. The closeout commit changes documentation only. [Launch instructions and scope](STATUS.md) · [Acceptance targets](TARGETS.md) · [Design](DESIGN.md)

The final run passed all four build gates, 154/154 map builds, 2,040,000 reference comparisons, the continuous movement thresholds on all three recordings and both 32-player tick budgets. The largest map, `surf_4am`, missed the uncached server load and textured client startup targets. The tables below include these results and the discontinuous replay windows. The last part of this document preserves earlier experiments separately.

## Host and reproduction

Unless specifically marked otherwise, these are local **release** builds on an Intel Core i5-13600K (20 logical CPUs, normal scheduler, no affinity override), 30 GiB RAM, Ubuntu 26.04, Linux 7.0.0-48-generic x86_64, glibc 2.43, Rust 1.100.1, Cargo 1.100.1, GCC 15.2 and mold 2.40.4. The discrete GPU is an NVIDIA GeForce RTX 2060 SUPER with 8192 MiB, driver 595.112.07. Software Vulkan is Mesa 26.2.4 llvmpipe with LLVM 22.1.2. Nothing here measures interactive Wayland mouse feel or scanout. Local build flags and data paths for this machine follow. Commands below assume this shell setup, from the checkout root.

```bash
cd "$(git rev-parse --show-toplevel)"
export CSS='/path/to/Counter-Strike Source'
export MAPS="$CSS/cstrike/download/maps"
export SURF_FIXTURE="$(python3 tools/bench/fixture.py "$MAPS")"
export TMPDIR="$PWD/scratch/tmp" CARGO_HOME="$PWD/scratch/cargo" CARGO_TARGET_DIR="$PWD/target"
export XDG_CACHE_HOME="$PWD/scratch/xdg" RUSTFLAGS="-C link-arg=-fuse-ld=mold"
export __GL_SHADER_DISK_CACHE_PATH="$XDG_CACHE_HOME" MESA_SHADER_CACHE_DIR="$XDG_CACHE_HOME"
export SDK="$PWD/scratch/ref_sdk" PYTHONDONTWRITEBYTECODE=1 GIT_NO_LAZY_FETCH=1
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json
out="$PWD/artifacts/bench/final"
mkdir -p "$TMPDIR" "$CARGO_HOME" "$XDG_CACHE_HOME" "$out"
```

The optional linker setting is local. For a toolchain without mold, omit RUSTFLAGS. Reports and generated fixtures under artifacts, scratch and carve-cache stay out of version control.

## Final build gates

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --workspace
cargo tree --edges normal -p carve-server
rg -n '\bunsafe\b' crates --type rust
```

Formatting, strict Clippy, workspace tests (178 passed, 0 failed, 0 ignored) and the release build passed. The server dependency tree excludes `wgpu`, `winit`, `carve-assets` and `carve-client`. The last search returned no matches (exit 1). The workspace forbids unsafe code in first-party Rust. These checks say nothing about unsafe internals of dependencies. Run the following measurements sequentially. The raw local logs are in `artifacts/bench/final/` and captures in `artifacts/renders/`.

## Dedicated server

```bash
python3 tools/bench/server.py "$MAPS" --out "$out" --loads 9 --repeats 3 --ticks 12000 --idle 12
```

The release harness uses the CS:S body with 15 ms surf and 10 ms bhop ticks, SQLite WAL, an existing map catalog, a warm filesystem and no extra prop collision file. It opens no visual or model archives. Each map has nine fresh processes per cache state, 144 launches total. Raw decodes every requested compressed lump. Cached reads the source bytes and verifies the on-disk expansion. Uncompressed maps have no expansion to reuse.

Times are medians. Map includes opening the BSP, collision and gameplay compilation. Ready adds database, catalog and timer setup before binding the socket. BSP bytes count requested reads, excluding kernel readahead and the expansion cache. RSS is median steady memory after socket creation and peak is the highest VmHWM across runs, both from Linux procfs including libraries. See `server-load.csv`, `server-active.csv` and `server-summary.txt`.

| Map | Hz | BSP bytes read | Raw map / ready ms | Cached map / ready ms | Raw RSS / peak KiB | Cached RSS / peak KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| bhop_alos | 100 | 42,301 | 0.116 / 1.143 | 0.116 / 1.139 | 6344 / 6388 | 6356 / 6440 |
| bhop_octagon | 100 | 299,607 | 0.708 / 1.586 | 0.665 / 1.562 | 6572 / 6700 | 6604 / 6688 |
| bhop_lego2 | 100 | 5,348,631 | 8.352 / 9.015 | 7.852 / 8.506 | 8920 / 10384 | 8224 / 10232 |
| bhop_challenjour_v2 | 100 | 5,465,511 | 7.639 / 8.340 | 7.948 / 8.923 | 9488 / 9552 | 9552 / 9596 |
| Santorini (0811edd6) | 66⅔ | 337,886 | 19.087 / 19.840 | 3.821 / 4.513 | 8132 / 8208 | 8040 / 8100 |
| surf_classics2 | 66⅔ | 7,743,943 | 8.306 / 8.974 | 8.692 / 9.348 | 9532 / 10204 | 9788 / 10236 |
| surf_me | 66⅔ | 7,127,614 | 8.216 / 8.922 | 7.698 / 8.450 | 9348 / 10396 | 9316 / 10372 |
| surf_4am | 66⅔ | 2,160,744 | 101.753 / 102.543 | 13.474 / 14.233 | 10328 / 12040 | 9744 / 11908 |

**Load exception.** On `surf_4am` the raw 101.753 ms median exceeds both the specific 25 ms and general 100 ms targets. The 13.474 ms cached median passes both. Fourteen expansions occupy 10,063,606 bytes including headers. The loader counted 5,854 disk brushes and built 92,288 collidable displacement triangles, excluding 100,736 others. The highest peak in all 144 launches was 12,040 KiB (11.76 MiB). Steady RSS stayed under the tightened 15 MiB limit.

The empty `surf_4am` server ran for 12 seconds at 66⅔ Hz. In the 11.000 s sample after startup it executed zero simulation ticks, used 10,212 KiB RSS and peaked at 12,028 KiB. CPU time advanced zero ticks at 100 Hz accounting resolution, below 1% of one logical CPU at that resolution.

### Active sessions

The same harness starts 24 fresh processes, three per row. Each measures 12,000 wall-clock ticks after 1,000 warm-up ticks. Reported percentiles are medians of the three per-run nearest-rank percentiles. Worst p99 and peak memory are maxima across those runs. Pilots vary their headings, strafe, jump, duck and restart. The harness requires active timing, jumps and at least 80% of player ticks above 32 horizontal units/s. The paths are synthetic on real maps.

| Map | Hz | Players | Path | p50 µs | p95 µs | p99 µs | Worst p99 µs | RSS KiB | Peak KiB | Moving % |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| surf_me | 66⅔ | 1 | sim | 0.512 | 0.657 | 0.939 | 0.986 | 9468 | 10344 | 96.70 |
| surf_me | 66⅔ | 1 | with codecs | 0.755 | 1.568 | 1.845 | 1.864 | 9480 | 10284 | 97.43 |
| surf_me | 66⅔ | 32 | sim | 17.697 | 20.391 | 21.863 | 22.000 | 9760 | 10300 | 97.36 |
| surf_me | 66⅔ | 32 | with codecs | 26.583 | 30.878 | 36.768 | 37.122 | 9764 | 10324 | 97.37 |
| bhop_lego2 | 100 | 1 | sim | 0.457 | 0.572 | 0.635 | 0.637 | 8408 | 10376 | 98.04 |
| bhop_lego2 | 100 | 1 | with codecs | 0.704 | 0.855 | 0.951 | 0.969 | 8404 | 10148 | 96.38 |
| bhop_lego2 | 100 | 32 | sim | 14.240 | 15.098 | 16.909 | 17.228 | 8688 | 10388 | 95.75 |
| bhop_lego2 | 100 | 32 | with codecs | 22.252 | 24.467 | 28.504 | 28.800 | 9276 | 10212 | 97.27 |

**Both 32-player runs with codecs passed the 50 µs gate**, including the worst repetition. The largest active steady sample was 9,812 KiB and the highest peak was 10,388 KiB. No input gaps, plugin errors or queue overflows occurred. Simulation includes map logic, movement, plugins, timing, recording and restarts. Codecs add redundant input decoding, queueing, delta snapshots and periodic remote poses. This changes feedback timing. Input generation, socket calls and rendering are excluded. Explicit database lookups, long recordings, full save stacks and simultaneous finishes are separate workloads.

### Transport and services

```bash
cargo test --locked --release -p carve-net -- --nocapture
cargo test --locked --release -p carve-server -p carve-plugins -p carve-db
```

On the same host, the network integration test uses a synthetic floor with delayed triggers, actual UDP loopback transfers and deterministic receive queues. It simulates 1–6 ticks of one-way delivery delay, reordering, duplication, random loss and blackouts, then resumes delivery. At each of 66⅔, 100 and 128 Hz, 111 of 1400 input packets and 169 of 1400 snapshots were dropped, with 109 duplicates across directions. The server filled 14 gaps. The client accepted 908 exact samples and made 11 corrections. All three finished with matching player, trigger and HUD state and no outstanding commands. Of 1,400 snapshots, 1,318 were deltas. Their mean datagram sizes were 104.4, 105.3 and 104.7 bytes at the respective rates. These are measurements of the test stream.

Separate tests exercise two live dedicated client connections at 100 Hz, an empty scheduler, 600 identical local/direct steps and 1,400 zero-allocation local ticks. The practice test also counts allocations across ten restarts. Additional integration tests cover a swept checkpoint, a teleport skipping that same checkpoint, independent bonuses, stages, saved delayed outputs, styles, WR/PR ghosts and WAL reopen. No external game service is involved.

## C++ differential tests

```bash
python3 tools/oracle/build.py
cargo run --release -p carve-sim --example oracle -- 90000 >"$out/oracle.log"
grep '^compared' "$out/oracle.log"
```

On the i5-13600K the two processes agreed exactly on 2,040,000/2,040,000 seeded one-command comparisons. Maximum absolute component errors for position, velocity and eye height were all **0**. Grounded, duck flags, duck clock, surface friction, jump, water level and ladder state had zero disagreements. Exact here means numeric equality of the tested fields, including f32 components. Each pass uses the same deterministic seed 0x65b4f419b137da61 XOR the nanosecond interval. Repeated inputs under different fixture policies count as comparisons, not unique user commands.

| C++ fixture | Comparisons | Exact | Jumps | Steps over 1 unit |
|---|---:|---:|---:|---:|
| Unchanged shared SDK, two surface jump factors | 1,080,000 | 1,080,000 | 48,772 | 93,420 |
| CS:S dimensions and Momentum duck, SDK slide | 540,000 | 540,000 | 9,512 | 46,592 |
| Same body, measured axial wall response | 420,000 | 420,000 | 9,512 | 46,592 |

Each scene gets 10,000 trials per combination of 15, 10 and 7.8125 ms ticks, padded and crossing traces, and applicable jump profiles. The original suite uses 72/54 hulls, the SDK optimized jump and a second run with a supplied surface multiplier. It includes flat acceleration, oblique ramp, step, free air, low ceiling, corner, water, ladder and noclip. The headless C++ executable runs 41 staged `hl2sdk-css` movement definitions including PlayerMove, two vector math definitions and its own analytic trace world. The Rust executable receives reference results only after generating the inputs. The build uses g++ 15.2, -O2, contraction disabled and no fast math. No extracted code or executable ships with the engine.

The extra executable uses 62/45 hulls and 64/47 views supplied from the clips, four original Momentum duck overrides and its view scale and jump factor at a299840b. That factor is calculated in the reference process. The test disables autohop, takeoff adjustment and ramp recovery, checks getting up separately from jumping, and uses the low ceiling for clearance. In the first extra run all nine fixtures use shared ClipVelocity on both sides. In an earlier diagnostic, running the live slide rule instead changed 68,284 of those 540,000 final states, including 11,512 across the seven non-ramp/non-corner fixtures. The live clips show a 1/32 unit/s outward component. The final seven-scene experiment sets the outgoing axial component directly in the C++ adapter after the SDK call. It exercises the regular Rust response without independently establishing that constant. The live surf recording tests the oblique response. This is a reference for the covered mechanics, with no claim that the public SDK includes the proprietary CS:S game DLL.

## Live POV differential checks

```bash
target/release/carve-lab demo-info scratch/ref_demos/*.dem
CARVE_TRACE_DEMO=1 target/release/carve-lab demo-verify "$MAPS" scratch/ref_demos/*.dem >"$out/demo.txt" 2>"$out/demo.stderr"
```

All three protocol 3/24 clips decoded, with 19,112 commands, 19,106 packets and 19,104 local player states. Two packets in `bhop_eazy_v2` lacked local state. No required command was missing. The surf map supplied all 85 solid props from its embedded archive.

| Recording | Map | Tick ms | Commands / packets / states | Inactive / repeat / clock gap | Discontinuities | Starts without exact endpoint |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Surf 66⅔ Hz | surf_quirky | 15 | 7316 / 7312 / 7312 | 0 / 4 / 1 | 25 | 140 |
| Bhop 100 Hz A | bhop_strvfe02 | 10 | 10346 / 10345 / 10345 | 157 / 4333 / 0 | 7 | 2599 |
| Bhop 100 Hz B | bhop_eazy_v2 | 10 | 1450 / 1449 / 1447 | 142 / 78 / 0 | 3 | 247 |

Open-one seeds from the measured local state and advances one acknowledged command. Open-gap groups gaps of 2–8 commands separately. Closed advances 134 ticks (2.01 s) or 200 ticks (2 s) without feedback to an exactly observed endpoint. Continuous excludes intervals crossing an observed position jump greater than the larger endpoint speed times elapsed time plus 64 units. This test is independent of prediction error. All retains such intervals. Position and velocity errors are Euclidean distances in units and units/s.

| Map | Sample | n | Position p50 / p95 / p99 / max | Velocity p50 / p95 / p99 / max |
| --- | ---: | ---: | ---: | ---: |
| surf_quirky | open-one-all | 7300 | 0.000000 / 0.000006 / 0.001315 / 39504.800781 | 0.000000 / 0.000061 / 0.000252 / 1458.963135 |
| surf_quirky | open-one-continuous | 7275 | 0.000000 / 0.000004 / 0.001245 / 9.239790 | 0.000000 / 0.000061 / 0.000244 / 615.983337 |
| surf_quirky | open-gap-all | 6 | 0.000000 / 1.049534 / 1.049534 / 1.049534 | 0.000000 / 38.418747 / 38.418747 / 38.418747 |
| surf_quirky | open-gap-continuous | 6 | 0.000000 / 1.049534 / 1.049534 / 1.049534 | 0.000000 / 38.418747 / 38.418747 / 38.418747 |
| surf_quirky | closed-all | 7167 | 0.001050 / 12739.401367 / 17557.875000 / 39504.968750 | 0.000244 / 258.890839 / 862.112427 / 3771.405518 |
| surf_quirky | closed-continuous | 5139 | 0.000065 / 0.003944 / 1.390945 / 2.515569 | 0.000031 / 0.000733 / 0.399316 / 1.820350 |
| bhop_strvfe02 | open-one-all | 1521 | 0.000000 / 0.000000 / 0.000031 / 0.000994 | 0.000000 / 0.000034 / 0.000068 / 0.000139 |
| bhop_strvfe02 | open-one-continuous | 1520 | 0.000000 / 0.000000 / 0.000031 / 0.000994 | 0.000000 / 0.000034 / 0.000068 / 0.000139 |
| bhop_strvfe02 | open-gap-all | 4333 | 0.000000 / 0.000000 / 0.000061 / 0.201485 | 0.000000 / 0.000061 / 0.000068 / 14.790747 |
| bhop_strvfe02 | open-gap-continuous | 4327 | 0.000000 / 0.000000 / 0.000061 / 0.201485 | 0.000000 / 0.000061 / 0.000068 / 2.191612 |
| bhop_strvfe02 | closed-all | 3256 | 0.000061 / 0.700933 / 33.584278 / 35.814354 | 0.000068 / 0.000735 / 12.241812 / 42.809772 |
| bhop_strvfe02 | closed-estimated-transit-all | 3256 | 0.000061 / 0.004289 / 28.590441 / 28.590441 | 0.000068 / 0.000626 / 2.898054 / 33.498508 |
| bhop_strvfe02 | closed-continuous | 2795 | 0.000061 / 0.000978 / 0.001488 / 0.200462 | 0.000068 / 0.000477 / 0.000697 / 0.000780 |
| bhop_eazy_v2 | open-one-all | 1148 | 0.000000 / 0.000008 / 0.000008 / 0.000008 | 0.000000 / 0.000008 / 0.000023 / 0.000043 |
| bhop_eazy_v2 | open-one-continuous | 1145 | 0.000000 / 0.000008 / 0.000008 / 0.000008 | 0.000000 / 0.000008 / 0.000023 / 0.000043 |
| bhop_eazy_v2 | open-gap-all | 78 | 0.000000 / 0.000008 / 0.000008 / 0.000008 | 0.000000 / 0.000015 / 0.000031 / 0.000031 |
| bhop_eazy_v2 | open-gap-continuous | 78 | 0.000000 / 0.000008 / 0.000008 / 0.000008 | 0.000000 / 0.000015 / 0.000031 / 0.000031 |
| bhop_eazy_v2 | closed-all | 980 | 0.000009 / 9.659245 / 9.659245 / 9.659245 | 0.000008 / 8.082394 / 12.049470 / 45.424244 |
| bhop_eazy_v2 | closed-estimated-transit-all | 980 | 0.000008 / 0.000026 / 0.000033 / 0.000040 | 0.000000 / 0.000031 / 0.000043 / 0.000068 |
| bhop_eazy_v2 | closed-continuous | 447 | 0.000004 / 0.000016 / 0.000023 / 0.000040 | 0.000000 / 0.000034 / 0.000055 / 0.000068 |

All three clips met the continuous p99 thresholds on **9,940 one-command** and **8,381 closed** comparisons in total. The largest per-clip p99 was 0.001245 units and 0.000244 units/s open, 1.390945 units and 0.399316 units/s closed. The gates are 0.125 and 2 open, 4 and 10 closed. Maximum errors are important here. Even within continuous one-command surf gameplay there was a 9.239790-unit, 615.983337-unit/s outlier. Across all surf windows, holding-room teleports and external plugin timing can displace an endpoint by 39,504.968750 units.

The verifier uses the observed view corrections for commands already in flight in 18 and 10 bhop packets respectively. The surf stream used no such correction. Seven surf exit events were inferred only for subsequent seeds after scoring the prior interval. The separate estimated-transit experiment adds a tick to positive seed command lead to estimate bhop transit. It does not contribute to any pass. See [DESIGN.md](DESIGN.md) for what the recordings can establish.

### Eye offset

Absolute vertical view-offset errors in units. The additional p99 gate is 0.02 for continuous open-one overall and for standing observations below 63.99 units. The low-standing surf subset has 1,013 samples and p99 0.001408. Both bhop clips lack a low-standing subset. This check uses the supplied recordings for calibration and evaluation.

| Map | Sample | Subset | n | Eye p50 / p95 / p99 / max |
| --- | ---: | ---: | ---: | ---: |
| surf_quirky | open-one-all | all | 7300 | 0.000061 / 0.000919 / 0.001163 / 9.610413 |
| surf_quirky | open-one-all | low-standing | 1020 | 0.000675 / 0.001408 / 0.001411 / 4.531681 |
| surf_quirky | open-one-continuous | all | 7275 | 0.000061 / 0.000919 / 0.001163 / 0.001514 |
| surf_quirky | open-one-continuous | low-standing | 1013 | 0.000675 / 0.001163 / 0.001408 / 0.001514 |
| surf_quirky | closed-all | all | 7167 | 0.000061 / 0.532906 / 6.015686 / 14.000061 |
| surf_quirky | closed-all | low-standing | 1020 | 0.001408 / 0.513618 / 2.896782 / 13.246532 |
| surf_quirky | closed-continuous | all | 5139 | 0.000061 / 0.000061 / 0.001163 / 0.001411 |
| surf_quirky | closed-continuous | low-standing | 205 | 0.000919 / 0.001163 / 0.001408 / 0.001411 |
| bhop_strvfe02 | open-one-all | all | 1521 | 0.000061 / 0.000061 / 0.000061 / 0.000061 |
| bhop_strvfe02 | open-one-continuous | all | 1520 | 0.000061 / 0.000061 / 0.000061 / 0.000061 |
| bhop_strvfe02 | closed-all | all | 3256 | 0.000061 / 0.000061 / 0.000061 / 0.000061 |
| bhop_strvfe02 | closed-continuous | all | 2795 | 0.000061 / 0.000061 / 0.000061 / 0.000061 |
| bhop_eazy_v2 | open-one-all | all | 1148 | 0.000061 / 0.000061 / 0.000061 / 0.000061 |
| bhop_eazy_v2 | open-one-continuous | all | 1145 | 0.000061 / 0.000061 / 0.000061 / 0.000061 |
| bhop_eazy_v2 | closed-all | all | 980 | 0.000061 / 0.000061 / 0.000061 / 0.000061 |
| bhop_eazy_v2 | closed-continuous | all | 447 | 0.000061 / 0.000061 / 0.000061 / 0.000061 |

## Map and course coverage

```bash
target/release/carve-lab sweep "$MAPS" >"$out/sweep.csv" 2>"$out/sweep.txt"
cargo build --release -p carve-lab --example courses --example gates --example starts
target/release/examples/courses "$MAPS"/*.bsp >"$out/courses.csv"
target/release/examples/gates "$MAPS"/*.bsp >"$out/gates.csv"
mkdir -p props
for name in surf_whiteout surf_interstellar surf_me $SURF_FIXTURE surf_quirky; do
  test -f "props/$name.cvp" || target/release/carve-lab import-props "$MAPS/$name.bsp" "props/$name.cvp" "$CSS"
done
CARVE_PROPS=props target/release/examples/starts "$MAPS"/*.bsp >"$out/starts-cvp.csv"
```

**154/154** maps parsed, built collision and compiled gameplay. This included v19 `surf_leet_xl_beta7z`, 153 v20 maps, 45 compressed maps and 77 displacement maps. The sweep counted 2,719,072 collision triangles. There were zero server asset-lump reads across the corpus. Two histories agreed on player state, events and map state for 59,136 paired steps (192 commands × 154 maps × two bodies) without queue overflow.

Across both bodies 15,590 of 15,632 spawn checks were clear. Blocked counts were 6 on `bhop_lanternhalls`, 2 on `bhop_matans`, 8 on `bhop_payback`, 6 on `surf_ace`, 2 each on `surf_boring` and `surf_legends`, 14 on `surf_me` and 2 on `surf_the_gloaming`. Every map had a clear spawn for each body.

The sweep found 104,937 entities, 17,100 triggers, 12,104 teleports, 1,133 pushes, 334 filters, 1,466 linked blocks, 28 linear movers, 31 rotating doors and 24 conveyors. Among 6,703 outputs the compiler produced 5,236 actions, 3,556 delayed. Diagnostics included 18 missing destinations, zero missing landmarks, 86 missing filters, 31 unlinked blocks, 31 unsupported triggers, 2 malformed outputs, 1,608 unsupported outputs and 158 unresolved outputs. These diagnostics count different things and can overlap. A passing build alone cannot certify every scripted route.

### Timing coverage

| CS:S profile | Timed main | Untimed main | Complete bonus | Incomplete bonus |
| --- | ---: | ---: | ---: | ---: |
| Bhop | 50/50 | 0 | 8 | 0 |
| Surf | 64/104 | 40 | 157 | 6 |
| Total | 114/154 | 40 | 165 | 6 |

Timing volumes come from map entities or local data tied to the map revision. They are independent of official leaderboards. Of 794 volumes, 793 were clear, 777 had landings and 790 had clear entries. Four portal cases cover the `surf_palette_fix` main finish, `surf_quirky` main start and its first bonus start and finish. The harness reported zero failed local checks. With the five collision supplements above, all 421 start commands armed the requested course and remained ready and grounded at two seconds. Straight walking started 396 within five seconds. Allowing a bounded turn or jump started all 421. These tests establish starts and local zone behavior. The earlier full-run tests below cover five specific routes.

The 40 surf maps without a complete main timer remain available for practice and local zoning.

```text
surf_1998 surf_activation surf_aether surf_ambient_njv surf_anzchamps
surf_aura surf_believe surf_boring surf_chateau_fix surf_classics
surf_classics2 surf_color_fix surf_commune_beta11 surf_cookiejar surf_deathstar
surf_graphia surf_grassland surf_happyhands surf_kz_mix_journeys surf_leet_xl_beta7z
surf_legends surf_lessons surf_lies (local revision) surf_mesa_fixed surf_mesa_mine
surf_noble surf_not_so_disaster surf_odyssey surf_presmon_fix surf_rookie
surf_sandtrap surf_simpsons_source surf_skipalot surf_slobs surf_smart
surf_spacejam surf_the_gloaming surf_tron_njv surf_utopia_njv surf_zor
```

## RTX 2060 SUPER at 1920 × 1080

```bash
mkdir -p "$out/gpu"
for round in 1 2 3; do
  for map in $SURF_FIXTURE surf_me bhop_lego2 bhop_octagon surf_4am; do
    for mode in shaded textured; do
      VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/nvidia_icd.json \
        target/release/carve-client --no-config --no-cfg --game "$CSS" "$MAPS/$map.bsp" \
        --size 1920x1080 --drive --benchmark 3600 --"$mode" >"$out/gpu/$map-$mode-$round.log" 2>&1
    done
  done
done
```

The primary four maps ran first. The same three rounds for `surf_4am` followed the visual checks. Each cell reports medians of three fresh release processes, with the lowest whole-run FPS, largest individual frame time and full draw range shown separately. Ready covers GPU setup and map preparation after CLI parsing. First frame includes 0.75 s of simulated input and waiting for the first draw to complete. These are elapsed startup times on a warm filesystem.

| Map | Mode | Ready ms | First frame ms | FPS | Min FPS | p50 / p95 / p99 ms | Max ms | Draws |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Santorini (0811edd6) | shaded | 183.434 | 184.409 | 2661.31 | 2550.06 | 0.317 / 0.760 / 1.214 | 1.585 | 4–4 |
| Santorini (0811edd6) | textured | 553.870 | 555.891 | 1866.23 | 1783.92 | 0.462 / 1.307 / 1.345 | 1.799 | 13–13 |
| surf_me | shaded | 175.258 | 176.209 | 2619.44 | 2604.83 | 0.329 / 0.735 / 1.223 | 1.471 | 4–4 |
| surf_me | textured | 199.578 | 200.792 | 2158.71 | 2127.52 | 0.394 / 1.057 / 1.286 | 1.465 | 15–15 |
| bhop_lego2 | shaded | 167.607 | 168.737 | 2214.52 | 2194.22 | 0.381 / 1.252 / 1.280 | 1.552 | 4–4 |
| bhop_lego2 | textured | 189.587 | 190.815 | 1897.29 | 1896.88 | 0.441 / 1.110 / 1.340 | 1.412 | 7–7 |
| bhop_octagon | shaded | 119.442 | 120.191 | 3346.18 | 3336.49 | 0.253 / 0.625 / 1.134 | 1.844 | 3–3 |
| bhop_octagon | textured | 137.352 | 138.138 | 3061.83 | 2999.75 | 0.275 / 0.650 / 1.149 | 1.418 | 8–8 |
| surf_4am | shaded | 476.451 | 477.462 | 3546.01 | 3508.34 | 0.232 / 0.597 / 1.111 | 1.852 | 5–5 |
| surf_4am | textured | 1231.494 | 1233.487 | 2451.18 | 2423.94 | 0.343 / 0.863 / 1.226 | 1.372 | 15–16 |

After 48 warm-up draws the client measured 3,600 frames per process, 108,000 total, with a two-submission window and final GPU drain. Simulated input advances at 360 frames/s. The benchmark drives forward and jumps near spawn, so a camera can run into a wall. It excludes readback, PNG writing, window presentation and real input. All 30 runs reported zero validation errors, stalls and map I/O overflows. Every measured run exceeded 360 FPS offscreen. The four primary textured first-frame medians ranged from 138.138 to 555.891 ms. The large `surf_4am` textured case took 1,233.487 ms, above one second.

## Lavapipe and Wayland

```bash
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json
python3 tools/bench/window.py "$MAPS"
python3 tools/bench/lifecycle.py "$MAPS"
python3 tools/bench/sessions.py "$MAPS"
python3 tools/bench/capture.py "$MAPS" --suite views --name final-views
python3 tools/bench/capture.py "$MAPS" --name final-corpus
for mode in shaded textured; do
  target/release/carve-client --no-config --no-cfg "$MAPS/bhop_octagon.bsp" --"$mode" \
    --size 1280x720 --camera '144 -296 219 16 111' \
    --render "artifacts/renders/final-views/bhop_octagon-interior-$mode.png"
done
```

**Corpus.** All 308/308 automated 640 × 360 checks passed, two per map with 0.95 simulated seconds of driving. Zero validation errors and zero map I/O overflows. Shaded mode had no archive hits or retained textures. The shaded draw counts including HUD totaled 636, with min / median / p95 / max of 3 / 4 / 5 / 5. Textured draws totaled 1,513 with 3 / 9 / 18 / 42. The high was `surf_fortum_fix`. Both fit the 8 / 64 draw limits. The damaged `bhop_bihopfun2` archive left 138 missing model placements and 36 material errors. `bhop_impecible` had two material errors. Fallbacks kept those maps renderable.

**Visual inspection.** The 24/24 standard views rendered at 1280 × 720. I inspected those PNGs and an additional pair inside `bhop_octagon`, retaining the original third camera above its ceiling. The 26 frames include three useful angles per map and mode. The ramp lighting, stud tops, texture scale, alignment and HUD were readable. Octagon's floor is dark but its blue pads stand out. In BSP-only mode the omitted models leave Santorini's blades and some overhead beams on `surf_me` looking suspended. The textured views restore supports, buildings and pillars. No wgpu validation errors were reported.

| Map | Shaded draws | Textured draws |
| --- | ---: | ---: |
| Santorini (0811edd6) | 4 | 13 |
| surf_me | 4 | 14–15 |
| bhop_lego2 | 4 | 7–8 |
| bhop_octagon | 3 | 8 |

**Lobby and play.** I also inspected Home, Favorites and the surf and bhop HUDs. Favorites received two loopback replies, `surf_me` at 0/32 and `bhop_lego2` at 1/32. The surf info request created no session. Home and Favorites each used a cached background draw plus one UI draw. The session suite exercised 30 views spanning menus, rebinding, timers, green and red comparisons, PR and WR playback, player visibility, scores, zones and votes. Across its servers there were nine joins, zero input gaps and no plugin, validation or I/O errors.

**Virtual monitor.** A private GNOME Shell 50 Wayland session provided a 1600 × 900 virtual output at 120 Hz. The 960 × 540 FIFO Lavapipe window on `bhop_lego2` at 100 Hz confirmed pointer lock after entry. Raw input of 300 horizontal and 100 vertical counts with sensitivity 1.25 and scale 0.022 produced yaw 171.75° and pitch 2.75°. E moved, F5 saved a location and the menu quit path worked. The client logged 148 frames over 3.340 s between first and last presentation requests (44.02 requests/s), 204 ticks and no stalls or validation errors.

The lifecycle check confirmed eight locks, six sessions, four joins, local map search, settings and persistent rebinds, Favorites, recents and console map/connect/disconnect. RTV switched `bhop_lego2` to `surf_me` and admin changelevel switched to `bhop_octagon`. In Settings the network session advanced 58 ticks and local practice advanced zero. One input gap occurred, with zero invalid datagrams, send errors, late resets, plugin errors or I/O overflows. Physical 360 Hz scanout, lock behavior on the player's desktop and subjective mouse feel remain **UNTESTABLE_IN_LAB**.

---

## Earlier development evidence

The sections below retain the original experiments, route proofs, profiling and reproduction instructions. Their configurations and timings belong to those experiments. Use the tables above for the final revision.

## Full local bhop course

`bhop_eazy_v2` revision 507, directory ec36e9ce, one runner, 100 Hz CS:S Normal, i5-13600K release. This is a deterministic integration test. Its synthetic inputs alternate directions much faster than a human would. The local timing volumes use the five colored rooms, and the finish is the last red platform. These are Carve times, independent of the bhop leaderboard and the demo differential.

```bash
mkdir -p artifacts/bench
course_db="$PWD/artifacts/bench/drive-$(date +%s%N).sqlite"
cargo run --release -p carve-lab --example course_run -- "$MAPS/bhop_eazy_v2.bsp" "$course_db"
# To see the resulting replay in the client
target/release/carve-client --no-config --game "$CSS" "$MAPS/bhop_eazy_v2.bsp" --db "$course_db" --command '!spec'
```

18,532 ordinary movement commands, 179 jumps including takeoff before the clock, four room portals and three glass interactions. No respawn, block reset, practice command or state injection. The runner finished in 183,491,307,591 ns. The five stored sections lasted 35,327,842,226, 33,890,000,000, 34,940,000,000, 32,880,000,000 and 46,453,465,365 ns. The sum and all four cumulative splits matched exactly. After closing SQLite and reopening WAL, the same inputs produced identical end position, velocity, map I/O and time. The 37,110-byte full ghost has 18,350 frames. Both bots matched every frame including all four portal cuts. Maximum interior position error was 0.0078125 units per axis. The first and last samples were checked against interpolated timing boundaries. First-person WR playback kept the viewer's live player stationary and restored a ready start on exit. Visible brush state matched at every frame and when seeking backward over the three glass interactions at frames 16,896, 18,094 and 18,243. A 960×540 Lavapipe comparison with the prior format confirmed that the red panel disappeared at the crossing. Maximum eye offset error was 0.007729 units.

## Full staged surf run

`surf_me` revision 39, directory ac9640bd, one runner, 15 ms ticks (66⅔ Hz), CS:S surf Normal, i5-13600K release. The fixture uses the map's own stage volumes and the same collision supplement as the client. A fresh database isolates these times from local player records.

```bash
mkdir -p artifacts/bench
run_dir=$(mktemp -d "$PWD/artifacts/bench/surf-run-XXXXXXXX")
target/release/carve-lab import-props "$MAPS/surf_me.bsp" "$run_dir/surf_me.cvp" "$CSS"
cargo run --release -p carve-lab --example course_run -- "$MAPS/surf_me.bsp" "$run_dir/wr.sqlite" "$run_dir/surf_me.cvp"
target/release/carve-client --no-config --game "$CSS" "$MAPS/surf_me.bsp" --props "$run_dir/surf_me.cvp" --db "$run_dir/wr.sqlite" --command '!spec'
```

The drive uses 11,149 generated user commands. It climbs, turns, crouches and falls through four portal cuts without a reset or a practice command. Peak horizontal speed reached 3,362.799 u/s. The alternating air strafes make very rapid camera turns. This is a deterministic stress test, separate from the surf POV measurements.

| Stage | Entered next stage / finished on tick | Section ns | Cumulative ns |
|---|---:|---:|---:|
| 1 | 1,530 | 20,405,044,824 | 20,405,044,824 |
| 2 | 3,971 | 34,631,846,313 | 57,020,044,824 |
| 3 | 6,232 | 32,311,954,066 | 90,935,044,824 |
| 4 | 8,255 | 28,304,263,496 | 121,280,044,824 |
| 5 | 11,149 | 41,835,289,234 | 164,676,644,774 |

The main clock keeps running for 7,188,246,841 ns inside the four later starts. Each section clock begins at its own launch boundary. A separate check interpolates the six known boundary crossings from player positions and uses the portal ticks to verify all five durations, the cumulative splits and total. After reopening WAL, all five records were reachable via the stage commands. Replaying the same inputs reproduced the entire final player and map I/O state. The 20,899-byte recording held 10,980 frames. Both ghosts matched every frame including all four portal cuts. Maximum interior position error was 0.0078125 units per axis. The first-person spectator test checked every pose, frozen live state and return to a ready start. Maximum eye offset error was 0.0078125 units.

The old enclosing box would stop the timer at tick 11,123. The brush has two oblique sides. The test now verifies that the clock is still running at that box crossing, then independently solves the active plane at tick 11,149. The endpoint must match all three replay coordinates at the stored resolution.

### Eight-stage Santorini

`Santorini (0811edd6)` revision 5064, directory 0811edd6, one runner, 15 ms ticks, CS:S surf Normal, i5-13600K release. A fresh import produced the same 6,050 collision hulls as the local supplement. 135 of 256 solid prop placements have physics data. The importer reported 121 missing and zero invalid placements.

```bash
run_dir=$(mktemp -d "$PWD/artifacts/bench/santorini-XXXXXXXX")
target/release/carve-lab import-props "$MAPS/$SURF_FIXTURE.bsp" "$run_dir/map.cvp" "$CSS"
cargo run --release -p carve-lab --example course_run -- "$MAPS/$SURF_FIXTURE.bsp" "$run_dir/wr.sqlite" "$run_dir/map.cvp"
target/release/carve-client --no-config --game "$CSS" "$MAPS/$SURF_FIXTURE.bsp" --props "$run_dir/map.cvp" --db "$run_dir/wr.sqlite" --command '!spec' --command '!seek 57.75'
```

The generated test line used 5,715 normal movement commands including 22 jump edges. It took seven forward portals without a reset, hit 1,303.793 u/s and reached the north entrance via the final long ramp. The first clock started as the hull cleared the cutout at x = −11,456 at 265.14 u/s. The last clock stopped when the standing hull touched y = 13,182. Both locations are in map units. The fixture verifies the stage records against a separate set of known crossing planes and ticks. These times measure Carve's local timing rules. The automated strafes include abrupt camera turns and do not estimate a human record.

| Stage | Depart tick | Arrival tick | Section ns | Cumulative ns |
| --- | ---: | ---: | ---: | ---: |
| 1 | 138 | 688 | 8,262,598,232 | 8,262,598,232 |
| 2 | 804 | 1,306 | 7,544,432,278 | 17,532,598,232 |
| 3 | 1,402 | 1,789 | 5,818,412,041 | 24,777,598,232 |
| 4 | 1,922 | 2,578 | 9,849,287,194 | 36,612,598,232 |
| 5 | 2,695 | 3,399 | 10,573,243,707 | 48,927,598,232 |
| 6 | 3,538 | 4,204 | 9,991,110,016 | 61,002,598,232 |
| 7 | 4,370 | 4,895 | 7,880,566,142 | 71,367,598,232 |
| 8 | 5,049 | 5,715 | 9,989,140,304 | 83,660,359,031 |

The full clock includes 13,751,569,117 ns in the later launch areas. After closing and reopening the file, the second run matched the first player state and pending map I/O exactly. All 5,578 frames of the 11,142-byte replay matched both racing bots and the first-person spectator. Worst interior axis and eye errors were 0.0078125 and 0.0073242188 units. Five 960×540 Lavapipe seeks on stages 1, 6 and 8 used 11–14 draws including the HUD and reported no validation errors.

## Full linear bhop run

```bash
mkdir -p artifacts/bench
run_dir=$(mktemp -d "$PWD/artifacts/bench/lego-run-XXXXXXXX")
cargo run --locked --release -p carve-lab --example course_run -- "$MAPS/bhop_lego2.bsp" "$run_dir/wr.sqlite"
target/release/carve-client --no-config --game "$CSS" "$MAPS/bhop_lego2.bsp" --no-props --db "$run_dir/wr.sqlite" --command '!spec' --command '!seek 595'
```

On the i5-13600K at 100 Hz with the bhop preset and the local course, the controller completed bhop_lego2 in **596,854,649,850 ns**. It sampled 59,817 ordinary movement commands from spawn, made 630 jumps, spent 132 ticks attached to a ladder, dispatched 3,080 map actions and reached 718.018 u/s horizontally. No deaths, resets, teleports, I/O overflows, practice commands or writes to authoritative player state occurred. The route includes three-pin landings, crouch jumps, booster chains and a sustained run-up to the final high window. The rapid artificial turns can be uncomfortable in first person. The seek example skips to the last two seconds.

The independent clock intersected the swept hull with the start plane at x=3792 on tick 131 and the goal plane at y=−8448 on tick 59,817. It matched the displayed clock's underlying nanoseconds and the saved record. After WAL reopen, the 143,694-byte recording matched both bots on all 59,687 frames. Both endpoint planes were exact and the maximum interior error was 0.0078125 units per axis. The replay of the original commands reproduced the complete player and I/O state. First-person viewing verified the ghost pose and buttons with a frozen runner through the terminal time. Maximum eye offset error was 0.0078125 units. A local Lavapipe seek check at 960×540 rendered the last jumps and finish with zero validation errors.

### Upper return on bhop_octagon

```bash
run_dir=$(mktemp -d "$PWD/artifacts/bench/octagon-run-XXXXXXXX")
cargo run --locked --release -p carve-lab --example course_run -- "$MAPS/bhop_octagon.bsp" "$run_dir/wr.sqlite"
target/release/carve-client --no-config --game "$CSS" "$MAPS/bhop_octagon.bsp" --no-props --db "$run_dir/wr.sqlite" --command '!spec' --command '!seek 36.88'
```

The same controller completed the local bhop_octagon course at 100 Hz with bhop Normal, one runner, release on the i5-13600K. It used 7,207 commands and 98 jumps, reached 672.440 u/s and never touched a reset trigger. The route goes through the boost window and passes under the finish before climbing to its upper return. The start exit at y=−176 on tick 143 and finish entry at y=7648 on tick 7207 gave **70,641,988,296 ns**. After WAL reopen both bots and first-person playback matched all 7,065 frames in 17,514 bytes. Maximum position error was 0.0078125 per axis and maximum eye error 0.007676 units rounded up. Three Lavapipe seeks at 960×540 passed with zero validation errors.

### Shared timed block on bhop_lego2

```bash
cargo run --release -p carve-server --example timed -- "$MAPS/bhop_lego2.bsp"
```

On the i5-13600K at 100 Hz, 32 runners used the same first block for a 10,000-tick server test. Starting from spawn with ordinary movement commands, all runners contacted the block on tick 171. Eight held jump and completed 132 consecutive hops each. Eight jumped on their third grounded input and completed 130 each. Eight jumped on their sixth and completed 125 each. All 24 stayed within two horizontal units of the block center without a reset. The eight who lingered teleported to the start on tick 180 and returned to Ready.

For each hopper the test derives expected 90 and 100 ms actions from the feet crossing z=68 and checks the actual dispatch count and target name every tick. Adjacent contacts overlap, so a new mark can coincide with a previous clear. Across 320,000 player steps there were zero I/O overflows, errors, dropped inputs or thread allocations, including the pilot, authority, plugins and active replay capture. This excludes joining, transport and saving finished runs.

### Concurrent first-person playback

Three fresh release processes per map on the i5-13600K. Use the two databases from the course drives above. Each run joins 32 viewers to one WR at 100 Hz, seeks them one second apart, primes two packets, warms for 1,000 ticks and measures 12,000. The inner loop includes input decode, server and plugins, per-viewer snapshot encoding and no socket calls. It checks every camera clock on all 416,000 player steps. There are no visible remote runners to broadcast in this workload.

```bash
cargo build --locked --release -p carve-server --example spectators
for repeat in 1 2 3
do
  target/release/examples/spectators "$MAPS/bhop_lego2.bsp" "$run_dir/wr.sqlite"
  target/release/examples/spectators "$MAPS/bhop_eazy_v2.bsp" "$course_db"
done
```

| Map | Sum of 32 !spec calls, ms | p50 / p95 / p99 µs per tick | RSS KiB | Max HWM KiB |
| --- | ---: | --- | ---: | ---: |
| bhop_lego2 | 3.196 | 9.278 / 9.424 / 11.579 | 9,324 | 10,108 |
| bhop_eazy_v2 | 2.166 | 9.710 / 9.893 / 11.384 | 7,936 | 7,952 |

Column medians except the maximum process high water mark. With the previous CGH2 encoding and a private recording per viewer, median RSS was 19,220 KiB for bhop_lego2 and 10,836 KiB for bhop_eazy_v2. Loading took 26.674 and 8.289 ms respectively. Sharing CGH2 dropped those load times to 1.708 and 1.013 ms. CGH3 decoding costs more CPU and keeps the recording smaller. All three builds preserved the exact encoded byte totals of 28,861,792 and 28,866,276. These figures apply to viewers of one recording. Different personal records require their own payloads.

### Ghost codec comparison

The release `ghost` example above runs on all measured local states with an available command, including stationary duplicates and gaps. On the i5-13600K it reproduced the CGH1 pose and button fields exactly and also stored the measured eye offset.

| Clip map | Tick Hz | Poses | CGH1 B | CGH3 B | New B/frame | Max eye error |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| surf_quirky | 66⅔ | 7,311 | 39,929 | 34,148 | 4.671 | 0.0077667 |
| bhop_strvfe02 | 100 | 10,344 | 73,540 | 60,690 | 5.867 | 0.0000610 |
| bhop_eazy_v2 | 100 | 1,446 | 6,015 | 4,934 | 3.412 | 0.0000610 |

The maximum position error per axis was 0.0078125 units on each clip. A separate local comparison between the CGH2 and CGH3 databases of the three full drives matched 117,821 decoded poses and eye heights, including section replays. The main recordings changed from 282,500 to 143,694 B on bhop_lego2, 74,579 to 37,110 B on bhop_eazy_v2, and 45,551 to 20,862 B on the earlier 11,123-command surf_me line. The subsequent slanted finish correction extends that recording by 26 frames. These synthetic drives compress more than the real packet samples.

### Synchronized finish stress test

Each process loads the actual map on the i5-13600K in release, joins distinct names and feeds every runner the entire verified drive at the same time. This exercises the input codec, authority, plugin events, delta snapshots, pose lists and recording. It excludes socket calls and input file parsing. All ticks from spawn to the end of the drive count, including stages and the finish. After the last tick the example waits for all outstanding saves, closes SQLite, reopens it and verifies every time and ghost. No runner positions or records are injected.

```bash
mkdir -p artifacts/bench
out=$(mktemp -d "$PWD/artifacts/bench/races-XXXXXXXX")
cargo build --locked --release -p carve-lab --example course_run
cargo build --locked --release -p carve-server --example race
for m in bhop_lego2 bhop_eazy_v2 surf_me
do
  props=()
  if [ "$m" = surf_me ]
  then
    target/release/carve-lab import-props "$MAPS/$m.bsp" "$out/$m.cvp" "$CSS"
    props=("$out/$m.cvp")
  fi
  CARVE_INPUTS="$out/$m.txt" target/release/examples/course_run "$MAPS/$m.bsp" "$out/$m.sqlite" "${props[@]}"
  for n in 1 32
  do
    for i in 1 2 3
    do
      target/release/examples/race "$MAPS/$m.bsp" "$out/$m.txt" "$out/$m-$n-$i.sqlite" "$n" "${props[@]}"
    done
  done
done
```

| Map at Hz | Players | p50 / p95 / p99 µs | Finish tick µs | Remaining save wait ms | RSS before / after KiB | Max sampled / HWM KiB |
| --- | ---: | --- | ---: | ---: | --- | --- |
| bhop_lego2 100 | 1 | 0.641 / 0.862 / 1.096 | 18.406 | 6.869 | 8,796 / 9,088 | 8,816 / 10,024 |
| bhop_lego2 100 | 32 | 18.467 / 22.605 / 26.307 | 327.660 | 31.279 | 13,856 / 10,324 | 14,024 / 14,640 |
| bhop_eazy_v2 100 | 1 | 0.700 / 1.036 / 1.217 | 7.524 | 18.809 | 6,872 / 6,916 | 6,948 / 6,992 |
| bhop_eazy_v2 100 | 32 | 19.990 / 22.829 / 24.743 | 218.246 | 11.346 | 10,240 / 8,972 | 10,404 / 10,080 |
| surf_me 66⅔ | 1 | 0.745 / 1.440 / 1.964 | 6.114 | 33.659 | 10,152 / 10,200 | 10,152 / 10,664 |
| surf_me 66⅔ | 32 | 22.172 / 37.891 / 46.682 | 186.206 | 12.586 | 11,700 / 12,000 | 11,808 / 12,028 |

Three fresh processes per row. Column medians except the two maxima. Before and after refer to the penultimate command and the post-drain measurement. RSS sampled every 1,000 ticks and just before the last command, compared with Linux VmHWM at the end. Procfs counters are approximate and the sampled high can exceed reported HWM. The largest 32-player p99 across repetitions was 46.810 µs. Expect different numbers with longer or noisier runs, large practice stacks or concurrent distinct personal ghosts.

The earlier synchronous FULL writer stalled a 32-player finish for 249.087 ms on bhop_lego2, 417.037 ms on bhop_eazy_v2 and 404.580 ms on surf_me. The current writer still waits for FULL durability before issuing records. This I/O runs concurrently with play. The final wait above includes any earlier queued stage saves because the benchmark runs far faster than wall time.

## Transparent draw batching

Local release, Lavapipe, 640×360, 154 maps, one HUD view per mode after 0.95 seconds of forward movement, 63 surf ticks or 95 bhop ticks. Compared the renderer before this change (b3d3b60 with optional batch tracing disabled) with the fixed binding layout. All **154/154** textured views have identical RGB pixels and identical triangle counts. Eight original captures had unwanted non-opaque pixels across the two modes. All **308/308** new captures have full alpha, zero wgpu validation errors and zero I/O overflows.

| View | Total draws | Median | p95 | Maximum | Views over 64 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Textured before | 2,870 | 10 | 76 | 310 | 9 |
| Textured after | 1,495 | 9 | 17 | 42 | 0 |
| Shaded after | 635 | 4 | 5 | 5 | 0 |

Counts include HUD. The largest textured view was surf_fortum_fix. The other notable reductions were surf_demise 135 → 12 and bhop_eazy_v2 117 → 8. These are sample views. Other positions may have higher counts. To reproduce, run the following command at each revision with distinct names. Compare the RGB channels with Pillow, excluding the corrected output alpha.

```bash
export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json
cargo build --locked --release -p carve-client
# For b3d3b60 use --name alpha-original --mode textured
python3 tools/bench/capture.py "$MAPS" --name alpha-final
python3 - <<'PY'
from pathlib import Path
from PIL import Image
import csv
root = Path("artifacts/renders")
def textured(name):
    rows = csv.DictReader(open(root / name / "frames.csv"))
    return {r['map']:r for r in rows if r['mode']=='textured'}
a, b = map(textured, ['alpha-original','alpha-final'])
assert a.keys() == b.keys() and len(a) == 154
for m in a:
    path = m + '-start-textured.png'
    before = Image.open(root / 'alpha-original' / path)
    after = Image.open(root / 'alpha-final' / path)
    assert a[m]['triangles'] == b[m]['triangles']
    assert after.getchannel('A').getextrema() == (255,255)
    assert before.convert('RGB').tobytes() == after.convert('RGB').tobytes(), m
PY
```

## Moving platforms

On the i5-13600K Linux host in release, all eight surf_nebula lifts were tested at 66⅔, 100 and 128 Hz. Each run starts a standing player on the corresponding platform. The test checks the authored delay, exact displacement and ground entity at every step, then the destination and exit tick. It round-trips the map checkpoint between steps. All 24 timed exits matched. The map contains other triggers and lighting effects that this test does not exercise.

On surf_the_gloaming one runner walks in from the bottom relay, rides up 448 units, walks out to the top relay, boards again and rides back to the original height. Each way took exactly 299, 448 and 574 moving ticks respectively. All three returned. Synthetic tests measure zero allocations for a pair of lift histories including checkpoint correction, compare the moving trace with a set of independently constructed stationary worlds, check obstruction and test a lost jump with 1–14 commands of prediction after the correcting snapshot.

```sh
cargo run --release -p carve-lab --example platforms -- "$MAPS"
cargo test --release -p carve-sim --test game
cargo test --release -p carve-net --test transport a_delayed_snapshot
```

### First-person lift check

```sh
cargo build --release --workspace
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json python3 tools/bench/lifts.py "$MAPS"
```

i5-13600K, Mesa Lavapipe at 960×540, release, surf_nebula at 66⅔ Hz, single rider. The script creates an isolated short test course on a real mover. It compares floor offset sent to wgpu against eye height for a runner and the same WR viewed on loopback or locally. The first remote playback report was 1.497860 units off because the camera was sampled again after PNG readback. Using the same interpolation sample throughout resolved that discrepancy. In three fresh runs the largest measured error, using values printed by the client, was 0.000590 units over the twelve first-person checks. I inspected the textured overhead views at 0, 127.5 and 248 units, and the rider and spectator views. All three top views matched their remote equivalents byte for byte. All 24 captures reported zero validation errors. The three dedicated runs had no gaps or invalid packets.

### Two map-driven starts

On the same i5-13600K Linux host, one runner per fresh in-memory session, CSS surf body, release build, BSP only. Run `cargo run --release -p carve-lab --example launches -- "$MAPS"`. Use 134 neutral commands then forward at yaw 30° on `surf_mwag_reloaded !b3`, yaw 0° on `surf_zoomathon !m`. All six entered Running at the expected tick and stayed timed for 20 more commands. Each received exactly one horizontal impulse. No teleports, deaths or I/O overflows.

| Map | Hz | Timer start tick | Impulse tick | Approach u/s | Exit u/s | After impulse u/s |
|---|---:|---:|---:|---:|---:|---:|
| surf_mwag_reloaded bonus 3 | 66⅔ | 281 | 282 | 261.704 | 261.704 | 1427.786 |
| | 100 | 355 | 356 | 261.689 | 261.689 | 1424.858 |
| | 128 | 417 | 418 | 261.783 | 261.783 | 1423.224 |
| surf_zoomathon main | 66⅔ | 280 | 280 | 260 | 2138.500 | 2138.500 |
| | 100 | 354 | 353 | 260 | 2092.032 | 2179.200 |
| | 128 | 416 | 415 | 260 | 2128.289 | 2196.943 |

The belt accelerates the runner after clearing the start on the first map. The second uses a launch boost inside its start. `cargo test -p carve-plugins --test session a_launch` checks the same gate with a normal approach, an excessive approach, a saved exit cap and an earlier boost.

### Return portal on bhop_bihopfun2

`cargo run --release -p carve-lab --example portals -- "$MAPS"` uses one runner, i5-13600K Linux, all three rates and an isolated memory database. The red finish and green start are adjacent. Walking directly backwards stops at x = −1287.96875 against an invisible player clip. Placing the player on the far side of the clip and walking to the finish invalidates the run without the checkpoint. Running the final approach from y = 6890 crosses the checkpoint at the return portal and finishes on its arrival in the same command, with one stored split. All three checks pass at each rate. These are isolated segment tests. The truncated pakfile and missing props still affect this revision.

### Contact panels on bhop_nextgen

The same `portals` command exercises one isolated runner at each rate on the i5-13600K Linux host, release, with no external props. It starts at the approach to panel 14. A walk breaks the wall and the timed block resets the runner 6, 9 and 11 ticks later at 66⅔, 100 and 128 Hz. A jump on the second attempt passes through. From a separate drop at (−1390, −3935, 3264) the runner breaks panels 280 then 279 and arrives at (4683, −7309, 2760) via the actual level-three portal in 117, 174 and 222 ticks respectively. All three checkpoints round-trip, and a fresh runner retains all three solids. `cargo test -p carve-sim --test game` covers rejected step traces, low and high approach speeds, trigger-only panels, delayed support removal and a zero-allocation rewind.

### Swing doors and linked turnstiles

On the i5-13600K Linux host, release, one runner in each test, BSP collision only, no extra props.

```bash
cargo test --release -p carve-bsp hinge_sweeps
cargo test -p carve-sim --test game
cargo run --release -p carve-lab --example doors -- "$MAPS"
cargo build --release --workspace
python3 tools/bench/doors.py "$MAPS"
python3 tools/bench/lifts.py "$MAPS"
```

All 15,120 sweeps matched an independent double-precision polygon expansion on a thin rectangle and triangular prism. The contact backoff error stayed below 0.002 units. The per-tick simulation test exercised both swing directions and checkpoint recovery with zero measured allocations. The corpus compiled 31 doors across eight maps, including six passable models.

| Command interval | bhop_starlight door 30 / 166 first touch ticks | Peak angle | surf_subway all nine open at tick |
|---|---:|---:|---:|
| 15 ms | 26 / 26 | −90° | 62 |
| 10 ms | 40 / 40 | −90° | 92 |
| 7.8125 ms | 51 / 51 | −90° | 118 |

Both doorways admitted the player and returned to their closed poses at every rate. Button 9 activated nine gates with one press at tick 2. A separate 100 Hz test on a short synthetic course around the first real door completed in 984,030,473 ns. Three repetitions each saved seven 800×450 textured Lavapipe views. I inspected the shut, −46° and fully open poses. The return frame matched the closed PNG, the local spectator matched −46° and the loopback runner matched the fully open image byte for byte. The live spectator angle matched its received replay clock and fractional interpolation within 0.001°. No packet gaps, I/O overflows, stalls or GPU validation errors occurred in these runs. The eight-view surf_nebula lift test also passed after sharing the transform path.
