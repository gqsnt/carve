# Carve release status · 16 December 2026

**PLAYABLE_END_TO_END_COMPLETE** for the agreed local and dedicated playtest scope. Verified on Linux at `c838005570281c6fd8b514ecd5576bcf72c87635` on `codex/carve-engine`. The closeout commit changes documentation only. [Measurements and reproduction](BENCHMARKS.md) · [Targets](TARGETS.md) · [Architecture](DESIGN.md)

## Play now

The release binaries and imported `client.toml` are already present on this machine. From a normal desktop terminal, open the lobby with the following command.

```bash
cd /home/canarit/projects/carve && ./target/release/carve-client
```

### Import the owner's bhop.cfg and launch the lobby

Use this block for initial setup or to refresh the imported bindings. Import writes settings to `client.toml` and exits. The last line launches the client. Reimporting can replace edits to binds and mouse settings. The Steam files stay read-only.

```bash
cd /home/canarit/projects/carve
CSS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source'
MAPS="$CSS/cstrike/download/maps"
test -f client.toml || cp config/client.toml client.toml
./target/release/carve-client --config client.toml --game "$CSS" --maps "$MAPS" \
  --import-cfg "$CSS/cstrike/cfg/bhop.cfg" &&
./target/release/carve-client --config client.toml
```

The import reproduced the existing file byte for byte with 25 binds and three settings. It ignored 31 unsupported binds and 46 other lines. The imported profile uses ESDF, Shift to walk, Ctrl to duck, Space or wheel up to jump and wheel down to use. Sensitivity is 1.25 with yaw and pitch 0.022. F5 saves, F6 teleports and F9/F10 select previous/next. F8 toggles zones, F12 toggles stats, Tab shows standings, Y opens chat, backquote opens the console and Esc opens the menu.

Use **Play Local** to browse the 154 installed maps, or run one line below from the checkout. Local play runs the authoritative server, plugins and SQLite in process.

```bash
./target/release/carve-client surf_santorini_ksf
./target/release/carve-client surf_me
./target/release/carve-client bhop_lego2
```

## Dedicated servers

Use a separate terminal per server. The examples share `server.toml`, overriding the mode, rate, rotation, name, address and WAL database per process. They leave the existing configuration intact. Both use 32 slots and the enabled practice, zones, replays and mapvote modules with the supplied defaults. Loopback keeps these playtests local. The checked-in [surf](config/surf.toml) and [bhop](config/bhop.toml) examples also show the per-mode TOML settings.

### KSF-style surf · 66⅔ Hz

```bash
cd /home/canarit/projects/carve
CSS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source'
MAPS="$CSS/cstrike/download/maps"
test -f server.toml || cp config/server.toml server.toml
./target/release/carve-server --config server.toml --maps-dir "$MAPS" \
  --mode surf --tick 66.666 --map surf_me \
  --mapcycle surf_me,surf_santorini_ksf,surf_quirky \
  --name 'Carve • Surf' --bind 127.0.0.1:27025 --db carve-surf.sqlite --console
```

### SourceJump-style bhop · 100 Hz

```bash
cd /home/canarit/projects/carve
CSS='/home/canarit/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Source'
MAPS="$CSS/cstrike/download/maps"
test -f server.toml || cp config/server.toml server.toml
./target/release/carve-server --config server.toml --maps-dir "$MAPS" \
  --mode bhop --tick 100 --map bhop_lego2 \
  --mapcycle bhop_lego2,bhop_octagon,bhop_strvfe02,bhop_eazy_v2 \
  --name 'Carve • Bhop' --bind 127.0.0.1:27026 --db carve-bhop.sqlite --console
```

Select **Server Favorites**, use **Direct Connect**, or start a client with either command from the checkout.

```bash
./target/release/carve-client --connect 127.0.0.1:27025
./target/release/carve-client --connect 127.0.0.1:27026
```

The client console accepts `connect 127.0.0.1:27025`, `disconnect`, `map bhop_lego2` and `quit`. Server stdin accepts `status`, `changelevel <map>`, `say <text>` and `quit`. Use matching Carve builds (CRV12) and local BSP revisions. The handshake checks gameplay and collision identity, including any `props/<map>.cvp` supplement. Maps are not downloaded. Five local supplements are present here. [Rebuild the collision supplements](BENCHMARKS.md#map-and-course-coverage) from the owner's assets if needed.

Both profiles were tested with the above rotations and `server.toml` using temporary databases, ephemeral loopback ports and a four-second server lifetime. A mapless client joined each server, loaded the correct map and rendered without validation errors. The surf server loaded 533 additional prop hulls. Both reported one join and zero input gaps, invalid packets, plugin errors or I/O overflows.

## Gameplay and verification

- `auto` picks surf or bhop by filename. Both use `Body::Css` with 62/45-unit hulls, 64/47-unit eyes, 8.5-unit airborne duck adjustment, acceleration 5, stop speed 75, run speed 260 and jump impulse 301.99338. Client `--preset sdk` or server `--mode sdk` explicitly selects the 72/54 reference body. Surf uses 15 ms ticks and air acceleration 150. Bhop uses 10 ms ticks, air acceleration 1000 and autobhop.
- The typed plugins provide staged and linear timers, bonuses, split comparisons, styles, practice, WR/PR ghosts, leaderboards and voting. Try `!r`, `!m`, `!b`, `!stage 2`, `!style`, `!saveloc`, `!tele`, `!noclip`, `!wr`, `!pr`, `!bot`, `!hide`, `!mapsleft` and `!rtv` where supported. The server owns the clock, sessions, rotation, UDP and storage.
- Formatting, Clippy on every target with warnings denied, workspace tests **178 passed, 0 failed, 0 ignored**, and the release workspace build passed. No first-party Rust `unsafe` matches. The headless server has no GPU or windowing dependencies.
- **2,040,000/2,040,000** C++ fixture comparisons were numerically exact. All **three live demos** cleared continuous open-loop and two-second p99 thresholds, covering 9,940 one-command and 8,381 closed comparisons. Real UDP loss tests converged at 66⅔, 100 and 128 Hz.
- **154/154** maps built collision and gameplay with zero server asset-lump reads. All 59,136 paired steps agreed. **114/154** timed main courses comprise 50/50 bhop and 64/104 surf. All 421 tested course, bonus and stage starts armed, stayed grounded at two seconds and allowed departure with the local collision supplements.
- On the i5-13600K release build, **32-player p99 with codecs** was **36.768 µs** on `surf_me` at 66⅔ Hz and **28.504 µs** on `bhop_lego2` at 100 Hz. Worst repetitions were 37.122 and 28.800 µs. The eight-map load suite peaked at 12,040 KiB. Steady RSS stayed under 15 MiB in the load and active suites.
- On RTX 2060 SUPER, 1080p textured offscreen medians on the four primary maps were **1,866–3,062 FPS** with **138–556 ms** to first completed frame. Lavapipe passed 308/308 corpus captures. Inspection covered 26 map views, the main menu, live Favorites and both HUDs with zero validation errors. A virtual Wayland monitor confirmed lock, raw mouse, ESDF, rebind persistence, reconnect, RTV and admin level changes. One input gap occurred in the lifecycle test.

## Remaining limits

- **40 surf maps** lack a complete main timer. They open for practice. Six bonus courses are also incomplete. [Coverage and map list](BENCHMARKS.md#timing-coverage) identifies the boundary. Local editing supports `!zone start`, `!zone end`, `!zone cp N` and `!zone stage N`. For external zones use `./target/release/carve-lab import-zones <map.bsp> <export.csv|course.zones> [db.sqlite [--replace]]`. Omitting the database validates without writing. Map-derived and local timing volumes do not certify official times or every route.
- **Startup exceptions** on `surf_4am` were 101.753 ms for uncached server map load (25 ms specific and 100 ms suite goals) and 1,233.487 ms to first textured client frame (1 s typical goal). Cached server load was 13.474 ms.
- The public SDK fixtures cover selected mechanics. External server plugins and teleport timing still cause large errors across some demo cuts. [Full distributions](BENCHMARKS.md#live-pov-differential-checks) include those windows and continuous outliers. The corpus also contains unresolved entity actions, blocked spawn candidates and a damaged `bhop_bihopfun2` archive. Asset fallbacks and missing props can affect appearance and collision.
- **UNTESTABLE_IN_LAB** applies to physical 360 Hz scanout, desktop pointer lock and subjective mouse feel. GPU throughput was offscreen. The virtual monitor used software Vulkan. Only Linux was tested. Carve uses its own protocol and local records, with trusted player names and no public identity verification or official KSF/SourceJump connectivity.
