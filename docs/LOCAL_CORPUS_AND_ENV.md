# Local Environment & CS:S Map Corpus (Observed Ground Truth)

All measurements below were collected directly on the host machine on **2026-12-15**.

---

## 1. Host Machine & Toolchains

- **OS:** Ubuntu 26.04.1 LTS (Resolute Raccoon), kernel `7.0.0-48-generic` (`x86_64`)
- **Display session:** Wayland (`XDG_SESSION_TYPE=wayland`, `WAYLAND_DISPLAY=wayland-0`, XWayland on `:0`), **360 Hz** monitor
- **CPU:** 13th Gen Intel Core i5-13600K (14 cores / 20 threads, up to 5.1 GHz)
- **RAM:** 30 GiB DDR4 + 8 GiB swap
- **GPU:** NVIDIA GeForce RTX 2060 SUPER (8 GiB VRAM, driver `595.112.07`) + Intel UHD Graphics 770 iGPU
- **Storage:** 915 GiB NVMe `/` (~201 GiB free at snapshot time). **Note:** `/tmp` is tmpfs and wiped on frequent PC restarts — keep `CARGO_TARGET_DIR` and scratch files on NVMe under `/home/canarit`.
- **Rust & Build Tools:**
  - `rustc 1.100.1`, `cargo 1.100.1` (`stable-x86_64-unknown-linux-gnu` active; `nightly` also installed)
  - `mold 2.40.4` installed (usable locally via `RUSTFLAGS="-C link-arg=-fuse-ld=mold"` for fast incremental links; do **not** hardcode in committed `.cargo/config.toml` so Windows/macOS builds stay portable)
  - `gcc`, `clang`, `git`, `python3`, `pkg-config`

### System Graphics, Audio & C-Header Reality (Important for Crate Choices)
- **Installed Vulkan ICDs (`/usr/share/vulkan/icd.d/`):**
  - `nvidia_icd.json` (RTX 2060 SUPER — real interactive & GPU perf testing)
  - `intel_icd.json` (UHD 770)
  - **`lvp_icd.json`** (Mesa Lavapipe software Vulkan — enables **automated headless `wgpu` render & screenshot CI tests** without a display via `VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json`)
- **Installed runtime `.so` libraries:** `libvulkan1` (1.4.341), `libwayland-client0`, `libwayland-cursor0`, `libwayland-egl1`, `libx11-6`, `libx11-xcb1`, `libxkbcommon0`, `libxkbcommon-x11-0`, `libasound2t64`, `libpipewire-0.3-0t64`, `libpulse0`, `libsqlite3-0`.
- **`-dev` C headers NOT installed:** No `libvulkan-dev`, `libwayland-dev`, `libx11-dev`, `libasound2-dev`, `libsqlite3-dev`.
  - **Consequence:** Pure-Rust / `dlopen`-based crates (`wgpu`, `winit`, `ash`) and bundled C crates (`rusqlite` with `features = ["bundled"]`) compile cleanly with **zero system `-dev` installs**. Keep audio optional/feature-gated (or pure-Rust) so default and headless builds never fail on missing ALSA headers.

---

## 2. Local Counter-Strike: Source Installation (READ-ONLY Corpus)

- **Root path:** `/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source`
- **VPK directory archives:**
  - `cstrike/cstrike_pak_dir.vpk` (+ `cstrike_pak_000..012.vpk`, ~1.3 GB)
  - `hl2/hl2_textures_dir.vpk`
  - `hl2/hl2_misc_dir.vpk`
  - `hl2/hl2_sound_misc_dir.vpk`
  - `hl2/hl2_sound_vo_english_dir.vpk`
  - `platform/platform_misc_dir.vpk`
- **Downloaded community maps:** `cstrike/download/maps/` — **154 `.bsp` maps** total (initial 150-map survey below plus the newly downloaded live-server maps `surf_quirky.bsp`, `bhop_strvfe02.bsp`, `bhop_eazy_v2.bsp`).
  - (Plus 20 stock maps in `cstrike/maps/` like `de_dust2.bsp`, `cs_office.bsp`.)

### Measured Survey Across All 150 Community Maps
Every single statistic below is directly observed from the 150 `.bsp` files in `cstrike/download/maps/`:

| Metric | Observed Value | Engineering Implication |
|---|---|---|
| **BSP versions** | **149 × VBSP v20**, **1 × VBSP v19** (`surf_leet_xl_beta7z.bsp`) | Support both v19 and v20 cleanly. |
| **LZMA-compressed lumps** | **44 / 150 maps (29%)** (e.g. `surf_santorini_ksf.bsp`, `surf_4am.bsp`) | Source's `LZMA` lump prefix (`b"LZMA"`, `actual_size: u32`, `lzma_size: u32`, 5-byte LZMA1 props) is **mandatory**, not optional. |
| **Displacements (lump 26)** | **77 / 150 maps (51%)** | Displacements are everywhere in real surf/bhop maps — required in both rendering and collision. |
| **Embedded pakfile ZIP (lump 40)** | **150 / 150 maps (100%)** | Custom map textures/materials live in lump 40 (up to **299 MB** in a single map!). |
| **Static props (`sprp` GameLump)** | **150 / 150 maps (100%)** | Visual props (and eventually prop collision) appear in every map; renderable gracefully or toggleable in lean mode. |
| **Map file sizes** | Min **2.14 MB** (`bhop_alos.bsp`), Median **43.66 MB** (`bhop_metra2.bsp`), Max **311.58 MB** (`surf_4am.bsp`) | **NEVER `fs::read` whole `.bsp` files on the server.** Seek/mmap only the collision + entity lumps. |
| **Max geometry counts** | Brushes: `8,149` (`bhop_challenjour_v2`), Planes: `63,892` (`surf_mesa_fixed`), Faces: `37,275` (`bhop_ragequit`) | Data structures must be flat, contiguous, cache-friendly, and bounded. |

### Gameplay-Critical Entity & I/O Frequencies (All 150 Maps, Post-LZMA)
- `trigger_teleport`: **11,822**
- `trigger_multiple`: **3,624**
- `func_brush`: **2,756**
- `func_door`: **1,294** (classic bhop platforms)
- `trigger_push`: **1,125** (boosters / surf pads)
- `func_rotating`: **234**
- `func_button`: **225** (also used as bhop platforms/triggers)
- `filter_activator_name`: **178** (used with `trigger_multiple` + `AddOutput targetname` for bhop anti-reland teleports)
- `logic_auto`: **81**
- `trigger_hurt`: **47**
- `point_servercommand`: **37**
- `logic_relay`: **32**, `logic_timer`: **31**, `func_movelinear`: **28**, `func_water_analog`: **27**, `trigger_gravity`: **22**, `func_wall_toggle`: **21**, `func_tracktrain`: **16**
- **Entity I/O patterns present across maps:**
  - `targetname` wiring: **150 / 150 maps**
  - `AddOutput`: **90 / 150 maps (60%)**
  - `basevelocity` boosters via `AddOutput`: **44 / 150 maps**
  - `gravity` changes via `AddOutput` / `trigger_gravity`: **40 / 150 maps**

### Representative 8-Map Test & Benchmark Suite (All Local)
Use these 8 local maps to cover every edge case from tiny to extreme:

| Map | Ver | File MB | Brushes | Faces | Disp | Pakfile MB | LZMA | Why It's In The Suite |
|---|---:|---:|---:|---:|---|---:|---|---|
| `bhop_alos.bsp` | 20 | 2.14 | 45 | 443 | No | 1.86 | No | Tiny fast smoke-test bhop map |
| `bhop_octagon.bsp` | 20 | 8.42 | 988 | 6,253 | No | 2.94 | No | Clean classic bhop map, compact |
| `bhop_lego2.bsp` | 20 | 97.26 | 8,037 | 29,129 | Yes | 70.50 | No | Iconic high-brush bhop map + pakfile |
| `bhop_challenjour_v2.bsp` | 20 | 153.12 | 8,149 | 26,319 | Yes | 112.76 | No | Highest brush count in corpus + huge pakfile |
| `surf_santorini_ksf.bsp` | 20 | 26.89 | 721 | 5,054 | No | 20.59 | **Yes** | Real KSF surf map + LZMA lumps |
| `surf_classics2.bsp` | 20 | 51.32 | 4,342 | 31,597 | Yes | 2.67 | No | High-face multi-stage surf map |
| `surf_me.bsp` | 20 | 97.52 | 6,235 | 33,711 | Yes | 47.61 | No | High-brush/high-face popular surf map |
| `surf_4am.bsp` | 20 | 311.58 | 670 | 4,847 | Yes | **299.13** | **Yes** | Ultimate streaming/RAM test: 299 MB pakfile vs. 670 brushes |

*(Plus `surf_leet_xl_beta7z.bsp` for BSP v19 regression testing, and a full 150-map batch parse/collision integrity sweep.)*

---

## 3. Owner's Real CS:S Player Workflow (Reference UX Target)

Observed directly from `cstrike/cfg/bhop.cfg` and `cstrike/cfg/autoexec.cfg`:
- **Servers played:** KSF Surf (66 tick) & community Bhop servers (66 / 100 tick).
- **Controls:** **ESDF** movement (`e`/`d`/`s`/`f`), `SPACE` + `MWHEELUP` bound to `+jump`, `MWHEELDOWN` to `+use`, `CTRL` to `+duck`, `SHIFT` to `+speed`.
- **Mouse:** Logitech G Pro X Superlight (1600 DPI, 1000 Hz), `sensitivity "1.25"`, `m_rawinput "1"`, `m_yaw "0.022"`, `m_pitch "0.022"`, zero acceleration/filter.
- **Display:** 360 Hz monitor, `fps_max 360`, VSync off, motion blur off, sharp crisp textures (`mat_picmip 0`, 16x aniso), minimal distracting effects (`r_shadowrendertotexture 0`, `mat_hdr_level 0`).
- **Daily timer & practice workflow (`bhop.cfg` binds):**
  - `F1`: restart (`!r` / `sm_restart`)
  - `F2` / `F3`: main / bonus (`!m`, `!b`)
  - `F4`: noclip (`!noclip`)
  - `MOUSE1` / `MOUSE2` / `F5` / `F6` / `F9` / `F10`: `saveloc` / `tele` / `teleprev` / `telenext`
  - `F7`: `!mapsleft` (DB-backed map completion tracking!)
- **High-value ergonomic win:** Supporting a minimal `.cfg` / keybind importer (or native config format that maps ESDF + `sensitivity` + `m_yaw 0.022` + timer commands cleanly) lets the owner jump straight into testing feel with exact muscle memory.

---

## 4. Pre-Staged Reference SDKs & Demo Oracle Directories (Gitignored)

All external references live under `/home/canarit/projects/carve/scratch/` (gitignored — never commit third-party source or Valve demo files into git):

- **`scratch/ref_sdk/`** (~10 MB total, sparse shallow checkouts, indexed in `scratch/ref_sdk/README.md`):
  - `source-sdk-2013/` — Valve `gamemovement.cpp/.h`, `movevars_shared.cpp`, `usercmd.cpp/.h`, `demofile/demoformat.h`, `bspfile.h`, `bspflags.h`, `gamebspfile.h`, `cmodel.h`, `disp_common.cpp`, `builddisp.cpp`, `triggers.cpp`, `doors.cpp`, `buttons.cpp`, `filters.cpp`, `vtf/vtf.h`, `mathlib/*`, `tier1/bitbuf.h`, `dt_*.h`.
  - `hl2sdk-css/` — CS:S-branch `gamemovement.cpp/.h`, `usercmd.cpp/.h`, `bspfile.h`, `bspflags.h`, `gamebspfile.h`, `cmodel.h`, `vtf/vtf.h`, `coordsize.h`.
  - `momentum-mod/` — Open-source C++ surf & bhop movement (`mom_gamemovement.cpp/.h`, `gamemovement.cpp`, `triggers.cpp`).
  - `MomSurfFix/` — Canonical CS:S surf ramp-bug fix (`momsurffix2.sp`, `momsurffix/gamemovement.sp`).
  - `bhoptimer/` — Canonical Shavit CS:S bhoptimer (`style-settings.sp`, `shavit-zones.sp`, `shavit-replay-*.sp`, `sql-create-tables-and-migrations.sp`, `physicsuntouch.inc`).
  - `g++ 15.2.0` is installed for compiling standalone C++ differential physics oracle harnesses.
- **`scratch/ref_demos/`** — Contains **3 verified live CS:S POV `.dem` recordings** (indexed in `scratch/ref_demos/MANIFEST.md`) directly from live KSF (`ref_ksf_surf_66_2.dem` on `surf_quirky.bsp`, 66.67 Hz, 7,316 ticks) and live SourceJump 100-tick servers (`ref_sj_bhop_100.dem` on `bhop_strvfe02.bsp`, 100.00 Hz, 10,346 ticks; `ref_sj_bhop_100_2.dem` on `bhop_eazy_v2.bsp`, 100.00 Hz, 1,450 ticks, `264 func_door` `mpbhop` blocks). Every matching `.bsp` is present in `cstrike/download/maps/`. Each `.dem` contains `HL2DEMO` proto `3/24`, `dem_signon`, `dem_datatables`, `dem_stringtables`, tick-by-tick `dem_usercmd`, and `dem_packet` `viewOrigin`/`viewAngles`/entity state.

