# `carve` — Architecture North Star & Initial Plan

> **Note to implementing agent (GPT-6.3 Astra):** This document captures the owner's vision, hard constraints, and a first-principles starting architecture. Treat the crate decomposition, protocol details, and phased roadmap as a **strong starting hypothesis — NOT rigid dogma**. If deeper technical analysis or empirical profiling reveals a cleaner, lighter, or faster design, refine or correct it and document why in `DESIGN.md`.

---

## 1. Mission & Problem Statement

Build **`carve`**, a standalone, ultra-light (CPU- and memory-efficient), cross-platform **Counter-Strike: Source bhop & surf** game engine in Rust consisting of:
1. **Light Client** — loads real CS:S `.bsp` maps and `.vpk` assets directly, delivers authentic CS:S movement feel at 360+ FPS with low RAM/VRAM footprint, crisp raw input, and a clean native movement HUD.
2. **Light Server** — headless, authoritative, fixed-tick (`66.666` / `100` / `128` Hz) server with negligible idle/per-player CPU and RAM (and zero-serialization in-process execution for local practice/listen mode).
3. **Modular, Integrated Plugin & Database Layer** — replaces the fragile SRCDS + Metamod + SourceMod + 30 SourcePawn plugins + external MySQL stack with a clean Rust trait-based plugin host, integrated first-party bhop/surf modules (timer, zones, styles, saveloc/practice, multiplayer-safe bhop platforms, replay bots), and an embedded SQLite (WAL) database behind a storage trait.

### Explicit Scope Boundaries
- **Standalone native protocol:** `carve` speaks its own lean UDP protocol between `carve-client` and `carve-server`. It does **not** implement Valve's legacy HL2/Source netcode or connect to VAC-secured CS:S servers.
- **Real CS:S content compatibility:** `carve` **does** natively load existing CS:S `.bsp` (v19/v20, including LZMA lumps, displacements, embedded pakfiles, and gameplay entities/I/O) and `.vpk`/`.vmt`/`.vtf` assets from a user's existing CS:S installation — while also running cleanly in a **zero-asset / shaded lightmap fallback mode** when no VPKs are pointed at.
- **No combat bloat:** No guns/shooting/hitreg/grenades/bots/buy-menus/economy. Every cycle and byte serves **surf, bhop, timing, practice, replays, and multiplayer presence**.

---

## 2. Why Direct `wgpu` + `winit` Over Bevy

This was an explicit architectural decision aligned with the owner's requirements (*"full control / custom, not in an opinionated framework"*):

1. **Exact loop & latency control:** CS:S bhop/surf lives or dies by exact fixed-tick movement (`66.666`/`100` Hz), sub-frame raw mouse sampling (`m_yaw 0.022`), deterministic client-side prediction & reconciliation, and clean 360 Hz frame pacing (`Mailbox`/`Immediate`). Direct `wgpu` + `winit` gives total ownership of the main loop instead of fighting Bevy's ECS `Schedule` / `FixedUpdate` / `ExtractSchedule`.
2. **CPU & RAM footprint:** `carve-server` links zero graphics/ECS code and can run in single-digit MBs of RAM and tens of microseconds per tick. `carve-client` allocates flat contiguous buffers for static BSP batches + lightmap atlas + PVS bitsets instead of carrying Bevy's ECS archetypes, reflection, asset server, and multi-hundred-MB baseline.
3. **Renderer fit for Source BSPs:** CS:S maps are static lightmapped brushes + displacements + skybox + static props + simple alpha/water — not modern PBR glTF scenes. A purpose-built `wgpu` renderer (~1–1.5k LOC) batches a map into a small number of draw calls, uploads BC1/BC3/DXT `.vtf` textures directly to VRAM without RGBA8 expansion, and supports Valve's lightmaps and `WorldVertexTransition` blending cleanly.
4. **Identical cross-platform reach:** Bevy itself renders on `wgpu` + `winit`. Using them directly gives Vulkan (Linux/Windows), DX12 (Windows), Metal (macOS), and Wayland/X11/Win32/AppKit with zero framework bloat, faster compiles, and zero system `-dev` header dependencies on Linux.
5. **Headless GPU testing:** On this host, `wgpu` runs against Mesa Lavapipe (`lvp_icd.json`) for deterministic headless render smoke tests and against the RTX 2060 SUPER (`nvidia_icd.json`) for real 360 Hz benchmarking.

---

## 3. Core Engineering Invariants & Resource Targets

Concrete initial targets (refine in `TARGETS.md` once measured on the 8-map suite):
- **Physics parity:** Movement feels indistinguishable from real CS:S surf & bhop servers (not sluggish vanilla CS:S with landing stamina!).
  - Exact Valve `CGameMovement` equations (`f32`) verified against `scratch/ref_sdk/`: standing hull `(-16,-16,0)..(16,16,72)` (eye `64`), ducked hull `(-16,-16,0)..(16,16,54)` (eye `46`), `sv_gravity 800`, `sv_friction 4`, `sv_stepsize 18`, surf walkable slope normal threshold `0.7`, `ClipVelocity` overbounce `1.0`, `TryPlayerMove`, crouch-jump & ducking transitions, water/noclip/ladder movement.
  - **Built-in official CS:S server physics presets (first-class, zero external plugins needed):**
    - **`ksf_surf_66` (KSF Surf):** `66.666` tick (`dt = 0.015`), `sv_airaccelerate 150`, `sv_accelerate 10`, `sv_friction 4`, `sv_stopspeed 100`, `sv_gravity 800`, `sv_maxvelocity 3500` (configurable), `runspeed 250` (knife), `easybhop` (`m_flStamina = 0.0`), `MomSurfFix` ramp-bug fix enabled.
    - **`sourcejump_bhop_100` (SourceJump / Shavit Bhop):** `100` tick (`dt = 0.010`), `sv_airaccelerate 1000`, `sv_accelerate 5`, `sv_friction 4`, `sv_stopspeed 75`, `sv_gravity 800`, `sv_maxvelocity 10000` (or uncapped), `runspeed 260` (Shavit default style runspeed; configurable `250`/`260`), **`easybhop` (`m_flStamina = 0.0` — removes CS:S's hardcoded landing slowdown!)**, **`autobhop` (Shavit `oldbuttons &= ~IN_JUMP` tick-exact jump while holding jump)**, plus Scroll/SW/HSW/W-Only/Low-Grav style modifiers.
    - **`vanilla_css` (optional debug/oracle mode):** Keeps CS:S `m_flStamina` + vanilla `TryPlayerMove` toggleable so differential validation can match both vanilla Valve servers and KSF/SourceJump servers.
  - Zero heap allocations inside the per-tick simulation hot path.
- **Server efficiency:**
  - **Seek/mmap-only BSP loading** — never read pakfile/lightmap/texture lumps on the server. Loading `surf_4am.bsp` (311.6 MB on disk, 299.1 MB pakfile, 670 brushes) should take `< 25 ms` and `< 16 MB` RAM.
  - Tick cost target: `< 200 µs/tick` for 32 simulated players on a complex map (`surf_me` / `bhop_lego2`) in `--release` on the i5-13600K; idle server CPU near `0%` and RSS `< 32 MB`.
- **Client efficiency:**
  - Startup + map load in well under a second on typical maps; low RAM/VRAM via lazy pakfile/VPK reads and direct BC1/BC3 compressed GPU texture upload.
  - Sustained **360+ FPS** with flat frame times on RTX 2060 SUPER at 1080p on `surf_me` / `bhop_lego2` / `surf_santorini_ksf`, raw mouse input on Wayland (`DeviceEvent::MouseMotion` + locked cursor), zero motion blur.
- **Corpus resilience:**
  - Parse + build collision cleanly across **all 150/150** local community `.bsp` maps without panicking (handling v19, v20, LZMA lumps, displacements, and messy community entities).

---

## 4. Candidate Workspace Architecture (Refine Freely)

A lean, composable Cargo workspace where the server never touches GPU crates and the simulation is shared 1:1:

```text
carve/
  crates/
    carve-bsp/       # Zero-copy/seek BSP v19/v20 reader, LZMA lump decompression, collision tree
                     # (brushes, planes, nodes, leaves, displacements), entity lump + I/O parser
    carve-sim/       # Pure deterministic CS:S CGameMovement physics, TracePlayerBBox, hull sweeps,
                     # triggers/teleports/push/gravity/bhop-blocks, styles, UserCmd, PlayerState
    carve-assets/    # Client-only: lazy VPK + BSP pakfile ZIP reader, VMT material parser,
                     # VTF texture decoder (preserving BC1/BC3/DXT directly for GPU upload)
    carve-net/       # Minimal custom UDP transport, bitpacked UserCmds, delta snapshots,
                     # client prediction/reconciliation buffer, interpolation; plus in-process local link
    carve-db/        # Storage trait + integrated SQLite (WAL, rusqlite bundled) implementation:
                     # players, maps, zones, records (PR/WR/stage/bonus), replays metadata, map completion
    carve-plugins/   # Clean Rust trait plugin host + integrated first-party modules:
                     #   - timer & zones (start/end/stage/cp/bonus, linear & staged, antiprespeed)
                     #   - styles (Normal, Auto/Scroll, SW, HSW, W-Only)
                     #   - practice (saveloc stack, tele, prev/next, noclip, restart, main/bonus)
                     #   - bhop_blocks (multiplayer-safe func_door/func_button/trigger_multiple)
                     #   - replays (compact delta tick stream recording + WR/PR ghost bots)
                     #   - commands/chat (!r, !m, !b, !noclip, !saveloc, !tele, !wr, !pr, !mapsleft, !style)
    carve-server/    # Headless authoritative server binary + embeddable library for local listen mode
    carve-client/    # Native wgpu + winit client binary: custom BSP/displacement/lightmap renderer,
                     # PVS/frustum culling, raw mouse + ESDF/CS:S cfg binds, built-in movement HUD/console
```

*You may collapse or reshape crates if fewer boundaries are cleaner (for example, keeping `carve-plugins` lean or splitting `carve-render` out of `carve-client` for headless Lavapipe render tests).*

---

## 5. Key Domain Details (CS:S Bhop & Surf Specifics Not to Miss)

1. **BSP Collision & Displacements:**
   - Brush collision uses BSP nodes/leaves + brush planes expanded by player AABB half-extents (classic Quake/Source `ClipBoxToBrush` / `TraceRay` against bevel planes). Verify both `CONTENTS_SOLID`, `CONTENTS_PLAYERCLIP`, `CONTENTS_WATER`, and `CONTENTS_LADDER` (`SURF_NODRAW` brushes can still be solid `clip` brushes — do **not** drop non-rendered brushes from collision!).
   - Displacements (77/150 maps) form subdivided triangle grids (`power` 2/3/4 → 5×5, 9×9, 17×17 verts) and need an AABB/BVH hull sweep (`TracePlayerBBox` vs. triangles) with exact surface normal reporting so surf ramps built on displacements slide smoothly.
2. **Real CS:S Map Entities & I/O (Measured in Corpus):**
   - `trigger_teleport` + `info_teleport_destination` (handle landmark offsets and velocity preservation/reset flags accurately — surf maps depend on `trigger_teleport` preserving or clearing velocity per spawnflags/map behavior!).
   - `trigger_multiple` + `OnStartTouch`/`OnTrigger`/`OnEndTouch` + **timed/delayed entity I/O queues** (`delay` in seconds!) + `AddOutput` (`basevelocity`, `gravity`, `targetname`) + `filter_activator_name` (used in 90/150 maps). For example, `bhop_lego2` implements modern multi-hop bhop blocks via `OnTrigger -> !activator,AddOutput,targetname activator,0.09,-1` and `targetname default,0.1,-1` paired with a `filter_activator`-gated `trigger_teleport`: players can jump **any number of times on the same block** as long as they jump before the `~0.09s` ground-linger delay expires, and only get teleported if they stay grounded too long! Accurate delayed I/O scheduling is therefore mandatory.
   - `trigger_push` (impulse vs. continuous push directions/speeds), `trigger_gravity`, `trigger_hurt` (reset/teleport or ignore in timer mode).
   - `func_door` / `func_button` (1,519 instances across corpus): in multiplayer bhop, moving/triggering platforms should support **per-player / non-blocking** semantics (just like Shavit/bhoptimer's `mpbhop`) so one player stepping on a bhop block never ruins another player's run!
   - `func_brush` (check `Solidity` keyvalue: toggle/never-solid/always-solid) vs. `func_illusionary` (always non-solid).
3. **Multiplayer & Local Mode Unity:**
   - Singleplayer / offline practice should run the **exact same `carve-server` + `carve-plugins` + `carve-db`** in-process over bounded Rust channels (`LocalTransport`), so `!r`, `saveloc`, zones, timer, WR/PR persistence, and replay bots all work identically offline and on dedicated servers.
4. **Plugin Ergonomics:**
   - Prefer **zero-overhead, strongly-typed Rust trait plugins** compiled cleanly into `carve-server` via a `PluginRegistry` (event hooks: `on_tick`, `on_player_move`, `on_zone_transition`, `on_teleport`, `on_command`, `on_run_complete` + command registration + plugin-scoped DB/state access) over embedding a slow scripting VM upfront. Keep the hook interface clean enough that dynamic/WASM plugins could be added later *only if* a real need arises.

---

## 6. Non-Circular Physics Validation Strategy (Do Not Grade Your Own Homework)

Self-authored unit tests alone cannot prove CS:S movement fidelity — an agent writing both the physics and its unit tests from memory will silently bake the same subtle mistakes into both. Validate `carve-sim` through three escalating layers:

1. **C++ Differential `f32` Oracle (`scratch/ref_sdk/`):**
   - Never implement Source movement constants or formulas from memory. Cross-check every line against `source-sdk-2013/src/game/shared/gamemovement.cpp`, `hl2sdk-css/game/shared/gamemovement.cpp`, `momentum-mod/.../mom_gamemovement.cpp`, and `MomSurfFix`.
   - Build a small standalone C++ differential oracle harness (`g++`) running the reference `CGameMovement` equations on synthetic planes/ramps/steps/duck transitions across 10,000+ randomized `UserCmd` ticks (`66.666` and `100` tick), asserting near bit-exact `f32` parity with `carve-sim`.
2. **Real CS:S POV `.dem` Replay Oracle (`scratch/ref_demos/`):**
   - Parse real CS:S POV `.dem` clips recorded by the owner on local `.bsp` maps (exact `HL2DEMO` format in `source-sdk-2013/src/public/demofile/demoformat.h` + `usercmd.cpp`).
   - Run **1-tick open-loop differential checks** (reset state to Valve's recorded tick `t`, step 1 tick with Valve's `UserCmd[t]`, report max/p99 `|pos_err|` and `|vel_err|`) AND **multi-second closed-loop rollouts** on the actual `.bsp` (testing BSP brush/displacement tracing, surf ramps, `trigger_teleport`, `trigger_push`, `AddOutput basevelocity`, and `trigger_multiple`/`filter_activator_name` bhop blocks simultaneously!).
   - If `scratch/ref_demos/` is empty at bootstrap, build the `.dem` replay verifier against `demoformat.h`/`usercmd.cpp` and flag `DEMO_ORACLE_PENDING_CLIPS` honestly in `STATUS.md` — never claim real-CS:S `.dem` parity without running on actual `.dem` files.
3. **Regression Suite + Owner Muscle-Memory Gate:**
   - Freeze fast deterministic regression tests for jump height, crouch-jump clearance, air-strafe gain (66 vs. 100 tick), surf ramp-bug seam recovery (vanilla vs. ramp-fix), entity I/O, and bit-for-bit client/server determinism.
   - Explicitly classify subjective *"feels indistinguishable from CS:S at 360 Hz"* as `UNTESTABLE_IN_LAB` until the owner personally playtests on their monitor/mouse.

---

## 7. High-Level Phased Roadmap (Initial Plan — Refine After Bootstrap)

- **Phase 0 — Bootstrap & Architectural Lock:**
  - Verify toolchain/Lavapipe/corpus access, refine this blueprint into a crisp `DESIGN.md` + `TARGETS.md` (documenting any improvements/corrections you make), and stand up the Cargo workspace.
- **Phase 1 — Corpus-Proven BSP + Exact CS:S Movement Core (`carve-bsp`, `carve-sim`):**
  - Seek/mmap BSP v19/v20 loader with LZMA decompression, brush/plane/displacement collision, entity + I/O parser.
  - Validate **150/150** local maps parse & build collision without panics, plus memory/time benchmarks on the 8-map suite (proving `surf_4am.bsp` loads collision in tiny RAM without touching its 299 MB pakfile).
  - Implement exact CS:S `CGameMovement` physics + ramp-bug fix + trigger/teleport/push/bhop-block simulation with a deterministic physics test suite (strafe gain, surf ramp sliding, crouch-jump, `basevelocity` boosters, 66 vs. 100 tick determinism).
- **Phase 2 — Lean Native Client (`carve-assets`, `carve-client`):**
  - Custom `wgpu` + `winit` BSP/displacement/lightmap renderer with frustum/PVS culling, BC1/BC3 VPK + embedded pakfile texture loading, plus crisp zero-asset shaded fallback mode.
  - Wayland/X11 raw mouse input (`m_yaw 0.022`, `sensitivity`), ESDF / `bhop.cfg` keybind support, 360 Hz frame pacing, native movement HUD (speed, sync, timer, splits, key overlay, saveloc state, debug console).
  - Verify headless rendering on Mesa Lavapipe (automated screenshot/frame smoke tests on real maps) and interactive playability/FPS benchmarks on RTX 2060 SUPER.
- **Phase 3 — Authoritative Server, Lean UDP Netcode, Integrated Plugins & SQLite DB (`carve-net`, `carve-server`, `carve-plugins`, `carve-db`):**
  - Headless dedicated server + in-process local transport; compact UDP `UserCmd` + delta snapshots + client prediction/reconciliation + remote player/ghost interpolation.
  - Integrated core plugins: Zones & Timer (with in-game zone creation + Shavit/SurfTimer zone import), Styles, Practice (`saveloc`/`tele`/`prev`/`next`/`noclip`/`!r`/`!m`/`!b`), multiplayer-safe bhop blocks, Replay recording + ghost playback, `!mapsleft` / `!wr` / `!pr`.
  - Embedded SQLite WAL DB behind a clean storage trait.
  - Multi-client stress & latency/reconciliation tests + full CPU/RAM/FPS benchmark report.
- **Phase 4 — Hardening, Profiling & Polish:**
  - Profile real hotspots (flamegraph / timing histograms), eliminate unnecessary allocations/draw calls, verify clean cross-platform build hygiene, audit against `TARGETS.md`, and leave a clean runnable setup for the owner to playtest immediately.
