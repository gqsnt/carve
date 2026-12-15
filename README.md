# carve

A lightweight, CPU- and memory-efficient Counter-Strike: Source **bhop & surf** engine written in Rust:
- **Light client** (custom `wgpu` + `winit` renderer, native CS:S `.bsp`/`.vpk` support, raw input, 360 Hz pacing, built-in movement HUD)
- **Light server** (headless deterministic tick loop, minimal RAM/CPU per player, seek-only BSP loading without asset bloat)
- **Exact Source/CS:S movement physics** (shared 1:1 between client prediction and authoritative server)
- **Modular, integrated plugin & DB layer** (first-party timer/zones/styles/practice/replays compiled in cleanly + embedded SQLite WAL behind a pluggable storage trait)

## Repository Documents
- [AGENTS.md](AGENTS.md) — Owner working rules, repository boundaries, and verification standards.
- [docs/ARCHITECTURE_NORTH_STAR.md](docs/ARCHITECTURE_NORTH_STAR.md) — High-level architectural vision, `wgpu` vs. Bevy rationale, modular crate boundaries, and initial phased roadmap (starting blueprint open to refinement).
- [docs/LOCAL_CORPUS_AND_ENV.md](docs/LOCAL_CORPUS_AND_ENV.md) — Ground-truth hardware, OS, toolchain, Vulkan/library environment, and measured survey of the 150 real local CS:S `surf_*`/`bhop_*` maps.
- [ASTRA_PROMPT.md](ASTRA_PROMPT.md) — Self-contained kickoff prompt for GPT-6.3 Astra.
