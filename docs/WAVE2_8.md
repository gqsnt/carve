# Wave 2.8 qualification

This milestone keeps the [CRV20 wire format](UDP.md), [schema 11](STORAGE.md)
and existing movement revisions. The [play guide](../README.md#movement-tools)
covers controls. See [operations](OPERATIONS.md) for verification scope,
promotion review, map warnings and exporting applied inputs.

## Course and replay checks

- Importing a Surf JSON course gives a regular 350 u/s Start its physical
  ceiling. Bhop keeps the single-launch rule. Previously saved course bytes
  keep their original meaning. To try the new rules on an installed course,
  import into a separate test database. Changing a course can create a
  separate board.
- Compatible CIN replays retain the validated bytes and command block
  offsets. A Practice branch restores the prior checkpoint and replays
  at most 255 commands. The first frame accounts for the launch prefix
  and a fractional finish uses the final applied state. Ordinary seeks
  only sample the timeline. Pose-only playback estimates velocity.
- Network configuration still owns ranked eligibility. The inspector
  reads local geometry and clears its switches as soon as a timed run
  starts. Visual slope tint uses rendered normals. The probe reports the
  actual collision surface, which can differ.

## Verifier workload

Run from the repository root. The test owns a fresh SQLite database for
each case and sends submissions through the ranked writer and replay worker.

```sh
cargo test --locked --release -p carve-plugins --test session workload::verifier_scope_throughput -- --exact --ignored --nocapture --test-threads=1
```

Both `bhop_fixture` (100 Hz) and `surf_fixture` (66⅔ Hz) use the synthetic
flat test map, a delayed trigger output, one checkpoint and a finish at
4,500 units. Eight successively faster groups each contribute one new WR
and 15 ties from distinct runners. Waiting for each receipt fixes their
order. Top 10 selects 80 runs and All PBs selects 128. Divide verified
commands by live worker seconds to measure replay throughput. Wall time
also includes generating runs and committing them. These measurements
depend on the map and host. Measure concurrent Hub capacity separately.

## Visual checks

Set `CSS` to the installed game directory and `MAPS` to the local BSP directory.
Set `CARVE_RAMP_MAP` to the map name of the private ramp fixture without the
extension. The local review identifies its build and camera positions.
Use an empty writable `CARVE_CAPTURE_DIR` outside both trees.
Enable the Khronos validation layer for the gallery. Use a physical Vulkan
adapter with timestamp queries. Record GPU, driver, CPU, build profile, map,
tickrate and validation status beside each result.

```sh
cargo test --locked --release -p carve-client --lib --features qualification wave28_gallery -- --ignored --nocapture --test-threads=1
```

- On `surf_4am` compare the F8 key and split columns in Full and Normal.
  Target and PR have equal time differences and different speed differences.
  The diagnostics capture checks layout. Its offscreen session has no live
  window input or swapchain timing samples.
- Compare the same Clean camera with Fullbright, No fog and Slope tint,
  each enabled alone. Compare the ramp fixture with and without tint.
  Practice should show a magenta clip on the ramp and red teleport edges
  at the stairs. The same ramp view in a timed run should show neither
  outlines nor probe. Verify the cyan arrow on `surf_kitsune`.
- The gallery stages camera poses, commands and HUD samples on local maps.
  Each case tests a warmed frame through the normal draw and readback
  path, including glyph coverage, HUD submissions and allocations.

## Pacing

Run both tests separately under the same conditions with validation off.
They use `surf_me` at 66⅔ Hz, 31 peers and six comparison ghosts. Each checks
all 3,240 deadlines including wakeup, input, submission and GPU completion.
The hybrid case reserves the focused game's spin tail. The control sleeps
to each deadline. Both are offscreen and exclude OS event dispatch,
swapchain acquire, display scanout and physical mouse latency.

```sh
cargo test --locked --release -p carve-client --lib --features qualification comparison_pacing_360 -- --ignored --nocapture --test-threads=1
cargo test --locked --release -p carve-client --lib --features qualification comparison_hybrid_360 -- --ignored --nocapture --test-threads=1
```
