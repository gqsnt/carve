# Carve v0.4 · 48-hour playtest

**WAVE1_COMPLETE_WITH_STRETCH_MISSES** · 16 December 2026 · local branch `codex/carve-wave1`. Baseline `01de909`, v0.3 boundary `ac6da2a`, tested v0.4 code `9054f59df71e20136f7e7e304febf3f8fa92a494`. The boundary commit after that code changes documentation only.

All 24 mandatory gates passed. On the RTX 2060 SUPER, `surf_4am` took **384.907, 139.725 and 136.426 ms** to show the first submitted texture at 1080p. The first launch exceeded the 250 ms stretch after two optimization passes. All three met the 500 ms requirement. Peak process memory was 174.78 MiB. [Measurements and reproduction](BENCHMARKS.md) · [Acceptance targets](TARGETS.md) · [Design and compatibility](DESIGN.md).

## Start here on this Linux host

From a fresh terminal, use one launch at a time. The release binaries and a private, ignored profile are ready. No install or import is needed on this checkout. The profile uses a separate database. Leave any old database and its blob directory together and back them up before opening them with a newer build. The new schema is 7. Both network peers need CRV14 and previously issued CET1 credentials must be reissued as CET2.

```bash
cd /home/canarit/projects/carve
P="$PWD/artifacts/wave1/playtest"
./target/release/carve-client --config "$P/client.toml"
```

**Without a game install** use either of the following from the repository root. Each visual file finds its sibling simulation file. The two pairs occupy about 14 MiB. They need no BSP or VPK at runtime. Both are private `LocalCache` files derived from supplied maps. Keep them out of Git and FastDL.

```bash
P="$PWD/artifacts/wave1/playtest"
(cd "$P/local" && sha256sum -c SHA256SUMS)
./target/release/carve-client --no-config --no-game --no-cache --db "$P/play.sqlite" "$P/local/surf_me.cvmap-vis" --fullscreen --fps 360
./target/release/carve-client --no-config --no-game --no-cache --db "$P/play.sqlite" "$P/local/bhop_lego2.cvmap-vis" --fullscreen --fps 360
```

**With the owner's local game files** the profile already points to the install, BSP directory and fresh prop supplement. These commands start timed runs with the regular portable CSS profiles. The map filenames here identify private fixtures.

```bash
P="$PWD/artifacts/wave1/playtest"
./target/release/carve-client --config "$P/client.toml" --map surf_me --fullscreen --fps 360
./target/release/carve-client --config "$P/client.toml" --map bhop_lego2 --fullscreen --fps 360
./target/release/carve-client --config "$P/client.toml" --map surf_santorini_ksf --fullscreen --fps 360
```

Use ESDF, Shift to walk, Ctrl to duck, Space or wheel up to jump and wheel down to use. The import retained 25 binds and three settings including sensitivity 1.25, yaw and pitch 0.022. It skipped 31 binds and 46 other lines and saved the original as `client.toml.bak`. The owner's cfg omits turn keys. Add `leftarrow = "+left"` and `rightarrow = "+right"` inside `[binds]` to opt in. `[mouse].cl_yawspeed` defaults to 210°/s.

### Local Hub · two terminals for players, one for the host

Start the server first. It listens on loopback with guests allowed, a persistent local key, a private SQLite WAL database and automatic mode selection. Signed-in leaderboard eligibility is separate from the event standings. Guests are unranked.

```bash
cd /home/canarit/projects/carve
P="$PWD/artifacts/wave1/playtest"
MAPS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source/cstrike/download/maps'
./target/release/carve-server --hub --config "$P/server.toml" --maps-dir "$MAPS" \
  --map surf_me --mapcycle surf_me,bhop_lego2 --bind 127.0.0.1:27025 --console
```

In the second terminal, start Rider. Close an earlier lobby using this profile first, or type `connect 127.0.0.1:27025` in its console.

```bash
cd /home/canarit/projects/carve
./target/release/carve-client --config artifacts/wave1/playtest/client.toml --name Rider --connect 127.0.0.1:27025
```

In the third terminal, start Sky. This instance uses the local BSPs, procedural surfaces and the same collision data. `--no-config` gives it an independent window.

```bash
cd /home/canarit/projects/carve
MAPS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source/cstrike/download/maps'
./target/release/carve-client --no-config --no-game --maps-dir "$MAPS" \
  --props-dir artifacts/wave1/playtest/props --name Sky --connect 127.0.0.1:27025
```

1. **Race.** Press Y and enter `!race` on Rider, then on Sky. Wait for `2 entered`. Rider sends `!race start`. Check the common countdown, live ranks, translucent avatars and finish order. `!race menu` opens the controls. `!race dnf` records a withdrawal. After completion the host can use `!race end`.
2. **Knockout.** In the same world both players send `!knockout`, then the host sends `!knockout start`. Finish seeding and the elimination round. The slowest quarter, rounded up, moves into spectating. Larger grids show multiple rounds. Use `!knockout end` after completion.
3. **Overtime.** Outside a group, Rider leaves the start and keeps the timer running. Leave Sky in the start. In the **server** terminal type `changelevel bhop_lego2`. Keep Rider's attempt alive through the 15 s countdown. Sky transfers to Featured and Rider stays in Overtime. Use `metrics` on the server. On a client hold Tab, click a world or use its number. F2 while holding Tab switches to the player list. `!spec #123` and `!follow #123` accept the actual SessionId from that list. Use `!spec off` to exit. To promote the old world in place, issue `changelevel surf_me` before it drains. Type `quit` at the server console when done.
4. **Party and voting.** Use `!party invite #123` then `!party accept` and Follow in Tab. Try `/p hello`, `/pm Rider hello`, `/ignore Rider` and the chat tabs. On Featured try `!nominate bhop_lego2`, `!rtv` or `!extend`. A two-person Hub has no Rally creation budget. The automated test covers higher populations.

### Local controls and replay

| Action | How to exercise it |
| --- | --- |
| Practice | `!s1` on staged surf repeats the stage. `!s1 p` makes the first attempt practice too. `!m` returns to main. F5/F6 save and restore, F9/F10 select, F8 shows volumes and F12 shows stats. |
| HUD and chat | Ctrl+F7 opens HUD Studio. Drag to move, use the lower corner to resize or the wheel to scale. Enter saves the active mode and Esc cancels. Plain F7 keeps `!mapsleft` during play. Use Y for chat, backquote for console and Esc for the menu. |
| Menus and audio | Try `!wr`, `!top`, `!style`, `!maps` and `!ssj` using clicks and numbers. `!strafetrainer` and `!wrpace` toggle feedback. `!stopsound` quiets map audio. Set channel gains in `[audio]`. |
| Replays | Finish a course locally so the board has a replay, then use `!spec wr`. Click the timeline, Space to pause, arrows to step, 1–4 for ¼×, ½×, 1× and 2×, Page Up/Down for stages, Esc to exit. `!rival` requires a faster saved PB within the previous three ranks. |
| Diagnostics | Set `diagnostics = true` in the profile to opt into a local, create-only `carve-diag.zip` on panic. No upload. |

### Verify a recording

The private `proofs` folder contains two synthetic two-frame recordings. Both directions matched a 20 ms reference. A 19 ms assertion failed as expected. The three staged POV files have no supplied official time or complete detected main finish in the selected intervals. Use diagnostic mode for them.

```bash
cd /home/canarit/projects/carve
P="$PWD/artifacts/wave1/playtest"
CSS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source'
MAPS="$CSS/cstrike/download/maps"
./target/release/carve-lab wr-verify "$P/proofs/shavit.rec" --expected 0.020 --against "$P/proofs/surftimer.rec"
./target/release/carve-lab wr-verify "$P/proofs/surftimer.rec" --expected 0.020 --against "$P/proofs/shavit.rec" --tickrate 100
for d in scratch/ref_demos/*.dem; do
  CARVE_GAME="$CSS" ./target/release/carve-lab wr-verify "$d" --maps "$MAPS" --diagnose
done
```

For an independently timed POV, set `DEMO`, `FIRST_ACK`, `LAST_ACK` and `OFFICIAL` to the recording path, acknowledged command numbers bracketing one main finish, and a decimal time such as `1:02.345`. Add `--zones file.zones` or `--props file.cvp` if that attempt needs them. A mismatched time or a missing finish fails the assertion.

```bash
CARVE_GAME="$CSS" ./target/release/carve-lab wr-verify "$DEMO" --maps "$MAPS" \
  --seed "$FIRST_ACK" --end "$LAST_ACK" --expected "$OFFICIAL"
```

### Rebuild a private playtest directory on Linux

Only needed on another checkout. From the repository root, use a fresh destination. The cfg migration reports differences and backs up the old profile. The server and clients should use the same prop revision. Reimporting `surf_me` twice produced identical bytes on this build, but the older host supplement differs. Do not mix the versions.

```bash
export CARGO_TARGET_DIR="$PWD/target" TMPDIR="$PWD/scratch/tmp" CARGO_HOME="$PWD/scratch/cargo"
mkdir -p "$TMPDIR" "$CARGO_HOME" artifacts/wave1
cargo build --locked --release --workspace
CSS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source'
MAPS="$CSS/cstrike/download/maps"
P="$PWD/artifacts/wave1/playtest"
(
  set -eu
  mkdir -m 700 "$P"
  mkdir "$P/local" "$P/props"
  cp config/client.toml "$P/client.toml"
  cp config/hub.toml "$P/server.toml"
  ./target/release/carve-client --config "$P/client.toml" --name Rider --game "$CSS" \
    --maps-dir "$MAPS" --import-cfg "$CSS/cstrike/cfg/bhop.cfg"
  ./target/release/carve-lab import-props "$MAPS/surf_me.bsp" "$P/props/surf_me.cvp" "$CSS"
  ./target/release/carve-lab cook-sim "$MAPS/surf_me.bsp" "$P/local/surf_me.cvmap-sim" --props "$P/props/surf_me.cvp" --check-repeat
  ./target/release/carve-lab cook-vis "$MAPS/surf_me.bsp" "$P/local/surf_me.cvmap-vis" --props "$P/props/surf_me.cvp" --no-game --check-repeat
  ./target/release/carve-lab cook-sim "$MAPS/bhop_lego2.bsp" "$P/local/bhop_lego2.cvmap-sim" --check-repeat
  ./target/release/carve-lab cook-vis "$MAPS/bhop_lego2.bsp" "$P/local/bhop_lego2.cvmap-vis" --no-game --check-repeat
  cd "$P/local"
  sha256sum *.cvmap-sim *.cvmap-vis > SHA256SUMS
  sha256sum -c SHA256SUMS
)
```

A source-only checkout has the two replay formats as generated unit fixtures. Run `cargo test --locked --release -p carve-lab --lib both_binary_dialects -- --nocapture` there. No game files or captures ship in the repository.

### Windows checkpoint · PowerShell

Native Windows execution awaits the owner. Use stable Rust with MSVC, the C/C++ build tools and a current GPU driver. Start in the repository root. For offline play put the paired files from your own `local` directory and `SHA256SUMS` under `artifacts\wave1\playtest\local` on the test machine where permitted. Leave host-specific TOML paths, databases, credentials and Hub seeds behind. Audio is on by default.

```powershell
$env:CARGO_TARGET_DIR = Join-Path $PWD 'target'
$env:CARGO_HOME = Join-Path $PWD 'scratch\cargo'
$env:TEMP = Join-Path $PWD 'scratch\tmp'
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Force -Path $env:CARGO_HOME,$env:TEMP | Out-Null
cargo build --locked --release --workspace
cargo test --locked --release -p carve-server --test dedicated golden_cin_wr_regression
cargo test --locked --release -p carve-client --lib --features audio audio::
$P = Join-Path $PWD 'artifacts\wave1\playtest'
Get-Content "$P\local\SHA256SUMS" | ForEach-Object {
    $expected, $file = $_ -split '\s+', 2
    if ((Get-FileHash "$P\local\$file" -Algorithm SHA256).Hash -ne $expected) { throw "Mismatch in $file" }
}
.\target\release\carve-client.exe --no-config --no-game --no-cache --db "$P\play.sqlite" "$P\local\surf_me.cvmap-vis" --fullscreen --fps 360
.\target\release\carve-client.exe --no-config --no-game --no-cache --db "$P\play.sqlite" "$P\local\bhop_lego2.cvmap-vis" --fullscreen --fps 360
```

For an installed game on Windows, adjust the library root as needed. This example assumes the same download directory and the owner's cfg.

```powershell
$CSS = 'C:\Program Files (x86)\Steam\steamapps\common\Counter-Strike Source'
$Maps = Join-Path $CSS 'cstrike\download\maps'
if (-not (Test-Path "$P\client.toml")) { Copy-Item config\client.toml "$P\client.toml" }
.\target\release\carve-client.exe --config "$P\client.toml" --name Rider --game "$CSS" --maps-dir "$Maps" --import-cfg "$CSS\cstrike\cfg\bhop.cfg"
.\target\release\carve-client.exe --config "$P\client.toml" --map surf_me --fullscreen --fps 360
```

During the 48 hours check 360 Hz pacing, focus changes, relative movement after recapture, wheel and turn keys, device unplug/reopen, prediction audio, scrub controls, cold transitions and a second client following a live runner. Note OS, GPU driver, exact map, tick rate and whether a recording used CIN or CGH. The virtual monitor and offscreen tests cannot settle these questions.

## Acceptance record

The code commits are local. Evidence under `artifacts/wave1/` is ignored. [BENCHMARKS.md](BENCHMARKS.md) gives hardware, sampling boundaries, commands and numeric distributions. Earlier release instructions remain available with `git show 01de909:STATUS.md`.

| Gate | Result | Evidence |
| --- | --- | --- |
| W1-M01 | PASS · `758f046` | Dual licenses, neutral shipped presets and HUD, target inventory. The frozen lab example retains fixture filenames. |
| W1-M02 | PASS · `6242a90` | Scalar math, FP assertions, versioned boards, archive pins and CI golden CIN. Linux replay and 23 retained proofs passed. |
| W1-M03 | PASS | Analytic 202,500,000 ns POV, 1 ns negative control, two binary replay dialects and all ten real demo gates. External WR equality remains unverified. |
| W1-M04 | PASS | Turn binds and yaw-only exemption, 4:3 FOV, stage repeat and Featured voting tests. Real cfg diff and byte-exact backup. |
| W1-M05 | PASS · `f95e80e` | Six repeat visual cooks, round trips, content and provenance checks, corrupt and rehashed input rejection. |
| W1-M06 | PASS | Collision-derived proxies, procedural pack, articulated runner and extended glyphs. 6,050 proxies on the free Santorini fixture. Zero checkerboards observed. |
| W1-M07 | PASS | [Parity matrix](DESIGN.md#visual-parity-matrix), byte-identical paired captures per adapter, bounded uploads and cancellation. |
| W1-M08 | PASS · `abb6bb2` | Nine release audio tests including WAV, rollback, mounted ambient track and null device reopen. Silent build also passed. |
| W1-M09 | PASS · `ac6da2a` | Anchored seeking, stage jumps, four rates, step, pause, real stored PB view and 15th-place caller finding 14th. |
| W1-M10 | PASS | Live identity and slot reuse tests, 360 Hz sampler at three tick rates, cached fanout and cross-world viewing. |
| W1-M11 | PASS | Native Ctrl+F7, saved per-mode sizes, clickable menu rows, generation checks, text history and opt-in bounded ZIP. |
| W1-M12 | PASS | Four invitation forms, confirmation, Unix IPC, Windows stub, issuer and optional platform claim, 32 tagged slots, world epochs and prewarm. |
| W1-M13 | PASS · `2f8c716` | All twelve transition cases covered. Rotation onto Overtime, two Rallies and population drop, AFK, restart, edits, failed prepare, capacity, disconnect and ban tested. |
| W1-M14 | PASS | 15,500 candidate probes for 500 coincident runners, sticky slots, byte shedding, signed resume and per-world quarantine. |
| W1-M15 | PASS | Parties, shared presence, version floor, key continuity, metrics, and durable Requested → Persisted → Applied across SQLite and PostgreSQL. |
| W1-M16 | PASS · `48a67bf` | Hostile masks, typed text, Unicode checks, rates, cross-world chat and report context. Presence metadata stays local. |
| W1-M17 | PASS · `4866dea` | Synchronized freeze and prediction tests, group lifecycle, no-slot observer, 200 standings and single ghost pass. |
| W1-M18 | PASS | ABI v2 loopback, actual wasm32 check and release build, dependency audit and loopback-only outbound hook test. |
| W1-M19 | PASS | 32 signed UDP entrants completed Race and nine-round Knockout, ending with 31 observers. Checked opt-in WR pace, reconnect and 199 simultaneous DNFs. |
| W1-M20 | PASS · `9054f59` | Strict build matrix, 288 passed per workspace variant, environment tests run separately, 4.08M C++ comparisons, three demos, golden CIN, five SDK drives and 154/154 final sweep. |
| W1-M21 | PASS | Six fixed 1920 × 1080 Lavapipe PNGs inspected, alpha 255 throughout, zero validation errors. See `artifacts/wave1/renders/`. |
| W1-M22 | PASS | Four signed UDP populations × 5,000 frames. Three rotations and two resumes per cell, Overtime, simultaneous events and cross-world spectating. |
| W1-M23 | PASS | Fresh profile, two local pairs, three installed launches, two native clients, verifier commands and Windows handoff above. |
| W1-M24 | PASS | Four measured workloads, including the first-launch miss and pressure losses below. |
| W1-B01 | PASS hard · **MEASURED_MISS** time stretch | `surf_4am` at 66⅔ Hz. Worst first texture 384.907 ms, worst streaming draw 1.892 ms, peak 174.78 MiB. Two passes exhausted. |
| W1-B02 | PASS baseline · MEASURED | At 32p wire p99 36.416 / 27.729 µs, expanded 57.880 / 50.302 µs. At 500p expanded 1,629.527 / 1,324.144 µs and 102.496 / 118.421 Mbps for `surf_me` / `bhop_lego2`. |
| W1-B03 | PASS · MEASURED | RTX 2060 SUPER, `surf_me` at 66⅔ Hz, 31 active ghosts in one instanced draw, 1,973.65 offscreen FPS. |
| W1-B04 | PASS · MEASURED | Three seconds of stereo WAV, 6.407 ms median. 32 runners × 32 ticks with both events and movement extensions, zero tick allocations. |

## Limits for the playtest

- **UNTESTABLE_IN_LAB** for physical 360 Hz feel, real mouse lock, audio quality and hardware hot-swap. Linux GNOME's private virtual monitor exercised relative input, focus and transfers. Windows GNU was cross-checked only. No native Windows, macOS, AArch64, Wine, QEMU or minimum-Rust execution. Windows named-pipe forwarding remains a stub.
- **Physics evidence.** The five frozen pilots use the explicit x86 SDK arithmetic fixture. Their routes were untouched. A portable raw/cooked pair agrees on every replayed command, which does not establish that the portable profile finishes those same routes. The v0.2 default-profile trial completed one of five. Unbroken POV rollouts drift across discontinuities. No official WR times or external bot recordings were supplied.
- **Visual and audio coverage.** Proxies require collision data. Some decorative scenery is absent in free mode. Santorini's windmill blades appear suspended. The `surf_me` prop import reported 35 unavailable solid model references. Independent projected decals, dynamic reflections and scripted map music are outside the implemented parity matrix. Initial WAV/MP3 ambient tracks are supported.
- **Scale.** The <50 µs gate applies to the comparable 32-player codec workload. Both expanded 32-player measurements exceeded 50 µs. The accelerated stress producer dropped optional evidence flags. The two-window software-rendered smoke recorded seven gap fills. The dedicated population soak had zero gaps. Session-key continuity after a full restart recovers an identity at spawn, without a surviving live attempt.
- **Content.** The frozen built-in catalog remains 50 bhop and 64 surf mains, leaving 40 surf mains incomplete before optional database imports. Loading 154/154 does not prove a timed course on every map. Entity warnings, obstructed spawns and raw replay outliers are retained in the measurements.

## Parking Lot

- Decorative models with no usable collision description need independently cleared art for a closer offline match.
- Sustained accelerated telemetry pressure needs a separate retention and capacity decision.
- Record native Windows, physical device and high-refresh feedback after the 48-hour playtest.
