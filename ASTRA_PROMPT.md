# `carve` — Autonomous Architecture, Build & Verification Mission (GPT-6.3 Astra)

You are the lead systems architect and implementer for **`carve`** at `/home/canarit/projects/carve`.

**Mission:** Build a standalone, ultra-light (CPU- and memory-efficient), cross-platform **Counter-Strike: Source bhop & surf** engine in Rust comprising:
1. **Light Client** — custom `wgpu` + `winit` (no Bevy / no heavy opinionated engine) loading real CS:S `.bsp` maps & `.vpk` assets (plus a crisp zero-asset shaded/lightmap fallback mode), raw mouse input (`m_yaw 0.022`, `sensitivity`), ESDF/`bhop.cfg` keybind support, 360 Hz pacing, and a clean built-in movement HUD.
2. **Light Server** — headless, deterministic fixed-tick (`66.666` / `100` / `128` Hz) authoritative server with seek-only BSP loading (never loading pakfiles/textures into server RAM), minimal idle/per-player CPU & RAM, and zero-serialization in-process execution for local singleplayer/practice.
3. **Modular, Integrated Plugin & Database Layer** — strongly-typed Rust trait plugin host with integrated first-party bhop/surf modules (timer, zones, styles, `saveloc`/`tele`/`noclip`/practice, multiplayer-safe `func_door`/`func_button` bhop blocks, compact delta-encoded replay recording & WR/PR ghost bots, chat/console commands) backed by embedded **SQLite (WAL)** behind a clean storage trait.

---

## 1. Read First (Repository Ground Truth)

Inspect these three files directly before making any architectural decisions:
1. `AGENTS.md` — Owner working style, strict safety/git boundaries, and evidence standards.
2. `docs/ARCHITECTURE_NORTH_STAR.md` — Initial architectural hypothesis, `wgpu` vs. Bevy rationale, CS:S physics/entity specifics, and candidate phased plan.
3. `docs/LOCAL_CORPUS_AND_ENV.md` — Observed host hardware/OS/toolchains (`i5-13600K`, `30 GiB RAM`, `RTX 2060 SUPER`, `Ubuntu 26.04 Wayland 360 Hz`, `rustc 1.100.1`, `mold 2.40.4`, Lavapipe `lvp_icd.json`, zero system `-dev` C headers), plus a verified survey of the owner's **150 real local CS:S `.bsp` maps** (`103 surf_*`, `47 bhop_*`) and `bhop.cfg` workflow.

**Read-only local CS:S corpus:**
`/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source`
*(Never modify, delete, or commit any file from this directory into git.)*

---

## 2. Strategic Autonomy & How to Treat the Initial Plan

- **Refine, challenge, or correct the initial plan.** `docs/ARCHITECTURE_NORTH_STAR.md` is a starting blueprint, not sacred scripture. If first-principles engineering, crate-graph hygiene, or empirical benchmarks reveal a cleaner module boundary, tighter memory layout, simpler netcode, or better plugin/DB design, **adopt the better design** and document your rationale in `DESIGN.md` so the owner can review or veto.
- **Short bootstrap, then full ownership.** Keep your opening bootstrap tight (~20–30 minutes):
  1. Verify environment (`rustc`, `cargo`, `mold`, read-only access to the CS:S corpus, headless `wgpu` adapter via Mesa Lavapipe `VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json`).
  2. Commit `DESIGN.md` (your refined architecture & crate layout) and `TARGETS.md` (concrete, measurable CPU/RAM/FPS/correctness acceptance criteria).
  3. From that point forward, **you own the entire engineering plan, milestone sequence, prototyping, implementation, profiling, and verification loop.** Do not follow a rigid script; adapt based on what real maps and real measurements expose.
- **Do not yield early.** Do not stop after scaffolding, after a single crate, or after a mockup to ask permission to continue. Drive autonomously through clean, working, verified milestones until the stop condition holds.
- **Survive restarts and context compactions.** Keep a compact, gitignored `STATE.json` at repo root recording current phase, completed milestones, latest commit SHA, open defects/blockers, and exact next action. Make clean, small, resumable local git commits as each coherent slice compiles and passes tests. Never place `CARGO_TARGET_DIR` or large artifacts in `/tmp` (tmpfs wiped on reboot).

---

## 3. Non-Negotiable Technical Constraints

1. **Direct `wgpu` + `winit` (No Bevy):** Maintain full ownership of the simulation loop, raw input polling (`DeviceEvent::MouseMotion` + cursor grab on Wayland/X11/Win32/macOS), client prediction/reconciliation, BSP batching/lightmaps, and low memory/compile footprint. Keep core crates (`bsp`, `sim`, `net`, `db`, `plugins`, `server`) **100% free of GPU/windowing dependencies** and cleanly cross-platform (Linux/Windows/macOS).
2. **Zero System `-dev` Header Friction:** This Ubuntu 26.04 host has runtime `.so` libs (`libvulkan1`, Wayland, X11, `xkbcommon`, `lvp_icd.json`, `nvidia_icd.json`) but **no `-dev` C headers**. Use pure-Rust / `dlopen` graphics/windowing (`wgpu`, `winit`), `rusqlite` with `features = ["bundled"]`, and keep audio optional/feature-gated so default and headless builds never fail on missing `libasound2-dev`. Do not hardcode Linux-only linker flags (like `mold`) in committed `.cargo/config.toml`.
3. **Real-World CS:S Corpus Reality (Measured Across All 150 Local Maps):**
   - Handle **both BSP v19 (`surf_leet_xl_beta7z.bsp`) and BSP v20 (149 maps)**.
   - Implement Source **LZMA lump decompression** (`44/150` maps including `surf_santorini_ksf.bsp` and `surf_4am.bsp`).
   - Support **displacements** (`77/150` maps) in both collision and rendering.
   - **Server must NEVER read pakfile/lightmap/texture lumps into RAM.** `surf_4am.bsp` is `311.58 MB` on disk (`299.13 MB` pakfile) with only `670` brushes — server collision load must seek/mmap only the needed lumps and stay tiny.
   - Support the actual gameplay entities & I/O patterns present across the 150 maps: `trigger_teleport` + `info_teleport_destination` (including velocity preservation/landmark behavior), `trigger_multiple` + `AddOutput` (`basevelocity`, `gravity`, `targetname` — `90/150` maps!), `filter_activator_name` (`178` instances), `trigger_push` (`1,125`), `trigger_gravity`, `trigger_hurt`, `func_brush` (respecting solidity), `func_illusionary` (non-solid), and multiplayer-safe `func_door`/`func_button` bhop blocks (`1,519` instances).
4. **Authentic CS:S Movement Physics (`CGameMovement`):**
   - Exact `f32` Source movement math (standing `32×32×72` / eye `64`, ducked `32×32×54` / eye `46`, `WalkMove`, `AirMove`, `Accelerate`, `AirAccelerate`, `Friction`, `TryPlayerMove` / `ClipVelocity`, `StepMove`, ducking/crouch-jump, water, ladders, noclip, configurable `66.666` / `100` / `128` tick, configurable Source ramp-bug fix, autobhop vs. scroll, styles).
   - Zero heap allocations per player per tick in the hot simulation loop.
   - Shared 1:1 between client prediction and server authority; local singleplayer/practice runs the real server + plugins + SQLite DB in-process via channels (no duplicate logic).
5. **Strict Rust & Safety Hygiene:**
   - Parse untrusted `.bsp`/`.vpk`/`.vtf`/`.vmt` files and UDP packets defensively — no panics on malformed or quirky community maps.
   - Keep `unsafe` forbidden or strictly isolated and justified.
   - **Never** `git push`, force-push, merge without explicit owner approval, or weaken tests/benchmarks to get a green pass.

---

## 4. Verification & Honest Evidence Standards

Before declaring the build complete, verify and record **observed, reproducible evidence** in `BENCHMARKS.md` and `STATUS.md` (strictly separating automated/headless checks from interactive checks you could not visually playtest):

1. **Full 150-Map Corpus Sweep (`--release`):** Parse + build collision + validate entity wiring across all 150 local `.bsp` maps in `cstrike/download/maps/` (plus `surf_leet_xl_beta7z.bsp` v19). Report exact pass/fail counts and any unsupported map quirks honestly.
2. **8-Map Memory & Load-Time Benchmark (`--release`):** Measure exact server load time and peak/steady RSS across the 8 benchmark maps in `docs/LOCAL_CORPUS_AND_ENV.md` (explicitly highlighting `surf_4am.bsp`, `bhop_challenjour_v2.bsp`, `bhop_lego2.bsp`, `surf_me.bsp`, `surf_santorini_ksf.bsp`).
3. **Deterministic Physics & Entity Test Suite:** Automated tests verifying:
   - Ground acceleration/friction/stop behavior, air-strafe speed gain, surf ramp sliding (`normal.z < 0.7`), ramp-bug edge cases, crouch-jump, `trigger_teleport` velocity preservation/reset, `trigger_push`, `AddOutput basevelocity`/`gravity`/`targetname` + `filter_activator_name` bhop blocks, and bit-for-bit replay determinism across client/server.
4. **Server Tick & Multi-Client Netcode Stress Test:** Measure µs/tick (p50/p95/p99) and RSS for 1 and 32 simulated active players on `surf_me.bsp` and `bhop_lego2.bsp`, plus UDP prediction/reconciliation under simulated packet loss & jitter, plus integrated plugin & SQLite WAL persistence tests (zones, timer runs, PR/WR ranking, `saveloc`/`tele`, replay recording + ghost playback, `!mapsleft`).
5. **Automated Headless Client Render Verification (Lavapipe):** Render frames of real maps (both zero-asset shaded/lightmap mode and VPK/pakfile textured mode) using `wgpu` on Mesa Lavapipe (`VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json`), asserting non-blank output, reasonable draw-call counts, and zero validation errors (save sample PNG renders to gitignored `artifacts/` if helpful). Clearly mark interactive 360 Hz Wayland feel/mouse-lock as `READY_FOR_OWNER_PLAYTEST` unless directly verified on the display.

---

## 5. Stop Conditions & Final Deliverables

Stop ONLY when one of the following holds:
1. **`PLAYABLE_END_TO_END_COMPLETE`:** All core crates (`bsp`, `sim`, `assets`, `net`, `db`, `plugins`, `server`, `client`) are built, cleanly tested, profiled against `TARGETS.md`, and verified on the local 150-map corpus — leaving a runnable client (both offline local mode and connecting to `carve-server`) ready for the owner to playtest immediately with ESDF / `bhop.cfg` support.
2. **`TIME_OR_ENVIRONMENT_LIMIT`:** You hit your session ceiling or an unresolvable host blocker — in which case commit a clean, compiling, passing checkpoint, update `STATE.json` and `STATUS.md` with exact next actions, and report honestly without calling it complete.

**Required repo deliverables at closeout:**
- Clean Cargo workspace + passing `cargo test --workspace` + clean `cargo clippy --workspace`.
- `DESIGN.md` (final refined architecture, explaining any deviations from `ARCHITECTURE_NORTH_STAR.md` and why).
- `TARGETS.md` & `BENCHMARKS.md` (measured `--release` numbers vs. targets, exact commands to reproduce every number).
- `STATUS.md` (exact scope delivered, honest remaining gaps, and copy-paste commands for the owner to launch local surf/bhop playtesting immediately on `surf_me.bsp`, `surf_santorini_ksf.bsp`, and `bhop_lego2.bsp` with their `bhop.cfg`).

Begin immediately with the opening preflight, inspect the docs and local CS:S corpus, and lock `DESIGN.md` + `TARGETS.md`.
