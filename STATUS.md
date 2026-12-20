# Carve v0.5.0-alpha.1 · Playtest and verification

**Wave 2.5 upgrade.** On maps without an explicit start pose, a teleport destination now takes precedence over a generic `info_target`, including destinations flush with the floor. If this changes the resolved pose, the course digest changes too. Review the spawn and board before reopening ranked play.

Upgrade both endpoints to [CRV20 + CRS2 and CET3](docs/UDP.md). Start with [server setup and upgrades](README.md#host-on-loopback). Both databases use [schema v11](docs/STORAGE.md). The [v3 decision record](docs/ADR_V3_FREEZE.md) sets the protocol and rollout boundaries.

## Wave 2.6d · Connections and movement

1. Open Hubs and check both EU entries. Start Steam sign-in, browse while waiting and cancel. Try a complete sign-in and check **Settings → Game** after restarting. Sign out and verify the next connection uses the guest profile. Check the detected CS:S path and try a hostname in Direct connect.
2. Keep practicing during a scheduled rotation. Check that the countdown leaves controls available and an explicit channel switch still shows its own loading dialog.
3. In Bhop, circle-strafe on the Start floor, jump and land back inside. Check the landing lock. During a protected run, try a single tap and wait two seconds, then try two quick taps. From a replay, use `!p` and immediately restore with `!tele`. Repeat with all 15 slots full.
4. For local visual checks use the capture variables below with `wave26d_gallery`. It uses a disposable loopback issuer. Open `artifacts/wave2_6d/review.html` to compare the two resolutions.

## Wave 2.6c · Play, Watch and Practice

The [movement guide](README.md#movement-tools) covers the new controls. Presentation data uses four optional [extension lanes](docs/UDP.md) alongside the existing CRV20 frames. The database and simulation formats stay the same.

1. Connect from the directory and cancel before admission. Try again, enter a channel and cancel a transfer during Prepare. Check that the original session stays connected. Try a missing map, expand Technical details and verify the logged or copied hashes. Make the map available and retry.
2. Cross a finish and hold Tab. Check the center stays clear and the side card keeps the original result. Release Tab within five seconds, then press Esc once for Pause. Try a clocked Practice save, Noclip and a second save. Teleport between them and check the clock and comparisons.
3. Use `!ssj every` through the Start exit. Compare the first two takeoffs with the same recording at 2×, including when started from `!wr` → Spec. Check the chat filter. On a Hub, hold Tab and right-click to select a runner. With Watch active, click another runner directly and test both switch arrows.
4. Pause a replay, drag the track, step and use Practice. In Clean, check F8 and the paused bar stay hidden while Tab, chat and the active zone editor remain usable. Try Ctrl+F7, change the preview and drag across the center guide. Test Home, Cancel and Save against a disposable profile.
5. For local captures set `CSS`, `MAPS` and a private `CARVE_CAPTURE_DIR`. Run `cargo test --locked --release -p carve-client --lib --features qualification wave26c_gallery -- --ignored --nocapture --test-threads=1`. Repeat with `clean_interactions` and, on a quiet host, `comparison_pacing_360`. Local qualification records and the frame index belong in `artifacts/wave2_6c/summary.md` and `artifacts/wave2_6c/review.html`.

## Wave 2.6b · shell, Hub sessions and comparisons

1. Start with no map. Open Local, filter by mode and several tiers, then search for a name with no matches. The preset footer should clear. Reset the filters, refresh with F5 and play a map. Open Esc and switch between Hubs, Local and all seven Settings tabs. Check the center and size stay fixed and the scene responds immediately to FOV and exposure changes. Esc should never quit.
2. In Binds, add a second Jump key, test Swap, Cancel and Replace, then cancel a Reset Defaults prompt. Enter an exact sensitivity in Controls and try Invert Y. In Crosshair, compare Both on the two preview backgrounds. Cycle Ctrl+V and open Ctrl+F7 from Clean. Edit Normal, cancel, then check that Clean returns.
3. Connect from the directory. Browse without a channel, join one and use `!maps`. Check the current channel, enter a tier and search filter, scroll, open a map and click Back. Try Ctrl+K, PgDn and Esc. From `!wr` or `!top`, Esc should resume play and Back should open Maps. Check WR, PR, Next, G1–G6, a rank and a name against a populated board, then inspect an empty board. On a fresh Bhop Hub, compare the inactive `bhop_eazy_v2` row with its WR page before joining it. Both should show five stages and one bonus for the bundled course.
4. Choose Spec on the current map. Confirm a protected run when prompted. Keep the records open, enable several Ghost buttons and check that Esc reveals a paused replay at tick zero. Resume with Space and seek. Check `!ghost` at six slots, remove a comparison, then use `!ghost off`. Finish a run and save it within 30 seconds. Fill all three personal slots, finish again and clear one before saving.
5. Open `!cp` during a timed run. Save without breaking the timer, reach 15/15, delete a slot, save again, then teleport into Practice. Check `!style` offers six local styles and the ranked Hub choices. Esc should close each tool directly.
6. Hold Tab, right-click for the pointer and click Spec on a live runner. Release Tab and verify capture. Check All, Hub, Direct and Records in chat, open and close filters, change send target and try Ctrl+H separately in chat and console.
7. Leave Channel, browse again, then Disconnect. With a guest, check that no Solo Room controls appear. With an owner or VIP on a ranked Hub, open a room, switch its map and try leaving with a save. Cancel once, then confirm. Check the Hub board after leaving and try a second owner when the reserve is full.
8. For the native gallery and 360 Hz pacing run, set `CSS`, `MAPS` and a private `CARVE_CAPTURE_DIR`. Run `cargo test --locked --release -p carve-client --lib --features qualification wave2_shell_gallery -- --ignored --nocapture --test-threads=1`, then repeat with `comparison_pacing_360`. Use a quiet host for timing. Local evidence is in `artifacts/wave2_6b/summary.md`.

## Wave 2.6a · v0.5.6 milestone

1. Compare `!ghost #2` and `!spec #2` on a populated board. Check that the selected runner matches and the HUD names the rank. Use `!spec live 2` to select a live session by ID.
2. Pause a replay, step forward and enter practice with `!p`. Use `!spec` to return to the same frame and `!spec pr` to watch your personal record from the beginning.
3. Save 15 locations, then try a 16th. Check that `!tele 1` still restores the original position. Delete one with `!delsave` and save again.

## Wave 2.5 · v0.5.5 milestone

1. Transfer with a warm local map while another player joins the destination. Check that the scene opens. A refusal should leave the client in the menu with a reason.
2. Follow the [zone editor guide](README.md#edit-a-course) on a writable practice course. Check both clicks, the highlighted face, spawn arrow, undo and Save. On a Hub, verify the second player's course after a change.
3. Recook visual caches for the new distance gates, lighting and prop data. This client reads v2 and writes v3. The simulation format, CRV20 framing and schema v11 stay in place.
4. See [pending proof recovery](docs/OPERATIONS.md#pending-proof-recovery) for mixed-version deployments and [erasure](docs/STORAGE.md#erasure-and-active-bans) for retention.

## Wave 2.4 · client and recovery checks

Use the normal release client for Play, Pause and Settings. An existing ESDF profile and its binds should load unchanged. The HUD samples live numbers together at **20 Hz** in local play, live spectate and replays. Vertical speed remains opt-in. Starts, splits, finishes, teleports, pause changes and replay seeks or steps should show the new values immediately.

1. Run past five seconds or enter stage two. Type `say !p` and check world chat. Type `!p` once and look for the repeat prompt. Repeat within three seconds to enter practice. Try a wheel bind, then a held key. Restarting a new attempt should cancel any pending confirmation.
2. Hold Tab through a channel transfer. Release it after Commit and repeat with focus loss. Check the scoreboard clears and the next Play, Studio or text input has the correct pointer state.
3. Use `cargo test -p carve-client --release --features qualification` for the portable client suite. Local GPU checks also need the maps, game archives and a writable `CARVE_CAPTURE_DIR`. Run `steady_render_exact` and `feel_paced_360` separately with `--lib` and `-- --ignored --nocapture`. The latter measures input through the matching GPU fence. For Vulkan, enable `VK_LAYER_KHRONOS_validation` and check its raw output too. [wgpu issue 7696](https://github.com/gfx-rs/wgpu/issues/7696) explains why the application counter alone can miss shader layout errors.
4. Follow [shutdown and recovery](docs/OPERATIONS.md#shutdown-and-recovery) for SIGTERM, delayed proof publication and metrics checks. Use disposable databases. Local Wave 2.4 evidence belongs in `artifacts/wave2_4/summary.md`.

## Wave 2.0 · verification

Run `cargo test -p carve-sim --test shipped` in debug and with `--release` for the two production movement hashes. Run `cargo test -p carve-net --test enum_wire_ids --test crv19_envelope` for the frozen IDs and packet vectors. On the provisioned qualification host, `python3 tools/qualify/run.py exact` checks the movement and proof goldens. `python3 tools/qualify/run.py oracle` checks options-off SDK bit equality and requires the sub-tolerance negative control to fail in both builds. Verify human recordings separately [against their pinned maps](#verify-a-recording).

Machine-local evidence lives in `artifacts/wave2_0/summary.md` and `artifacts/wave2_0/census.md`. GPU pacing and the 500-player loopback results remain in `artifacts/wave1_8a/`. The prior broadcast and water galleries remain in `artifacts/wave1_7_2d/`.

## Check ranking and rotation

1. Start both regional examples on loopback. Check that the three Surf and two Bhop channels have the correct maps and rates. A guest should see an unranked finish and no new record. Try a nomination from another channel and then one from the current pool.
2. Repeat with a trusted issuer and two signed accounts. Keep one timed in Beginner and rotate that channel. Continue to the finish during Overtime. Check the original board, retained proof and a single announcement after confirmation. The other channel should keep running.
3. Start the mixed standalone profile and repeat the handoff. For offline play, finish a local course, restart and verify that the PR and replay remain available.

## Check the broadcast HUD

Use a disposable profile on `bhop_lego2` and `surf_4am`. Try both a live runner and a replay.

1. Expect **Normal** on entry. Check the clock, brief PR/WR comparisons, clear centre and bottom shelf. Check **WATCHING · Runner** with a live runner named Runner. Switch targets with 1–4, then page the scoreboard. A previously unseen session can briefly show its number. On staged or checkpointed courses look for live progress on the right. On linear courses Speed and the action pad share the centre. Both modes start with Sync off in Normal and Full. Opt in with Ctrl+F7 → Sync for live SYNC or recorded RUN SYNC in Normal. Play keeps its own defaults. The bottom lane should be empty.
2. From Normal, press Ctrl+Shift+V for **Full**. Live adds context, standings and chat. Replay adds the seek bar below the stationary shelf. Press Ctrl+Shift+V again for **Clean**. Try Ctrl+V from Normal for a direct cut to Clean. With F12 and F8 enabled before entry, check that Clean hides all overlays and the pointer. Open and dismiss chat and console. Cycle back and check the debug preference.
3. In Normal and Clean, click where the timeline would be. Playback should continue unchanged. Try Space, arrows, Page Up/Down and Home/End. Pause, seek or change live focus and check the view holds. Press Esc and resume from Pause. Check that Backspace and mouse-back keep the replay open. Leave with `!spec` and check that the chosen view survives returning to play.
4. From Full or Clean, use Ctrl+F7. Try **Copy Full**, move and resize the bar, then save with Enter or F7. Test the new hit targets. Try **Clear All**, add individual marks and cancel with Esc. Use **Reset Broadcast** to restore stock. Check the sparse changes in `[hud.watch.surf]` or `[hud.watch.bhop]` and verify Play and the other mode are intact.
5. Every Play preset and watch view starts with `show_vz = false`. Use **Vertical** in Studio to opt in separately for Play or Normal. Full and Clean stay fixed.

## Water, fog and window focus

- Open the Stage 2 pit on `surf_4am` and look down past the pipes. Check the submerged ledges, then skim the surface for sky reflections. Compare the darker pool in `surf_me`. Local visual pairs rebuild automatically. Recook standalone v1 visuals for `CVMAPVIS` v2.
- Check both approaches to the smoke portal at `10330.8 3593.8 -15248` and the dense bank around `-2570 14352 5828`. The latter contains 144 parallel smoke slices. See the local qualification report for the measured cameras.
- For side-by-side testing, launch the watching client with `--no-blur-pause`. On focus loss it clears inputs and releases capture while Spectate stays visible. Run and Practice still open Home. Without the flag every stance opens Home. The switch is local to the process.

## Playtest Hands

Use the [build instructions](README.md#build-and-play). For a disposable profile select a separate `--config` path or use `--no-config` for in-memory settings. Try the steps below on `bhop_lego2`, then repeat on `surf_4am`.

1. Restart with `!r`. On Bhop, wait for the Start card, run diagonally and jump out while strafing. Speed should rise on the first strafe. On another attempt land inside holding Space, then try a wheel pulse on landing. Check the trimmed ground speed and jump count. Release on the floor and jump again. Fly back through Start during a run and check that a new run needs a fresh ground contact. Surf keeps its 350 u/s limit.
2. Hold Tab while steering. Look for Bhop jumps and sync or Surf stage and speeds in the scoreboard footer. Test 1–3 with Tab held, in Run and in Practice. Open chat while holding a direction, release, type a movement letter and close. Check for clean stops and unchanged aim. Open Esc while moving and resume with the direction still held.
3. In Settings → Binds, try a wheel direction and modifier chord, then Swap and Replace. Bind Turn Left and Turn Right and adjust Turn Speed. Check that they rotate in Surf only. Try the Crosshair tab’s styles, size, gap, thickness, opacity, colour and outline. Reopen the same profile to check persistence.
4. Type `!wr`, `!styles` and `!maps` in turn. Use arrows, Enter, Esc and the mouse. Search with Ctrl+K. Check the two available styles, try a missing local map, switch track and style on the records page and play a compatible replay. Save a location and select it from `!cp`. Open chat or console and cycle Ctrl+H while scrolling. Check that ordinary messages and repeated restarts stay out of active Flow with both Calm settings on.
5. After five seconds or Stage 1, tap a practice or watch action and release it before the hold indicator fills. The timer should survive. Wait two seconds and hold for 350 ms to commit. Watch a live runner and a replay, switch focus with 1–4 and seek. Check arrows, jump pulse, duck and turn dot. Only Surf should have turnbind chevrons. Use `!spec off` to return to the parked player.
6. Cross a stage and check the short split. Finish the map and check the immediate time, any later confirmed award and the four-second transition to a corner summary, including after a finish teleport. Restart immediately after another finish and look for stale awards. In Practice, expect a quiet unranked finish.

## Replay the Wave 1.7.1 findings

- Press Esc and check the dark text on mint. Repeat on the connected overlay and in Channels. Opaque controls should have crisp glyphs.
- On surf, compare 0, 250 and four-digit speeds beneath the crosshair. The digits stay centred as the field grows. With Vertical enabled, vertical speed stays to the right.
- On bhop, check that the bottom-centre readouts leave the landing clear.
- On `surf_4am`, leave the 350 u/s start, take the Stage 1 exit standing and ducked on separate attempts, fall on Stage 2, retry and reach Stage 3. Check that the full timer keeps running and the stages remain ordered.

The Stage 2 invalidation reproduced with a saved checkpoint and Stage 3 occupying the same box at the Stage 2 launch. The stage gate had replaced the real Stage 3. A matching complete authored route now takes over in memory for that track. The original saved rows stay intact. The game reports recovery in the log and rejects new coincident checkpoint and stage edits. An ambiguous conflict still requires an editor to repair the course.

For multiplayer, start a fresh [Surf region](README.md#regional-hub). Join Expert with `!channel 3` on two clients. Rotate Beginner with `changelevel beginner surf_me` at the console. Both Expert sessions should remain on their map. In Expert, try `!nominate surf_me` and check that the channel rejects it. Enter `!nominate surf_4am` and use `!rtv` from both clients. After any timed attempts finish, check that both clients reach `surf_4am` with their original sessions.

## Playtest Flow and sound

Start from the [build instructions](README.md#build-and-play). Keep your existing `client.toml`. Explicit mode settings override `flow`, `standard` or `telemetry`. On the next settings save, `music` becomes `ambient` and an existing `footsteps` level remains a trim within Movement. The [example profile](config/client.toml) lists the mixer keys, mute bits and per-mode HUD settings.

```sh
export CSS='/path/to/Counter-Strike Source'
export MAPS="$CSS/cstrike/download/maps"
target/release/carve-client --game "$CSS" --maps-dir "$MAPS" --map surf_4am
target/release/carve-client --game "$CSS" --maps-dir "$MAPS" --map bhop_lego2
```

- On surf, enable Vertical in HUD Studio and leave the start. Look for vertical speed next to horizontal speed. Hold Tab while steering and check the centered standings disappear on release. Listen for a single split through each portal and silence on the spawn drop after `!r`.
- On bhop, check the clear centre, jump count and bottom-centre timer. Compare `subtle`, `classic` and `minimal` under Movement sound. Move or mute Movement, Timer and Weapons during play.
- Use Ctrl+F7, move a region and press Enter. Reopen Studio and check that Esc restores the saved layout. See [movement tools](README.md#movement-tools) for the controls.

The offscreen timing test measures input through completion of the matching GPU submission. Its null device exercises the stereo callback. Record actual display feel, pointer capture and listening impressions separately.

## Verify a recording

Use a stopped, checkpointed SQLite archive and keep its adjacent `.blobs` directory with it. Replace `1` with the ID of a run that retained its input proof.

```sh
target/release/carve-lab verify-run --immutable /path/to/recordings.sqlite 1
```

This command replays the pinned simulation and course without writing to the archive. It accepts v8 through v11 and refuses an archive with a pending journal. A successful replay reports the recorded time, applied commands, checkpoints and detector counts. See [records and upgrades](README.md#records-and-upgrades) before opening an older database for play.

## Historical checks for earlier releases

The commands and feature lists below describe their original versions. For current deployment use the [regional examples](README.md#regional-hub).

## v0.4.6 · Earlier proof and trajectory checks

The machine-local Wave 1.6 record is `artifacts/wave1_6/summary.md`. It separates immutable H9 proof replays from experimental cross-version comparisons, unbroken H10 trajectories from timed comparisons, and diagnostic windows from full recordings. The private clips, database and captures stay outside version control.

Both POV tools accept `--jump-align auto|on|off` and `--contact-offset auto|on|off`. Use `--jump-align off` when the server does no takeoff alignment. Enable `--contact-offset on` for CS:S airborne brush separation when required by the recorded server. Choose the policy before verifying. The verifier prints both comparisons described in [design](DESIGN.md). `wr-verify --strict` makes the wire comparison binding. `--diagnose` checks trajectory without a timer claim. An official comparison needs the server's own zones, rules and exact time. A rounded display time is insufficient for a nanosecond match.

## v0.4.5 · Historical local verification

**CHECKPOINT_EXTERNAL** · Ready for the external playtest. [Measurements](BENCHMARKS.md) explain the hardware, workload and [nine acceptance rows](TARGETS.md). Run `python3 tools/qualify/run.py summary` on the measured checkout to verify its local ledger and regenerate `artifacts/wave1_5/summary.md`. A Git checkout alone has no receipts. The release gate requires 19 passing cases on the same clean revision.

Use only the cleaned snapshot for any future public root. Exclude private history, caches and captures. Review [content provenance](docs/PROVENANCE.md) before distribution. No history rewrite or publication is part of this checkpoint.

| Work | Local evidence |
|---|---|
| W15-01 · Identity | SQLite and PostgreSQL migration, namespaced identities, pre-admission policy, review and erasure. |
| W15-02 · Retention | Incident replay after updates and collection, chat visibility, signed portable proofs, scoped invitations and tampering tests. |
| W15-03 · Multiplayer | CRV15 compatibility rejection, authenticated traffic, ordered notices, 500-entry scoreboard, 300-vote threshold and in-place transfers. |
| W15-04 · Storage | Scoped publication, outbox recovery, Overtime completion, seeded durability and 60 s PostgreSQL outage. The million-row profile and lock-time failures on other settings are documented separately. |
| W15-05 · Memory and replay | Anchored evidence through restart and eviction, spectator capture, concurrent seeking and eight simulated hours. Paced churn includes 3,840 measured rejoins and both live and drained readings. |
| W15-06 · Scheduling | Socket limits, scheduled deadlines, retirement and local 150/500-player packet reconciliation. |
| W15-07 · Client | Private cache, paired decode, missing-map help, texture witness, 360 Hz GPU fence and 150-client present. |
| W15-08 · Release isolation | FP environment, three-rate torture traces, startup and dispatch guards, per-profile dependency closures. |
| W15-09 · Measurement | Sealed baseline, per-commit receipts, eight negative controls, five floor probes, external load generator and separate trajectory and finish checks. |
| W15-10 · Public snapshot | Neutral controls, public instructions, [provenance](docs/PROVENANCE.md), tracked-file scan and content exclusions. |

The 360 Hz result ends at the GPU fence. The 540 Hz and 200 MiB goals are stretches. Earlier measurements missed both. Loopback runs include late releases under load. Keep those observations separate from the external capacity decision.

Three existing POV calibration clips pass the ten continuous checks. All three fail the strict unbroken trajectory diagnostic and none establishes a timed official finish. The synthetic time and corrupt-trajectory controls exercise independent gates. A passing Carve proof says nothing about an unseen CS:S run.

## Recording a fresh playtest

### H9 · Record at least five new human full-course runs

Use a fresh private directory and the ordinary release build on the 360 Hz display. Run the Bash blocks from the checkout root in one shell. Set `CSS` to your installation. Keep old profiles and test archives separate.

```bash
cargo build --locked --release --workspace
export CSS='/path/to/Counter-Strike Source'
export MAPS="$CSS/cstrike/download/maps" B="$PWD/target/release"
mkdir -p artifacts
export P="$(mktemp -d "$PWD/artifacts/holdout-XXXXXXXX")"
export DB="$P/play.sqlite"
cp config/client.toml "$P/client.toml"
git rev-parse HEAD > "$P/revision.txt"
printf 'Keep this directory %s\n' "$P"
```

Optionally import a local config. This invocation prints the compatibility report, backs up the profile and exits.

```bash
"$B/carve-client" --config "$P/client.toml" --game "$CSS" --maps-dir "$MAPS" \
  --import-cfg "$CSS/cstrike/cfg/bhop.cfg"
```

Launch the client and choose Local. Append `--map surf_me` for a direct start. Use `map bhop_lego2` in the console to switch maps.

```bash
"$B/carve-client" --config "$P/client.toml" --game "$CSS" --maps-dir "$MAPS" \
  --db "$DB" --fullscreen --fps 360
```

Choose known timed main courses, for example `surf_me`, `bhop_eazy_v2`, `bhop_lego2`, `bhop_octagon` and `bhop_strvfe02`. Restart with `!r`. Leave the start and cross the finish normally. Avoid practice, teleport restores, noclip and stage shortcuts. Check the accepted time, let storage drain and quit normally. Only retained attempts with inputs count. If fewer than five qualify, record additional runs. Note the monitor mode, mouse lock, perceived pacing, audio and any visible problems separately.

Check every retained main run against its pinned simulation. The script prints the run ID, nanoseconds and input digest and exits unsuccessfully on a digest mismatch, replay failure or insufficient count.

```bash
python3 - <<'PY'
import hashlib, os, sqlite3, subprocess
from pathlib import Path
db = Path(os.environ["DB"])
with sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True) as conn:
    rows = conn.execute("""SELECT id,elapsed_ns,lower(hex(cin_sha256)) FROM runs
        WHERE status='active' AND track=0 AND stage=0 AND cin_sha256 IS NOT NULL
        ORDER BY id""").fetchall()
for run, ns, digest in rows:
    file = Path(str(db) + ".blobs") / digest[:2] / (digest + ".cin")
    print(run, ns, digest, flush=True)
    if hashlib.sha256(file.read_bytes()).hexdigest() != digest:
        raise SystemExit(f"Input mismatch for {run}")
    subprocess.run([Path(os.environ["B"]) / "carve-lab", "verify-run",
                    "--retained", db, str(run)], check=True)
if len(rows) < 5:
    raise SystemExit(f"Only {len(rows)} retained mains. Record more.")
PY
```

Keep the stopped database, any WAL companions, the entire `play.sqlite.blobs` tree, run IDs and revision together. Do not collect blobs or publish the directory. These are private local recordings. A portable signed proof requires a separate explicit export.

### H10 · Check previously unseen CS:S POV recordings

Once client and server versions match, record a full run with a known official time. Preserve its original BSP revision, prop collision, rules, zone definitions, and the first and last acknowledged commands. Select one timed finish per interval. In the same shell supply real values at the prompts.

```bash
read -r -p 'Absolute path to the POV .dem: ' POV
read -r -p 'Official elapsed time including fractional seconds: ' OFFICIAL
read -r -p 'First acknowledged command: ' FIRST_ACK
read -r -p 'Last acknowledged command: ' LAST_ACK
CARVE_GAME="$CSS" "$B/carve-lab" wr-verify "$POV" --maps "$MAPS" \
  --expected "$OFFICIAL" --seed "$FIRST_ACK" --end "$LAST_ACK"
```

If the event used separate definitions, append `--props /path/to/map.cvp --zones /path/to/course.zones`. Use `--diagnose` in place of `--expected "$OFFICIAL"` to investigate the trajectory without asserting the time. A failed trajectory remains a failure. `rec-inspect` is for observation only.

## Local multiplayer check

Use [the server examples](README.md#host-on-loopback) and the maps from the profile. For a minimal Hub, start the following commands in separate terminals at the checkout root. Give each shell the same `MAPS` directory. The procedural test uses no prop supplements.

```bash
target/release/carve-server --config config/hub.toml --hub --maps-dir "$MAPS" \
  --map surf_me --mapcycle surf_me,bhop_lego2 --console
```

```bash
target/release/carve-client --no-config --no-game --no-props --maps-dir "$MAPS" \
  --name Rider --connect 127.0.0.1:27025
```

```bash
target/release/carve-client --no-config --no-game --no-props --maps-dir "$MAPS" \
  --name Sky --connect 127.0.0.1:27025
```

Join with `!race` on both clients and enter `!race start` on the first. Repeat with `!knockout` after finishing. Outside a group, keep one runner timed and leave the other at spawn. Enter `changelevel bhop_lego2` on the server. Check that the active attempt stays in Overtime and that the other client changes worlds.

## External evidence for a new build

- Keep any future holdout recordings independent of the current H9 and H10 set. Physical 360 Hz feel, mouse lock on a live display and photon latency remain `UNTESTABLE_IN_LAB`.
- H6 needs an independent generator and target VPS. All loopback results are local functional evidence only.
- Re-run the four native CI jobs and the extension target for each candidate. Cross-compilation alone cannot establish runtime determinism.
