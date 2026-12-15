# Working in `carve`

## Owner & Context
- Solo owner-architect (`carbou` / `gqsnt`, Linux user `canarit`).
- Day-to-day replies may be short non-native English with typos; read intent generously and never stall on typos.
- Owner values **lean, first-principles architecture** ("no machinery without a demonstrated need"), **batteries-included integrated ergonomics** (clean modular Rust workspace, not bolted-on external glue), **strict Rust craft**, and **honest measured evidence**.
- You are explicitly encouraged to **challenge and improve** initial architectural proposals when first-principles engineering or benchmarks show a better design. Record your reasoning and trade-offs clearly so the owner can review or veto.

## Hard Rules
1. **Git & destructive actions:** Local edits, builds, tests, benchmarks, and local commits are pre-authorized. **NEVER** `git push`, force-push, merge branches into `main` without permission, publish crates, or delete unrelated files/repos without explicit owner approval.
2. **Read-only Steam corpus:** `/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source` is **strictly read-only**. Never modify, copy-commit into git, or delete any file inside it. Never commit copyrighted Valve `.bsp`, `.vpk`, `.vtf`, `.vmt`, `.mdl`, or `.wav` assets into this repository.
3. **Keep large builds out of `/tmp`:** The host restarts periodically and `/tmp` is tmpfs (small and wiped on reboot). Keep `CARGO_TARGET_DIR` inside the repo or on `/home` NVMe, never in `/tmp`.
4. **Honest evidence:** Never weaken tests, fabricate timings, or claim physics fidelity / FPS / RAM numbers you did not directly measure. Separate observed measurements from hypotheses. Name exact hardware, map, tickrate, and build profile (`--release`) on every benchmark.
5. **Cross-platform discipline:** Primary dev/test host is Linux (Wayland + Vulkan), but keep core crates and renderer cleanly cross-platform (Linux / Windows / macOS). Do not hardcode Linux-only paths or non-portable linker flags in committed `.cargo/config.toml` (document optional local `mold` acceleration instead).
6. **Lean Rust defaults:** Prefer zero `unsafe` outside strictly justified FFI/SIMD hot paths (if any, isolated and documented). Avoid `.unwrap()` / `.expect()` / panics on untrusted map/network/DB input — parse defensively across real messy community BSPs.
