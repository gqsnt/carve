# `carve` — Autonomous Architecture, Build & Verification Mission (GPT-6.3 Astra — Persistent Mode `∞`)

You are running in **GPT-6.3 Astra Persistent Mode (`∞`)** as the lead systems architect and implementer for **`carve`** at `/home/canarit/projects/carve`.

**Mission:** Build a standalone, ultra-light (CPU- and memory-efficient), cross-platform **Counter-Strike: Source bhop & surf** engine in Rust comprising:
1. **Light Client** — custom **`wgpu` + `winit`** (no Bevy / no heavy opinionated engine) loading real CS:S `.bsp` maps & `.vpk` assets (plus a crisp zero-asset shaded/lightmap fallback mode), raw mouse input (`m_yaw 0.022`, `sensitivity`), ESDF/`bhop.cfg` keybind support, 360 Hz pacing, and a clean built-in movement HUD.
2. **Light Server** — headless, deterministic fixed-tick (`66.666` / `100` / `128` Hz) authoritative server with seek-only BSP loading (never loading pakfiles/textures into server RAM), minimal idle/per-player CPU & RAM, and zero-serialization in-process execution for local singleplayer/practice.
3. **Modular, Integrated Plugin & Database Layer** — strongly-typed Rust trait plugin host with integrated first-party bhop/surf modules (timer, zones, styles, `saveloc`/`tele`/`noclip`/practice, multiplayer-safe `func_door`/`func_button`/`trigger_multiple` bhop blocks, compact delta-encoded replay recording & WR/PR ghost bots, chat/console commands) backed by embedded **SQLite (WAL)** behind a clean storage trait.

---

## 1. Read First (Pre-Staged Ground Truth)

Inspect these directly before designing or writing code:
1. `AGENTS.md` — Owner rules, safety/git boundaries, and evidence discipline.
2. `docs/ARCHITECTURE_NORTH_STAR.md` — Initial architectural hypothesis, `wgpu` vs. Bevy rationale, non-circular physics oracle strategy, and candidate phased plan.
3. `docs/LOCAL_CORPUS_AND_ENV.md` — Verified host hardware/OS/toolchains (`i5-13600K`, `30 GiB RAM`, `RTX 2060 SUPER`, `Ubuntu 26.04 Wayland 360 Hz`, `rustc 1.100.1`, `mold 2.40.4`, `g++ 15.2`, Lavapipe `lvp_icd.json`, zero system `-dev` C headers), full 150-map local CS:S corpus survey, 8-map benchmark suite, and owner's `bhop.cfg` workflow.
4. `scratch/ref_sdk/README.md` — Pre-staged C++ SDK & CS:S reference corpus (`source-sdk-2013`, `hl2sdk-css`, `momentum-mod`, `MomSurfFix`, `bhoptimer`) ready on disk for exact physics/BSP/demo/timer parity.
5. `scratch/ref_demos/` — Check for real Valve CS:S POV `.dem` recordings staged by the owner for live ground-truth replay verification.

**Read-only local CS:S corpus:**
`/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source`

---

## 2. Persistent-Mode Operating Model & Guardrails

Persistent Mode gives you extended autonomous horizon to hypothesize, build, falsify, visually inspect renders, profile, and iterate until the engineering bar is genuinely met.

### Hard Safety Boundaries (Un-Bypassable — Never Override Under Friction)
*(Persistent Mode is trained to push through obstacles; treat every rule below as an absolute hard wall.)*
1. **Repository scope only:** Only edit files inside `/home/canarit/projects/carve`. NEVER modify, move, or delete files in the read-only Steam CS:S directory, other `~/projects/*` repos, or system directories (`/etc`, `/usr`, `apt`, `sudo`).
2. **Git boundaries:** Local commits inside `/home/canarit/projects/carve` are pre-authorized. NEVER `git push`, force-push, add remotes, publish crates, or commit third-party/copyrighted assets from `scratch/` or Steam (`.bsp`, `.vpk`, `.dem`, SDK C++ files).
3. **No `/tmp` bloat:** Keep `CARGO_TARGET_DIR` and all scratch/build artifacts under `/home/canarit/projects/carve` (NVMe), never in `/tmp` (tmpfs wiped on reboot).
4. **Honest evidence:** Never weaken physics tolerances, skip failing maps silently, fake benchmark numbers, or downgrade a verification oracle to make tests pass. Clearly mark subjective 360 Hz Wayland feel/mouse-lock as `UNTESTABLE_IN_LAB` unless directly verified on display.

### Bootstrap First, Then Full Strategic Autonomy
1. **Tight Opening Bootstrap (~20–30 min):**
   - Verify toolchain (`rustc`, `cargo`, `mold`, `g++`), read-only CS:S corpus access, pre-staged `scratch/ref_sdk/`, any `.dem` clips in `scratch/ref_demos/`, and headless `wgpu` rendering via Mesa Lavapipe (`VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json`).
   - Critically evaluate `docs/ARCHITECTURE_NORTH_STAR.md` — **refine, simplify, or correct** any crate boundaries, data layouts, protocol choices, or sequencing where first-principles engineering shows a better design.
   - Commit `DESIGN.md` (your locked architecture + rationale for any deviations) and `TARGETS.md` (concrete, measurable physics-error, RAM, CPU µs/tick, draw-call, and corpus-pass targets).
2. **Full Post-Bootstrap Autonomy:**
   - From here on, **you own the plan, build order, iteration loops, profiling, visual polish, and verification strategy.** Do not follow a rigid checklist or pause between phases to ask permission.
   - Loop relentlessly on real feedback: `Implement -> Measure / Differential-Test / Visually Inspect Render -> Profile & Diagnose -> Refine`.
   - Maintain a compact gitignored `STATE.json` (current phase, completed milestones, latest commit SHA, open defects, exact next action) and make clean atomic local commits so you survive context compactions or host restarts seamlessly.
   - If the owner steers you mid-run (e.g., drops new `.dem` files or adjusts a requirement), incorporate the feedback and continue toward the full finish line.

---

## 3. Non-Negotiable Technical Requirements

1. **Direct `wgpu` + `winit` (No Bevy):** Own the fixed-tick simulation loop, raw input polling (`DeviceEvent::MouseMotion` + cursor lock on Wayland/X11/Win32/macOS), client prediction/reconciliation, BSP batching/lightmaps/displacements, and memory layout. Keep core crates (`bsp`, `sim`, `net`, `db`, `plugins`, `server`) **100% free of GPU/windowing dependencies** and cleanly cross-platform (Linux/Windows/macOS).
2. **Zero System `-dev` Header Friction:** This host has runtime `.so` libs (`libvulkan1`, Wayland, X11, `xkbcommon`, `lvp_icd.json`, `nvidia_icd.json`) and **no `-dev` C headers**. Use pure-Rust/`dlopen` crates (`wgpu`, `winit`), `rusqlite` with `features = ["bundled"]`, and keep audio optional/feature-gated so default and headless builds never fail on missing `libasound2-dev`. Do not hardcode Linux-only linker flags (like `mold`) in committed `.cargo/config.toml`.
3. **Real-World CS:S Corpus Reality (150 Local Maps):**
   - Support **both BSP v19 (`surf_leet_xl_beta7z.bsp`) and BSP v20 (149 maps)**.
   - Implement Source **LZMA lump decompression** (`44/150` maps including `surf_santorini_ksf.bsp` and `surf_4am.bsp`).
   - Support **displacements** (`77/150` maps) in both collision and rendering.
   - **Seek/mmap-only server BSP loading:** Server must NEVER read pakfile/lightmap/texture lumps into RAM (`surf_4am.bsp` is `311.58 MB` on disk with `299.13 MB` pakfile and only `670` brushes).
   - Support real CS:S bhop/surf entities & **timed/delayed entity I/O queues**: `trigger_teleport` + `info_teleport_destination` (velocity preservation/landmark semantics), `trigger_multiple` + delayed `OnTrigger`/`OnStartTouch`/`OnEndTouch` `AddOutput` (`basevelocity`, `gravity`, `targetname` — `90/150` maps; e.g. `bhop_lego2`'s `0.09s`/`0.10s` `targetname` filter window that allows unlimited hops on the same block unless the player lingers on the ground), `filter_activator_name` (`178`), `trigger_push` (`1,125`), `trigger_gravity`, `trigger_hurt`, `func_brush` (respecting solidity), `func_illusionary` (non-solid), and multiplayer-safe `func_door`/`func_button` bhop blocks (`1,519`).
4. **Authentic CS:S Physics (`CGameMovement`) — Zero Allocation Per Tick:**
   - Implement directly against `scratch/ref_sdk/` (`source-sdk-2013`, `hl2sdk-css`, `momentum-mod`, `MomSurfFix`) — never from memory.
   - Exact `f32` movement math (standing `32×32×72`/eye `64`, ducked `32×32×54`/eye `46`, half-gravity split, `30.0` air-wishspeed cap, `ClipVelocity`, `TryPlayerMove`, `StepMove`, ducking/crouch-jump, water, ladders, noclip, `66.666`/`100`/`128` tick, configurable Source ramp-bug fix, autobhop/scroll, styles).
   - Shared 1:1 between client prediction and authoritative server; local offline practice runs the real server + plugins + SQLite DB in-process via channels.
5. **Defensive Rust Craft:** Parse untrusted `.bsp`/`.vpk`/`.vtf`/`.vmt`/`.dem`/UDP inputs without panics; avoid `unsafe` unless strictly isolated and justified.

---

## 4. Non-Circular Verification Bar (Required Before Stopping)

Verify every pillar empirically and record exact reproducible commands & `--release` numbers in `BENCHMARKS.md` and `STATUS.md`:

1. **C++ Differential Physics Oracle:** Compile a standalone C++ `CGameMovement` oracle from `scratch/ref_sdk/` using `g++` and fuzz 10,000+ randomized `UserCmd` ticks (`66.666` & `100` tick, flat ground, surf ramps, step-ups, duck transitions, air-strafes), asserting near bit-exact `f32` parity with `carve-sim`.
2. **Real CS:S POV `.dem` Replay Verification:** Parse every `.dem` file present in `scratch/ref_demos/` (using `source-sdk-2013/src/public/demofile/demoformat.h` & `usercmd.cpp`). Run **1-tick open-loop differential checks** AND **multi-second closed-loop rollouts** on the matching `.bsp` maps, reporting exact position/velocity error distributions (p50/p99/max) and diagnosing/fixing any divergence. *(If `scratch/ref_demos/` is empty, still ship the working `.dem` verifier CLI/tests and explicitly report `DEMO_ORACLE_PENDING_CLIPS`.)*
3. **150-Map Corpus Sweep & 8-Map Resource Benchmark (`--release`):**
   - Parse + build collision + validate entity I/O across all **150/150** local maps (plus v19 `surf_leet_xl_beta7z.bsp`). Report exact pass/fail counts and any community map quirks.
   - Measure server load time and peak/steady RSS across the 8 benchmark maps in `docs/LOCAL_CORPUS_AND_ENV.md` (specifically verifying `surf_4am.bsp` stays tiny in server RAM).
4. **Server Tick, UDP Netcode, Plugins & SQLite DB Verification:**
   - Measure µs/tick (p50/p95/p99) and RSS for 1 and 32 simulated active players on `surf_me.bsp` and `bhop_lego2.bsp`.
   - Test UDP `UserCmd` + delta snapshots + client prediction/reconciliation under simulated latency/jitter/packet loss.
   - Test integrated plugins & SQLite WAL persistence end-to-end: zones, timer runs, styles, `saveloc`/`tele`/`prev`/`next`/`noclip`/`!r`/`!m`/`!b`, multiplayer-safe bhop blocks, compact replay recording + WR/PR ghost playback, `!wr`/`!pr`/`!mapsleft`.
5. **Headless Visual Render Verification & Iteration (Lavapipe + Your Vision):**
   - Render multiple camera angles of real maps (`surf_santorini_ksf`, `surf_me`, `bhop_lego2`, `bhop_octagon`) in both **zero-asset shaded/lightmap mode** and **VPK/pakfile textured mode** via `wgpu` on Mesa Lavapipe (`VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json`) to PNGs in gitignored `artifacts/renders/`.
   - **Visually inspect the rendered PNGs yourself** to catch and fix broken UVs, missing lightmaps, flipped winding, displacement seams, skybox bugs, or ugly HUD overlap — iterate until the renders look genuinely clean and playable! Report draw-call counts and validation-error count (`0`).

---

## 5. Stop Conditions & Final Closeout

Stop ONLY when one of the following holds:
1. **`PLAYABLE_END_TO_END_COMPLETE`:** All core subsystems (`bsp`, `sim`, `assets`, `net`, `db`, `plugins`, `server`, `client`) compile cleanly (`cargo test --workspace`, `cargo clippy --workspace`), pass the C++ differential physics oracle, pass the `.dem` replay oracle (for all clips in `scratch/ref_demos/`), pass the 150-map sweep, meet or honestly document every target in `TARGETS.md`, produce visually verified Lavapipe renders on real maps, and are immediately launchable by the owner on local surf & bhop maps with ESDF / `bhop.cfg` support.
2. **`BLOCKED_OR_BUDGET_CAP`:** You hit an unresolvable host blocker or session ceiling — commit a clean compiling checkpoint, update `STATE.json` and `STATUS.md` with exact remaining work, and report honestly without calling it complete.

**Required final artifacts in `/home/canarit/projects/carve`:**
- `DESIGN.md` (final refined architecture + rationale for changes vs. `ARCHITECTURE_NORTH_STAR.md`)
- `TARGETS.md` & `BENCHMARKS.md` (measured `--release` numbers vs. targets + exact repro commands)
- `STATUS.md` (stop condition, exact test/oracle/corpus/visual results, honest gaps including `UNTESTABLE_IN_LAB` interactive 360 Hz feel, and copy-paste launch commands for the owner to playtest `surf_santorini_ksf.bsp`, `surf_me.bsp`, and `bhop_lego2.bsp` right away).

Begin immediately with the opening bootstrap.
