# Carve

Carve is a standalone surf and bunnyhop engine. The client and headless server share a fixed-tick movement simulation, timer, practice tools and replay format. Local practice runs the server in-process. Multiplayer requires a compatible Carve server.

Bring your own CS:S maps. The client can resolve materials from a local game installation or draw procedural materials with baked lighting. No game content ships with this repository. Read [content provenance](docs/PROVENANCE.md) before sharing a build or cache.

## Build and play

Use Rustup with the [pinned Rust toolchain](rust-toolchain.toml), a C compiler and a platform linker. The default build compiles SQLite and zstd from source. Linux clients use runtime graphics, window and audio libraries. A headless server needs no display or audio device.

```sh
cargo build --locked --release --workspace
cp -n config/client.toml client.toml
target/release/carve-client
```

The lobby offers local maps, favorites and direct connect. Set `game` and `maps_dir` in your profile if discovery misses an installation. Paths in TOML are relative to that file. CLI overrides are relative to the working directory. Start with WASD, Space or wheel up to jump, Ctrl to duck and E to use. Try `!r` to restart and `!saveloc` followed by `!tele` for practice.

```sh
CSS='/path/to/Counter-Strike Source'
MAPS="$CSS/cstrike/download/maps"
target/release/carve-client --game "$CSS" --maps-dir "$MAPS" --map surf_me
# With only a local BSP and procedural materials
target/release/carve-client --no-game "$MAPS/bhop_lego2.bsp"
```

The first raw load builds a private simulation and visual cache. Keep that cache, your profile, any tickets and your database with its adjacent blob directory outside shared distributions. See [playtest and verification](STATUS.md) for bind import and recording.

## Movement tools in v0.4.11

Esc opens Play, Ranks, Practice and Settings. Ctrl+K searches maps, channels, styles, actions and settings. Select with the mouse or arrows and Enter. Esc backs out. In Settings → Controls, open Key bindings and choose an action, press a physical key, mouse button, wheel direction or chord, then resolve any conflict with Swap or Replace. F2 still works with a non-US keyboard. Settings → HUD previews your crosshair. Advanced sets the quiet chat options and panel heights. Ctrl+H cycles the open chat or console through three heights.

Open Ranks or use `!wr` for boards by track, stage and style. Watch a replay or race a ghost directly from a record. In Spectate, 1–4 select a focus target. Esc or Backspace returns to your parked body. After five seconds or Stage 1 of a run, hold the key or mouse button for 350 ms to enter practice or watch. Release early to cancel.

**Spectate** opens in Normal with a clock and a floating shelf. Live views show the runner’s name. The shelf shows stage or checkpoint progress when available. Ctrl+F7 → Sync opts into live SYNC or recorded RUN SYNC in Normal. Press **V** for Full with live standings and chat or a replay seek bar, then V for Clean footage. **Shift+V** cycles backwards. Rebind Cycle spectator HUD in Settings → Controls. Space pauses or resumes a replay, arrows step, Page Up/Down change stage and Home/End seek even when the bar is hidden.

**Flow** centres horizontal speed under the crosshair on surf. On bhop the timer, speed and jump or stage count sit at the bottom centre, below the landing sightline. Leave the start to fade out the course card. Hold Tab to see the course and session standings while steering. The finish shows milliseconds and settles into a summary after four seconds. Use `!r` to dismiss it and restart.

In Bhop, touch the Start floor to arm the timer. Run up to your normal weapon or style speed, then jump and air-strafe freely. Landing back inside trims your speed and requires a fresh jump after a grounded release. Flying back through Start cancels the run. Special maps can specify a physical ceiling. Surf keeps its zone limit, often 350 u/s, and launch pad exceptions. Explicit anti-prespeed gates still apply. The `+left` and `+right` turnbinds and `cl_yawspeed` apply to Surf only.

Choose `preset` in `[hud]` in your [profile](config/client.toml). Ctrl+F7 opens HUD Studio for the current mode. Click named controls to toggle regions, drag to move and use a corner or the wheel to resize. Enter saves and Esc discards. Vertical speed is off in every preset. Enable Vertical in Studio or set `show_vz = true` in the desired mode table.

While watching, Studio always edits Normal. Use Reset Broadcast, Copy Full or Clear All, then turn on just the regions you want. Save to `[hud.watch.surf]` or `[hud.watch.bhop]` with Enter or F7. Esc restores the previous view. Play keeps its own `[hud.surf]` and `[hud.bhop]` layouts.

| Preset | Bhop jump history | Other readouts |
|---|---|---|
| `flow` | Latest jump | Temporary splits |
| `standard` | Three jumps, including efficiency | Compact progress between splits |
| `telemetry` | Six jumps, including efficiency | Keys and strafe trainer where available |

**SSJ** shows takeoff speed, speed change and the previous flight's gain (`G`), sync (`Sy`), efficiency (`Eff`) and style-filtered strafe count (`Stf`). Gain compares actual with ideal speed gain. Sync measures air ticks gaining speed. Efficiency measures turning against the ideal turn. Set `ssj_rows = 1` through `6` under `[hud.bhop]`. In `[hud.ssj]`, set `cadence` to `"every"`, `"first6_every6"` or `"off"`, adjust metric bands or enable `echo_chat`. Chat is quiet by default. `!ssj` opens the menu. `!ssj all`, `!ssj 6` and `!ssj off` control server notices and the widget. Use `palette = "cvd"` under `[hud]` for an alternate palette with an elite marker.

**Audio** defaults to `movement_preset = "subtle"` in `[audio]`. Try `"classic"` for stronger hops or `"minimal"` for silent hops and falls audible from 350 u/s. Settings previews movement, timer and weapon changes. Mute keeps slider positions. Use `master`, `movement`, `timer`, `weapons`, `ambient` and `ui` for levels, plus `wind` and `peers` for optional ambience. Set `teleport_sound = true` for a soft whoosh or `archive_cues = false` for built-in effects. `!stopsound` clears active sounds and pauses map audio. `!music on` resumes it.

Start empty-handed at 260 u/s. Use `1` for Scout, `2` for your last pistol (initially Glock), `3` for knife, `Q` for previous and `G` to drop. The chat commands are `!scout`, `!glock`, `!usp`, `!knife` and `!drop`. Mouse 1 fires or slashes to activate map switches and break glass. Other players cannot take damage. E still works on nearby use buttons and ordinary breakable glass. Knife and pistols limit running to 250 u/s. On a server, set `equalize_weapon_speed = true` in `[physics]` to use full run speed with every weapon.

An existing `[binds]` table replaces the built-ins. If `watchview` is missing and V is free, the client uses V. Compare it with the [sample profile](config/client.toml) to adopt any missing bindings without losing your own. The `+attack` action, `slot1`, `slot2`, `slot3`, `lastinv` and `drop` work in both TOML and imported configs.

Surf caps each velocity component at 3,500 u/s. For maps designed for a different cap, add a table using the BSP stem in `client.toml` for local play or in the dedicated server profile. Replace `surf_fast` with the actual name.

```toml
[maps."surf_fast"]
max_velocity = 10000.0
```

Map overrides take effect after the preset and global settings. In multiplayer, the server supplies the rules. Update clients and servers together for [CRV18](docs/UDP.md). Earlier recordings keep their original simulation and leaderboard identity.

## Host on loopback

Use a separate terminal for the client. The sample servers bind to localhost. Supply a directory containing the maps listed in the chosen [configuration](config). Select one command per instance.

```sh
MAPS='/path/to/Counter-Strike Source/cstrike/download/maps'
target/release/carve-server --config config/surf.toml --maps-dir "$MAPS"
target/release/carve-server --config config/bhop.toml --maps-dir "$MAPS"
target/release/carve-server --config config/hub.toml --maps-dir "$MAPS" --hub
target/release/carve-server --config config/channels.toml --maps-dir "$MAPS" --console
```

### Regional Hub

The [single-channel profile](config/hub.toml) supports mixed-rate development. The [channel profile](config/channels.toml) binds loopback port 27026 and runs ranked bhop at 100 Hz. Keep a private copy with a unique Hub key. Set the top-level `mapcycle` to the certified maps you installed and keep every named pool within that list. See [Hub policies and limits](DESIGN.md#regional-hub) for scheduling and privacy.

- Open Play → Channels and select a row. Tab keeps steering live and leaves number keys available for bindings. `!channel 3` wakes Expert in the example. You can play on the current map while the next one loads.
- Choose Play → Rooms → Create Room with a VIP or staff account. Choose a certified map and Solo, Friends & Party or Invite Only. Server policy limits access. The command form is `!room bhop_aztec private party` (or `solo` or `invite`). For a signed-in friend use `!room invite #123` and Copy Invite, or have them type `!room accept`. Invitations expire in two minutes and work only for their recipient. The owner can use `!room map bhop_lego2` or `!room close`.
- `!party invite #123`, `!party accept`, `!party follow` and `!party leave` manage a group of up to five. `!spec #123` watches a runner. `!follow #123` requests play access to their world.
- From the server console use `changelevel expert bhop_aztec` to rotate Expert, or `changelevel bhop_eazy_v2` for the landing channel. `metrics` reports listed worlds.

Use a ticket issuer for account-backed access. Supply the numeric local ID returned by `--manage reserve`. An optional expiry is a UTC Unix timestamp in seconds. A change affects future admissions, including reconnects.

```sh
target/release/carve-server --config config/channels.toml --manage entitle 42 vip
target/release/carve-server --config config/channels.toml --manage revoke 42 vip
```

For the optional PostgreSQL backend, build `cargo build --locked --release -p carve-server --features postgres` and configure the connection environment variable and shared blob directory. See [UDP budgets](docs/UDP.md) and [design](DESIGN.md) for limits.

## Verify changes

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --release --workspace
python3 tools/qualify/hygiene.py
```

[Targets](TARGETS.md) and [measurements](BENCHMARKS.md) separate portable tests from local hardware and content checks. [Architecture notes](docs/ARCHITECTURE_NORTH_STAR.md) explain the original choices. The Rust workspace is dual licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
