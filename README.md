# Carve

Carve is a standalone surf and bunnyhop engine. The client and headless server share a fixed-tick movement simulation, timer, practice tools and replay format. Local practice runs the server in-process. Multiplayer requires a compatible Carve server.

Bring your own CS:S maps. The client can resolve materials from a local game installation or draw procedural materials with baked lighting. No game content ships with this repository. Read [content provenance](docs/PROVENANCE.md) before sharing a build or cache.

## Why a standalone engine?

Surf and bunnyhop are movement games: the line you choose, how you catch a ramp, and how reliably you can repeat a correction matter more than the rest of a traditional FPS. Carve focuses on that experience rather than recreating Counter-Strike combat.

- **Practice locally:** the client and server run in a single process, with the same fixed-tick movement rules used online.
- **Make runs worth keeping:** course timing, saved practice positions, records, replay viewing and ghost comparisons are part of the engine.
- **Use existing maps:** load your own maps and local materials; the engine ships no Counter-Strike game assets.

[Build and play](#build-and-play) · [Movement tools](#movement-tools) · [Status and verification](STATUS.md) · [Content provenance](docs/PROVENANCE.md)

## Build and play

Use Rustup with the [pinned Rust toolchain](rust-toolchain.toml), a C compiler and a platform linker. The default build compiles SQLite and zstd from source. Linux clients use runtime graphics, window and audio libraries. A headless server needs no display or audio device.

```sh
cargo build --locked --release --workspace
cp -n config/client.toml client.toml
target/release/carve-client
```

**Hubs** lists Carve EU · Surf and Carve EU · Bhop. **Direct connect** accepts an IP address or hostname with a port. Use **Sign in with Steam** here or in **Settings → Game**. Complete the browser prompt or choose **Cancel** in Carve. The client stores a private `steam.ticket` beside your profile. **Sign out** removes that ticket. Account changes apply on your next Hub connection and leave the local player name alone.

**Settings → Game** shows the CS:S installation found across Steam libraries. Set `game` and `maps_dir` in your profile if discovery misses an installation. The `--game` flag overrides the saved path. Paths in TOML are relative to that file. CLI overrides are relative to the working directory. Start with WASD, Space or wheel up to jump, Ctrl to duck and E to use. Try `!r` to restart and `!saveloc` followed by `!tele` for practice.

```sh
CSS='/path/to/Counter-Strike Source'
MAPS="$CSS/cstrike/download/maps"
target/release/carve-client --game "$CSS" --maps-dir "$MAPS" --map surf_me
# With only a local BSP and procedural materials
target/release/carve-client --no-game "$MAPS/bhop_lego2.bsp"
```

The first raw load builds a private simulation and visual cache. Keep that cache, your profile, any tickets and your database with its adjacent blob directory outside shared distributions. See [playtest and verification](STATUS.md) for bind import and recording.

## Movement tools

Esc opens **Hubs**, **Local** and **Settings**. Ctrl+K searches maps, channels, styles, actions and settings. Select with the mouse or arrows and Enter. Esc backs out. The session indicator returns to your current Hub or local library. Use **Settings → Binds** to add a key, mouse button, wheel direction or chord. Resolve conflicts with Swap or Replace. Game sets the quiet chat options and panel heights. Crosshair previews the reticle over dark and bright backgrounds. Ctrl+H cycles the open chat or console through three heights.

Connecting from Hubs opens a lobby without loading a map. Select a channel to play. Leave Channel returns to the lobby and Disconnect ends the session. Direct startup with `--connect` still joins a world. Owners and accounts with an active `vip` entitlement can use **Solo Room** from the records page on a ranked Hub with private capacity. The room uses the same rules and board. Switching its map, joining a channel or disconnecting retires the old room and clears private saves.

Esc cancels a connection. Scheduled rotations prepare the next map in the background. During a transfer you request, you can cancel and stay on the current Hub until **Entering…** appears. If the map is missing or differs, open **Technical details** for the expected hashes and searched paths. After installing the correct map, choose **Retry** to scan again and request a new offer.

**Local** shows the best saved Main time in Normal for each map’s current database entry. Scanning the library does not open BSPs. Once a map loads, `!wr` matches the exact course and rules. Changing the spawn or timing zones can start a fresh board while the library still shows an earlier best.

Use `!maps` for the current channel’s pool or **Hubs → Maps** for the whole catalog. Select a map for its records, or type `!wr` for the current map. Jump to your PR, the next faster time, a group boundary, a player or a rank. On the active map, **Spec** loads the chosen replay paused. Add comparisons with **Ghost**, press Esc to view and Space to play.

On a Hub, choose **Copy link** beside an active-map record or on the Tab finish card for a saved PB. In `!ghost`, the finish button shares the run and the watch button includes the current replay tick. Links look like `carve://v1/record/club.example:4000/2147483648/78`. Open the link with the recorded map revision available on the current channel. The Hub checks the record and playback permissions. Personal saved slots and moderation reports cannot be shared.

Open `!ghost` for six comparison slots. Both `!ghost` and `!spec` accept `wr` or `1`, `pr`, a rank like `#5`, or `next` for the nearest faster replay within three places. Groups `g1` through `g6` select the last run in the top 1%, 5%, 15%, 30%, 50% or 100% of the board. Comparison ghosts fade from full coverage at 300 units to invisible at 150. Toggle the same comparison again to remove it, or use `!ghost off` to clear comparisons.

At a split, Normal shows up to two comparisons and Full shows up to three. A faster time is negative and a speed gain is positive. One extra racing ghost beyond WR and PR becomes Target. If several could be Target, the HUD leaves it out. Clean hides all split readings.

After a finish, use `!ghost save s1` within 30 seconds. The three personal slots `s1`–`s3` last for this map and session. Try `!spec s1`, `!ghost s1` or `!ghost clear s1`. Clear an occupied slot before saving another run.

Use `!spec` to watch WR, leave a replay or resume it where you left off. An explicit replay target starts at the beginning. Space pauses or resumes. Left and Right step one tick, Home and End seek, and Page Up and Page Down step through recorded stages. Pause or hold Tab to drag the timeline, change speed or choose **Practice**. Use **Exit** or `!spec off` to return to your parked body.

Hold **Tab** to see course times and players on either side of your sights. In play, right-click once to unlock the pointer until you release Tab. Click **Spec** beside a runner to follow them. In Watch, Tab gives you the pointer immediately. Use the buttons below the board or Left and Right to switch live runners. The commands are `!spec live prev` and `!spec live next`.

Type `!p` during playback to practice from that frame. With compatible recorded inputs this restores the full player and map state, including moving platforms and pending trigger actions. Ghost-only or incompatible recordings use the displayed pose and an estimated velocity. Carve saves and selects the frame so `!tele` restores its pose, speed and clock. If all 15 slots are full, Practice still starts and keeps every existing save. If the position is blocked, step one tick and try again. Use `!saveloc` for up to 15 checkpoints and `!cp` or `!saves` to browse them. Use `!style` to change movement style. Delete the selected checkpoint with `!delsave`, a numbered one with `!delsave 3`, or all with `!clearsaves`.

For a Surf stage drill, use `!s2 p` for stage 2, then `!repeat fast` for a 0.20 s retry, `!repeat 0.5` for half a second or `!repeat default` for 1.5 s. Custom delays are limited to 0.15–3 s. Use `!m` to leave the drill.

**Settings → Video** has Fullbright, No fog and Slope tint. Teal marks ramp angles, sand marks standable faces and violet marks walls and ceilings. These are visual cues based on the visible surface. For live spectating under uneven packet delivery, turn on **Settings → HUD → Smooth live spectating** to buffer two ticks.

In Practice, Spectate or before starting, use `!probe` to inspect the first collision along the camera ray, `!showclips` for magenta player clips, `!showtriggers` for red teleports, amber damage volumes and cyan pushes, or `!showpush` for just the pushes and their direction. Repeat a command to switch it off. Clean hides the inspector. Starting a timed run or changing maps turns it off.

The Practice clock is unranked. It carries the time from a run or replay, resets in Start and runs on exit. Noclip and stage or end teleports disable time comparisons. Re-enter Start or restore a clocked checkpoint to enable them again. Tab shows the current save and your actual checkpoint bindings.

After five seconds or beyond stage one, actions that interrupt your run need confirmation. Hold a bound key or mouse button for 350 ms, or tap and press it again within 1.5 seconds of release. Esc cancels the confirmation. For a typed command, menu click or wheel bind, repeat the same action within three seconds. Keep Tab held to confirm a scoreboard click. This covers restarting, entering practice, loading a save, watching and switching maps. Type `say !p` to send the literal text `!p` to world chat.

Open **`!ssj`** to choose jump statistics and preview a local chat line. Try `!ssj every`, `!ssj 6` for the sixth jump, or `!ssj off`. The first takeoff shows speed alone. Later jumps can include gain, sync, efficiency, strafes, height and air ticks. Efficiency compares actual speed gain with the sum of the possible perpendicular gains at each tick’s incoming speed. The **ssj** chat filter controls visibility. Watching uses the runner’s movement ticks. Older replays without recorded inputs have no jump reports and show a dash for sync.

The **finish** stays above the crosshair for five seconds or until you leave the end zone, whichever is later. Tab temporarily hides it and keeps a copy with the course times. Esc dismisses it and opens Pause immediately.

In Bhop, touch the Start floor to arm the timer. Circle-strafe on the ground before jumping. With a 260 u/s run speed the Start ceiling is 290 u/s. It scales with weapon and style speed. You can air-strafe freely on the first jump. Landing back inside trims your speed and requires a fresh jump after a grounded release. Flying back through Start cancels the run. Special maps can specify a physical ceiling. Surf keeps its zone limit, often 350 u/s, and launch pad exceptions. Explicit anti-prespeed gates still apply. The `+left` and `+right` turnbinds and `cl_yawspeed` apply to Surf only.

**F8** toggles the zone outlines and a color key for Start, End, Stage, Checkpoint, AutoBhop, NoBhop and AntiPrespeed.

**Ctrl+V** cycles Normal → Clean → Full. **Ctrl+Shift+V** cycles backwards. Clean hides all passive displays, including zone outlines and paused transport. Hold Tab for the board and Watch controls. Full adds vertical speed, a key pad and a turn rail. In play it keeps stage progress visible and adds Bhop sync below speed and splits. In Watch, Bhop shows live sync or final run sync beside stage progress in both Normal and Full.

**Ctrl+F7** opens HUD Studio for Normal. Cycle between Run and Practice previews, or Live and Replay while watching. Click a region to toggle it, drag to move and use a corner or the wheel to resize. The mint guide marks horizontal center. Home resets the active profile. Enter saves and displays Normal. Esc or the Studio shortcut discards edits and restores your previous view.

The [profile](config/client.toml) keeps separate layouts in `[hud.surf]`, `[hud.bhop]`, `[hud.watch.surf]` and `[hud.watch.bhop]`. Set `show_vz = true` for vertical speed in Normal. Bhop jump count is opt-in in Splits. Widgets displays optional server content in play. Older preset names are accepted and have no effect.

**Audio** defaults to `movement_preset = "subtle"` in `[audio]`. Try `"classic"` for stronger hops or `"minimal"` for silent hops and falls audible from 350 u/s. Settings previews movement, timer and weapon changes. Mute keeps slider positions. Use `master`, `movement`, `timer`, `weapons`, `ambient` and `ui` for levels, plus `wind` and `peers` for optional ambience. Set `teleport_sound = true` for a soft whoosh or `archive_cues = false` for built-in effects. `!stopsound` clears active sounds and pauses map audio. `!music on` resumes it.

Start empty-handed at 260 u/s. Use `1` for Scout, `2` for your last pistol (initially Glock), `3` for knife, `Q` for previous and `G` to drop. The chat commands are `!scout`, `!glock`, `!usp`, `!knife` and `!drop`. Mouse 1 fires or slashes to activate map switches and break glass. Other players cannot take damage. E still works on nearby use buttons and ordinary breakable glass. Knife and pistols limit running to 250 u/s. On a server, set `equalize_weapon_speed = true` in `[physics]` to use full run speed with every weapon.

An existing `[binds]` table replaces the built-ins. Legacy profiles gain missing `hudview` and `hudstudio` bindings on Ctrl+V and Ctrl+F7 when those chords are free. Clearing them in Binds persists across restarts. The older `watchview` name remains an alias for `hudview`. Compare with the [sample profile](config/client.toml) to adopt any missing bindings without losing your own. The `+attack` action, `slot1`, `slot2`, `slot3`, `lastinv` and `drop` work in both TOML and imported configs.

Surf caps each velocity component at 3,500 u/s. For maps designed for a different cap, add a table using the BSP stem in `client.toml` for local play or in the dedicated server profile. Replace `surf_fast` with the actual name.

```toml
[maps."surf_fast"]
max_velocity = 10000.0
```

Map overrides take effect after the preset and global settings. In multiplayer, the server supplies the rules. Update clients and servers together for [CRV20](docs/UDP.md), replace earlier tickets with CET3 and set `[hub] min_version = 20` if configured. Pin the [Hub public key](docs/UDP.md#hub-identity-and-key-rotation) for official addresses. Community servers use signed trust on first use. Earlier recordings keep their original simulation and leaderboard identity.

## Edit a course

Use `!zone` to inspect the course. The short commands `!zone start`, `!zone end`,
`!zone cp 1` and `!zone stage 2` still drop a box at your feet. Saving or
deleting requires editor access and a persistent course. It moves you to
practice. Restart with `!r` when you finish.

1. Enter `!zone new start` or `!zone select cp 1`. Append a track number to
   override the current track. On a Hub, switch to a track before selecting
   its zones. For a numbered start, specify both its ID and track.
2. Click two surfaces to set corners, or use `!zone p1 feet` and `!zone p2 feet`.
   Level corners give 144 units of height. Use `!zone snap 8` to change the grid
   from 4 to 1, 4, 8 or 16 units.
3. Aim to pick a face, or lock one with `!zone face +z`. Use `!zone face auto`
   to unlock it. Scroll or press +/− to resize by 16 units. Choose 1, 4, 16 or
   64 with `!zone step`, or specify a distance with `!zone shrink -x 24` or
   `!zone grow +y 8`. Each side must be 16 to 32,768 units.
4. Stand inside a timing box and face the launch direction for `!zone spawn`.
   Use `!zone spawn clear` for automatic placement. Set a Start or AntiPrespeed
   timer limit and optional physical clamp with `!zone limit 350/250`.
5. Use `!zone undo` for the last local change. Esc or `!zone cancel` discards
   the draft. `!zone save` sends the box to the server and closes the draft on
   confirmation. Cancelling cannot recall an edit already sent.

Direct commands accept `!zone box kind [N] x0 y0 z0 x1 y1 z1 [spawn x y z yaw] [limit timer[/clamp]] [track t]`
and `!zone delete kind [N] [track t]`. For example, `!zone box cp 2 -64 -64 0 64 64 144 track 0`
replaces checkpoint 2 on main. `!zone delete cp 2 track 0` removes it.

## Host on loopback

Start one instance per terminal. The [Surf](config/surf.toml), [Bhop](config/bhop.toml) and [mixed](config/server.toml) profiles each run a single channel. The regional demos bind all interfaces by default, so these examples override their addresses for local testing. Use a private, writable copy of each configuration and keep its signing seed private. Paths in server TOML resolve beside that file.

```sh
MAPS='/path/to/Counter-Strike Source/cstrike/download/maps'
target/release/carve-server --config config/server.toml --maps-dir "$MAPS" --console
# Alternatively, start both regions on their own ports
target/release/carve-server --config config/surf-eu.toml --maps-dir "$MAPS" --bind 127.0.0.1:27025 --console
target/release/carve-server --config config/bhop-eu.toml --maps-dir "$MAPS" --bind 127.0.0.1:27026 --console
```

### Regional Hub

Install every map in the selected cycle, or edit the list and the channel pools together. [Surf EU](config/surf-eu.toml) runs Beginner, Intermediate and Expert at 66⅔ Hz. [Bhop EU](config/bhop-eu.toml) runs Beginner and Intermediate at 100 Hz. The first leases are staggered by ten minutes on Surf and fifteen on Bhop.

- Select **Play → Channels** or use `!channel 2`. Use `!spec live 123` to watch a runner by session ID.
- Use `!nominate surf_me` on Surf Beginner and `!rtv` to vote. Each channel accepts nominations from its own pool. From the Surf console, use `changelevel expert surf_4am` or `changelevel surf_me` for the landing channel.
- Use `!extend` to vote for ten more minutes. The automatic Extend ballot adds the same time. A map that fails to load gets two retries. A winner already public elsewhere releases the ballot immediately.
- Continue playing during preload. Overtime protects a timed attempt in the departing world while new players enter the successor. Standalone servers use the same handoff.
- When upgrading, start from a current [template](config/server.toml). Remove retired module names, webhook settings and Rally options. Both optional extension lists default to empty. Their runtime hosts require the off-by-default `experimental-extensions` feature.

### Records and upgrades

A network server without a trusted issuer runs in **Practice**. To rank signed accounts, set the top-level `competition = "ranked"` and configure a trusted Ed25519 public key in `auth.issuer` or `auth.keys`. Ranked servers also require the shared PostgreSQL authority, blob directory and sanction key described in the [storage guide](docs/STORAGE.md). With a trusted issuer, ranked play is the default unless you set `competition = "practice"`. Guests can time runs but never publish records. Signed competition accepts Normal and Scroll. Every saved ranked PR retains an input proof. A network world record must pass independent replay before publication. Ranked deployment templates extend that check to the top ten. The [verifier settings](docs/OPERATIONS.md) also support every PB.

Local play saves records under the offline account. SQLite creates v11 databases and upgrades v9 or v10 on the first writable open, saving a `.v9.bak` or `.v10.bak` first. Keep the adjacent `.blobs` tree together with the database. For writable files older than v9, upgrade a copy to v9 with Carve 0.4.11 first. Sealed v8 through v11 recordings remain readable with `carve-lab verify-run --immutable`.

Use [Surf EU](config/deploy/surf-eu.toml) and [Bhop EU](config/deploy/bhop-eu.toml) for ranked deployment on one PostgreSQL 18 instance. The [operator guide](docs/STORAGE.md) covers transport, key provisioning, map repacks, historical records, erasure, backup, restore, repair and offline collection.

## Verify changes

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --release --workspace
cargo test --locked --release -p carve-client --features qualification
cargo test --locked --release -p carve-server --features test-support --test runtime
cargo check --locked -p carve-ext-abi -p carve-extensions --target wasm32-unknown-unknown
python3 tools/qualify/hygiene.py
```

To use offscreen options such as `--render` and `--benchmark`, build the capture client with `cargo build --release -p carve-client --features qualification`. Run `cargo build --release -p carve-client` to restore the normal binary.

The [Wave 2.8 checks](docs/WAVE2_8.md) cover the optional verifier, visual and frame pacing workloads.

[Targets](TARGETS.md) and [measurements](BENCHMARKS.md) separate portable tests from local hardware and content checks. [Architecture notes](docs/ARCHITECTURE_NORTH_STAR.md) explain the original choices. The Rust workspace is dual licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
