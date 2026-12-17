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

## Movement tools in v0.4.6

Start empty-handed at 260 u/s. Use `1` for Scout, `2` for your last pistol (initially Glock), `3` for knife, `Q` for previous and `G` to drop. The chat commands are `!scout`, `!glock`, `!usp`, `!knife` and `!drop`. Mouse 1 fires or slashes to activate map switches and break glass. Other players cannot take damage. E still works on nearby use buttons and ordinary breakable glass. Knife and pistols limit running to 250 u/s. On a server, set `equalize_weapon_speed = true` in `[physics]` to use full run speed with every weapon.

An existing `[binds]` table replaces the built-ins. Compare it with the [sample profile](config/client.toml) to adopt any missing bindings without losing your own. The `+attack` action, `slot1`, `slot2`, `slot3`, `lastinv` and `drop` work in both TOML and imported configs.

Use `!ssj` for the jump menu or `!ssj all` for a line on every jump. Gain compares speed gained during air movement with the ideal strafe gain. Sync counts the fraction of air ticks gaining speed. Efficiency compares the direction and size of each turn with the ideal turn. Press Ctrl+F7 to edit the active mode's HUD, including the weapon badge and speed tint. Enter saves and Escape discards. Disable installed sound effects with `archive_cues = false` in `[audio]`. Use `!stopsound` and `!music on` for map audio.

Surf now caps each velocity component at 3,500 u/s. For maps designed for a different cap, add a table using the BSP stem in `client.toml` for local play or in the dedicated server profile. Replace `surf_fast` with the actual name.

```toml
[maps."surf_fast"]
max_velocity = 10000.0
```

Map overrides take effect after the preset and global settings. In multiplayer, the server supplies the rules. Update clients and servers together for CRV16. Earlier recordings keep their original simulation and leaderboard identity.

## Host on loopback

Use a separate terminal for the client. The sample servers bind to localhost. Supply a directory containing the maps listed in the chosen [configuration](config). Select one command per instance.

```sh
MAPS='/path/to/Counter-Strike Source/cstrike/download/maps'
target/release/carve-server --config config/surf.toml --maps-dir "$MAPS"
target/release/carve-server --config config/bhop.toml --maps-dir "$MAPS"
target/release/carve-server --config config/hub.toml --maps-dir "$MAPS" --hub
```

For the optional PostgreSQL backend, build `cargo build --locked --release -p carve-server --features postgres` and configure the connection environment variable and shared blob directory. See [UDP budgets](docs/UDP.md) and [design](DESIGN.md) for limits.

## Verify changes

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
python3 tools/qualify/hygiene.py
```

[Targets](TARGETS.md) and [measurements](BENCHMARKS.md) separate portable tests from local hardware and content checks. [Architecture notes](docs/ARCHITECTURE_NORTH_STAR.md) explain the original choices. The Rust workspace is dual licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
