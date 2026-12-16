# Original architecture goals

[Design](../DESIGN.md) records the current contracts. These are the engineering choices that motivated them.

## Share one simulation

Local play, authoritative multiplayer, prediction and replay advance the same fixed-tick code. Player inputs and a collision world suffice to step a runner. Keep contact state, entity outputs and timed blocks private to each runner. Draw interpolation can run at a different frequency. Treat replay of known commands and comparison against external movement traces as separate tests.

## Load only what the host needs

The server reads bounded ranges for collision, entities and timed triggers. Texture archives on a map can be orders of magnitude larger than the collision data. A dedicated process should never need to open a renderer or initialize an audio device. Put material loading, scene streaming, input and graphics in client-side modules.

## Keep the frame loop explicit

Direct `winit` and `wgpu` give the client control over raw mouse motion, fixed-step prediction, render submission and presentation. A general game engine would add a second scheduler and a scene model to reconcile with BSP batching. Carve shares immutable map data and updates the visible subset each frame. The fallback uses authored lightmaps when available.

## Separate persistence from play

Compile timer, style, zone and practice logic into the normal Rust build. Keep their commands typed. Use SQLite WAL for a local installation. Multiple servers can share a PostgreSQL authority and content-addressed blobs. No database or file operation belongs on an active simulation tick.

## Measure at the output

A successful upload cannot establish that the camera saw the intended material. A successful enqueue cannot establish that an attempt survived a restart. Check images, commits, scheduling and proofs at their respective boundaries. Keep [acceptance criteria](../TARGETS.md) independent of any particular implementation.
