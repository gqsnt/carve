# Release measurements · 16 December 2026

**Tested revision** `c838005570281c6fd8b514ecd5576bcf72c87635` on `codex/carve-engine`. The closeout commit changes documentation only. [Launch instructions and scope](STATUS.md) · [Acceptance targets](TARGETS.md) · [Design](DESIGN.md)

The final run passed all four build gates, 154/154 map builds, 2,040,000 reference comparisons, the continuous movement thresholds on all three recordings and both 32-player tick budgets. The largest map, `surf_4am`, missed the uncached server load and textured client startup targets. The tables below include these results and the discontinuous replay windows. The last part of this document preserves earlier experiments separately.

## Host and reproduction

Unless specifically marked otherwise, these are local **release** builds on an Intel Core i5-13600K (20 logical CPUs, normal scheduler, no affinity override), 30 GiB RAM, Ubuntu 26.04, Linux 7.0.0-48-generic x86_64, glibc 2.43, Rust 1.100.1, Cargo 1.100.1, GCC 15.2 and mold 2.40.4. The discrete GPU is an NVIDIA GeForce RTX 2060 SUPER with 8192 MiB, driver 595.112.07. Software Vulkan is Mesa 26.2.4 llvmpipe with LLVM 22.1.2. Nothing here measures interactive Wayland mouse feel or scanout. Local build flags and data paths for this machine follow. Commands below assume this shell setup, from the checkout root.

```bash
cd /home/canarit/projects/carve
export CSS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source'
export MAPS="$CSS/cstrike/download/maps"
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
| surf_santorini_ksf | 66⅔ | 337,886 | 19.087 / 19.840 | 3.821 / 4.513 | 8132 / 8208 | 8040 / 8100 |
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

All three protocol 3/24 clips decoded, with 19,112 commands, 19,106 packets and 19,104 local player states. Two packets in `bhop_eazy_v2` lacked local state. No required command was missing. The KSF map supplied all 85 solid props from its embedded archive.

| Recording | Map | Tick ms | Commands / packets / states | Inactive / repeat / clock gap | Discontinuities | Starts without exact endpoint |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| ref_ksf_surf_66_2.dem | surf_quirky | 15 | 7316 / 7312 / 7312 | 0 / 4 / 1 | 25 | 140 |
| ref_sj_bhop_100.dem | bhop_strvfe02 | 10 | 10346 / 10345 / 10345 | 157 / 4333 / 0 | 7 | 2599 |
| ref_sj_bhop_100_2.dem | bhop_eazy_v2 | 10 | 1450 / 1449 / 1447 | 142 / 78 / 0 | 3 | 247 |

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

All three clips met the continuous p99 thresholds on **9,940 one-command** and **8,381 closed** comparisons in total. The largest per-clip p99 was 0.001245 units and 0.000244 units/s open, 1.390945 units and 0.399316 units/s closed. The gates are 0.125 and 2 open, 4 and 10 closed. Maximum errors are important here. Even within continuous one-command KSF gameplay there was a 9.239790-unit, 615.983337-unit/s outlier. Across all KSF windows, holding-room teleports and external plugin timing can displace an endpoint by 39,504.968750 units.

The verifier uses the observed view corrections for commands already in flight in 18 and 10 SJ packets respectively. The KSF stream used no such correction. Seven KSF exit events were inferred only for subsequent seeds after scoring the prior interval. The separate estimated-transit experiment adds a tick to positive seed command lead to estimate SJ transit. It does not contribute to any pass. See [DESIGN.md](DESIGN.md) for what the recordings can establish.

### Eye offset

Absolute vertical view-offset errors in units. The additional p99 gate is 0.02 for continuous open-one overall and for standing observations below 63.99 units. The low-standing KSF subset has 1,013 samples and p99 0.001408. Both SJ clips lack a low-standing subset. This check uses the supplied recordings for calibration and evaluation.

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
for name in surf_whiteout surf_interstellar surf_me surf_santorini_ksf surf_quirky; do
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
surf_legends surf_lessons surf_lies_ksf surf_mesa_fixed surf_mesa_mine
surf_noble surf_not_so_disaster surf_odyssey surf_presmon_fix surf_rookie
surf_sandtrap surf_simpsons_source surf_skipalot surf_slobs surf_smart
surf_spacejam surf_the_gloaming surf_tron_njv surf_utopia_njv surf_zor
```

## RTX 2060 SUPER at 1920 × 1080

```bash
mkdir -p "$out/gpu"
for round in 1 2 3; do
  for map in surf_santorini_ksf surf_me bhop_lego2 bhop_octagon surf_4am; do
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
| surf_santorini_ksf | shaded | 183.434 | 184.409 | 2661.31 | 2550.06 | 0.317 / 0.760 / 1.214 | 1.585 | 4–4 |
| surf_santorini_ksf | textured | 553.870 | 555.891 | 1866.23 | 1783.92 | 0.462 / 1.307 / 1.345 | 1.799 | 13–13 |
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
| surf_santorini_ksf | 4 | 13 |
| surf_me | 4 | 14–15 |
| bhop_lego2 | 4 | 7–8 |
| bhop_octagon | 3 | 8 |

**Lobby and play.** I also inspected Home, Favorites and the KSF and SJ HUDs. Favorites received two loopback replies, `surf_me` at 0/32 and `bhop_lego2` at 1/32. The surf info request created no session. Home and Favorites each used a cached background draw plus one UI draw. The session suite exercised 30 views spanning menus, rebinding, timers, green and red comparisons, PR and WR playback, player visibility, scores, zones and votes. Across its servers there were nine joins, zero input gaps and no plugin, validation or I/O errors.

**Virtual monitor.** A private GNOME Shell 50 Wayland session provided a 1600 × 900 virtual output at 120 Hz. The 960 × 540 FIFO Lavapipe window on `bhop_lego2` at 100 Hz confirmed pointer lock after entry. Raw input of 300 horizontal and 100 vertical counts with sensitivity 1.25 and scale 0.022 produced yaw 171.75° and pitch 2.75°. E moved, F5 saved a location and the menu quit path worked. The client logged 148 frames over 3.340 s between first and last presentation requests (44.02 requests/s), 204 ticks and no stalls or validation errors.

The lifecycle check confirmed eight locks, six sessions, four joins, local map search, settings and persistent rebinds, Favorites, recents and console map/connect/disconnect. RTV switched `bhop_lego2` to `surf_me` and admin changelevel switched to `bhop_octagon`. In Settings the network session advanced 58 ticks and local practice advanced zero. One input gap occurred, with zero invalid datagrams, send errors, late resets, plugin errors or I/O overflows. Physical 360 Hz scanout, lock behavior on the owner's desktop and subjective mouse feel remain **UNTESTABLE_IN_LAB**.

---

## Earlier development evidence

The sections below retain the original experiments, route proofs, profiling and reproduction instructions. Their configurations and timings belong to those experiments. Use the tables above for the final revision.

## Full local bhop course

`bhop_eazy_v2` revision 507, directory ec36e9ce, one runner, 100 Hz CS:S Normal, i5-13600K release. This is a deterministic integration test. Its synthetic inputs alternate directions much faster than a human would. The local timing volumes use the five colored rooms, and the finish is the last red platform. These are Carve times, independent of the SourceJump leaderboard and the demo differential.

```bash
mkdir -p artifacts/bench
course_db="$PWD/artifacts/bench/drive-$(date +%s%N).sqlite"
cargo run --release -p carve-lab --example course_run -- "$MAPS/bhop_eazy_v2.bsp" "$course_db"
# To see the resulting replay in the client
target/release/carve-client --no-config --game "$CSS" "$MAPS/bhop_eazy_v2.bsp" --db "$course_db" --command '!spec'
```

18,532 ordinary movement commands, 179 jumps including takeoff before the clock, four room portals and three glass interactions. No respawn, block reset, practice command or state injection. The runner finished in 183,491,307,591 ns. The five stored sections lasted 35,327,842,226, 33,890,000,000, 34,940,000,000, 32,880,000,000 and 46,453,465,365 ns. The sum and all four cumulative splits matched exactly. After closing SQLite and reopening WAL, the same inputs produced identical end position, velocity, map I/O and time. The 37,110-byte full ghost has 18,350 frames. Both bots matched every frame including all four portal cuts. Maximum interior position error was 0.0078125 units per axis. The first and last samples were checked against interpolated timing boundaries. First-person WR playback kept the viewer's live player stationary and restored a ready start on exit. Visible brush state matched at every frame and when seeking backward over the three glass interactions at frames 16,896, 18,094 and 18,243. A 960×540 Lavapipe comparison with the prior format confirmed that the red panel disappeared at the crossing. Maximum eye offset error was 0.007729 units.

## Full staged surf run

`surf_me` revision 39, directory ac9640bd, one runner, 15 ms ticks (66⅔ Hz), CS:S KSF Normal, i5-13600K release. The fixture uses the map's own stage volumes and the same collision supplement as the client. A fresh database isolates these times from local player records.

```bash
mkdir -p artifacts/bench
run_dir=$(mktemp -d "$PWD/artifacts/bench/surf-run-XXXXXXXX")
target/release/carve-lab import-props "$MAPS/surf_me.bsp" "$run_dir/surf_me.cvp" "$CSS"
cargo run --release -p carve-lab --example course_run -- "$MAPS/surf_me.bsp" "$run_dir/wr.sqlite" "$run_dir/surf_me.cvp"
target/release/carve-client --no-config --game "$CSS" "$MAPS/surf_me.bsp" --props "$run_dir/surf_me.cvp" --db "$run_dir/wr.sqlite" --command '!spec'
```

The drive uses 11,149 generated user commands. It climbs, turns, crouches and falls through four portal cuts without a reset or a practice command. Peak horizontal speed reached 3,362.799 u/s. The alternating air strafes make very rapid camera turns. This is a deterministic stress test, separate from the KSF POV measurements.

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

`surf_santorini_ksf` revision 5064, directory 0811edd6, one runner, 15 ms ticks, CS:S KSF Normal, i5-13600K release. A fresh import produced the same 6,050 collision hulls as the local supplement. 135 of 256 solid prop placements have physics data. The importer reported 121 missing and zero invalid placements.

```bash
run_dir=$(mktemp -d "$PWD/artifacts/bench/santorini-XXXXXXXX")
target/release/carve-lab import-props "$MAPS/surf_santorini_ksf.bsp" "$run_dir/map.cvp" "$CSS"
cargo run --release -p carve-lab --example course_run -- "$MAPS/surf_santorini_ksf.bsp" "$run_dir/wr.sqlite" "$run_dir/map.cvp"
target/release/carve-client --no-config --game "$CSS" "$MAPS/surf_santorini_ksf.bsp" --props "$run_dir/map.cvp" --db "$run_dir/wr.sqlite" --command '!spec' --command '!seek 57.75'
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

On the i5-13600K at 100 Hz with the SJ preset and the local course, the controller completed bhop_lego2 in **596,854,649,850 ns**. It sampled 59,817 ordinary movement commands from spawn, made 630 jumps, spent 132 ticks attached to a ladder, dispatched 3,080 map actions and reached 718.018 u/s horizontally. No deaths, resets, teleports, I/O overflows, practice commands or writes to authoritative player state occurred. The route includes three-pin landings, crouch jumps, booster chains and a sustained run-up to the final high window. The rapid artificial turns can be uncomfortable in first person. The seek example skips to the last two seconds.

The independent clock intersected the swept hull with the start plane at x=3792 on tick 131 and the goal plane at y=−8448 on tick 59,817. It matched the displayed clock's underlying nanoseconds and the saved record. After WAL reopen, the 143,694-byte recording matched both bots on all 59,687 frames. Both endpoint planes were exact and the maximum interior error was 0.0078125 units per axis. The replay of the original commands reproduced the complete player and I/O state. First-person viewing verified the ghost pose and buttons with a frozen runner through the terminal time. Maximum eye offset error was 0.0078125 units. A local Lavapipe seek check at 960×540 rendered the last jumps and finish with zero validation errors.

### Upper return on bhop_octagon

```bash
run_dir=$(mktemp -d "$PWD/artifacts/bench/octagon-run-XXXXXXXX")
cargo run --locked --release -p carve-lab --example course_run -- "$MAPS/bhop_octagon.bsp" "$run_dir/wr.sqlite"
target/release/carve-client --no-config --game "$CSS" "$MAPS/bhop_octagon.bsp" --no-props --db "$run_dir/wr.sqlite" --command '!spec' --command '!seek 36.88'
```

The same controller completed the local bhop_octagon course at 100 Hz with SJ Normal, one runner, release on the i5-13600K. It used 7,207 commands and 98 jumps, reached 672.440 u/s and never touched a reset trigger. The route goes through the boost window and passes under the finish before climbing to its upper return. The start exit at y=−176 on tick 143 and finish entry at y=7648 on tick 7207 gave **70,641,988,296 ns**. After WAL reopen both bots and first-person playback matched all 7,065 frames in 17,514 bytes. Maximum position error was 0.0078125 per axis and maximum eye error 0.007676 units rounded up. Three Lavapipe seeks at 960×540 passed with zero validation errors.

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

Local release, Lavapipe, 640×360, 154 maps, one HUD view per mode after 0.95 seconds of forward movement, 63 KSF ticks or 95 SJ ticks. Compared the renderer before this change (b3d3b60 with optional batch tracing disabled) with the fixed binding layout. All **154/154** textured views have identical RGB pixels and identical triangle counts. Eight original captures had unwanted non-opaque pixels across the two modes. All **308/308** new captures have full alpha, zero wgpu validation errors and zero I/O overflows.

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
