# Architecture B · contracts through v3.0-alpha

**Accepted in Wave 2.0.** This record governs the next waves. [Design](../DESIGN.md) describes the running system. Wave 2.0 keeps CRV19, SQLite v9, PostgreSQL v9, every archived proof and all 12 crates. It requires no data migration. The decisions below take effect at the indicated boundaries.

## What counts as evidence

| Check | Required result | Scope |
|---|---|---|
| [C++ differential](../crates/carve-sim/examples/oracle.rs) | 2,040,000 exact per build, default and `sdk-fixtures`. **4,080,000 exact, 0 mismatches, 0 tolerance failures.** | Source SDK / shared-clip, options off. `Shared` and `SurfaceJump` use the standard body. `CssBody` and `CssPlanes` force `SlideRule::Shared` with the CS:S body. `CssAxial` separately checks the axial rebound adapter. |
| [Shipped movement](../crates/carve-sim/tests/shipped.rs) | The same fixed SHA-256 per preset in debug and release, zero steady allocations. | Production `move_player` on flat ground, surf, downhill ramp, step, air, corner, ladder and water. Hash the preset and every tick's player words and movement events. |
| Archived inputs | All six golden CINs verify with their original bytes. All **19/19 H9** human proofs replay with **0 ns** difference and **0 alerts**. | H9 exercises the recorded V1 profiles, map objects, course, checkpoints, splits and finish. The synthetic goldens cover V1 and V2. |

[Qualification](../tools/qualify/exact.py) requires `exact == count` including signed zero and every reported discrete field. A planted `1e-6` position change must exit nonzero with exactly one mismatch and zero tolerance failures. The SDK runs disable jump alignment, the bunnyhop cap, automatic jumping and ramp fix. They establish no C++ parity claim for those options.

The shipped presets exercise different combinations. **Surf** uses 66.666 Hz (15 ms), a 1.2× cap and ramp fix, with jump alignment and automatic jumping off. **Bhop** uses 100 Hz (10 ms), jump alignment, automatic jumping and ramp fix, with no cap. Keep these fixtures independent of SDK arithmetic and human proof replay.

## Decisions and order of work

1. **Wave 2.1 · D1-B and schema v10.** One local PostgreSQL 18 instance owns ranked multiplayer for both `surf-eu` and `bhop-eu`. Share standings, identities, sanctions and revocations. Use Unix sockets locally or `rustls` TLS over TCP. Forbid `NoTls` on TCP. Bound connection and statement waits and enable keepalive. SQLite serves offline single-player practice only. Ship the transactional, in-binary v9→v10 migrator and check it on disposable copies before rollout. Test backup, restore and integrity checks across the database and blobs together.
   - **D3.1** continues a map's lineage and boards across harmless metadata or PAK repacks when canonical gameplay digests match. Never auto-merge changes to geometry or zones.
   - **D3.2-A** keeps erasure privileged. Remove identifying plaintext. Retain a one-way, keyed HMAC-SHA256 token for the issuer and subject in `sanction_blocks` only during an active ban. Delete it on expiry or revocation. An unbanned player leaves no token.
   - **D3.3** adds v10 `provenance` with `VerifiedCarve` and `LegacyImported`. Badge imported world records from the designated Surf and Bhop communities as historical without a Carve proof or ghost. Leave unknown profiles unresolved.
2. **Wave 2.2 · D2-A.** Make one pre-Alpha CRV20 change covering K5–K8 together. Bind the complete X25519 public key in `Gate::tag`. Bound crypto work and pending admissions. Check the join against gameplay identity. Preserve CRV19 vectors and upgrade replies.
3. **Wave 2.3 · operations.** Drain records on shutdown and idle, stop the Hub on storage failure, and schedule verification fairly across principals and worlds. Require explicit ranked regional settings and a trusted issuer. Exercise recovery and expose unattended metrics.
4. **Wave 2.4 · D4, Architecture B.** Keep 12 crates. Separate local and network paths behind an internal `SessionLink`, keep proof modules private in `carve-plugins` and remove direct `carve-client` dependencies on `carve-db` and `carve-ext-abi`.
   - **Owner-locked UX.** One 20 Hz (50 ms) `HudCadence` for every live number, including speed, vertical speed, clock, spectate and widgets. Snap instantly on start, split, finish, cut, pause and seek. Apply U-08 hold-to-confirm to every ranked-interrupting typed action through the authoritative command parser. Preserve the three surfaces Play, Pause and Settings and the owner's ESDF profile.
5. **Wave 2.4+** reserves deep HUD, menus, spectate, practice, audio and defaults polish for owner playtests across both modes. Keep wire, proof and storage contracts fixed.
6. **Wave 3.0** requires external joint load against both OVH Hubs on shared PG18, eight-hour churn and drain, recovery drills, pinned Hubs, native Windows 360 Hz and a measured 540 Hz stretch run, plus ARM64 vs x86-64 replay CI. Require seven consecutive days of restricted preview with the admins of both D3.3 communities without integrity, trust or recovery faults and independent review before **v3.0-alpha**. The private community names stay in the local `artifacts/wave2_0/summary.md`.

## Tier-0 locks

| Lock | Contract |
|---|---|
| K1 | Bind runs and incident pins to immutable, append-only simulation revisions. Store separate canonical decoded and packed SHA-256 values. Preserve original objects across recooks and require an exclusive offline realm lock for deleting GC. |
| K2 | Maintain one ranked namespace. Never renumber `MapId` or `AccountId` on transfer. Use `(issuer, provider, subject)` as the cross-realm principal. |
| K3 | Use gameplay digest for lineage and joins. A directory CRC can change with packaging. Bind mode explicitly into both successor board identity and its rules digest. |
| K4 | Freeze `wire_id` and `from_wire_id` for `TickRate`, `Mode`, `Style`, `MoveMode`, `Weapon`, game `Phase`, `ZoneKind` and `StartPolicy`, plus `SimRevision` and network world `Phase`. [Golden IDs](../crates/carve-net/tests/enum_wire_ids.rs) cover every input including unassigned codes. |
| K5 | Frame successor `Physics` by version and length, with a `u16` revision. Give `Mode` and `Style` full `u8` slots, including scores. Keep the legacy readers below. |
| K6 | Move 24 widget lanes and 11-byte hints to `carve-net`, adding a one-byte `hints_len`. Drop its dependency on `carve-ext-abi`. Keep ABI v4 internal and unstable, with empty default registries. |
| K7 | Negotiate N/N+1 via Offer. Distinguish typed `RejectReason` from local timeout. Keep the SQLite upgrade transactional. |
| K8 | Pin official Hub Ed25519 keys, retain trust-on-first-use (TOFU) pins for other Hubs and reject unsigned Offers. Require certificate `iat` and maximum TTL. Enforce live `claim.exp` on Resume and DB-synchronized `kid` revocation. Honor D3.2-A. |
| K9 | Gate bitwise SDK equality, production hashes and archival replay independently. Preserve serialized BVH order and version any new ordering contract. |

## Legacy readers and identities

- Preserve `SimRevision::V1` and `V2`, the `css_surf_v1/v2`, `css_bhop_v1/v2`, SDK and Intel fixture labels, `LCL1`, `VFY1` and `VFY2`. `VFY1_PHYSICS_WIDTH = 51` fixes the original rules offset. `Player::from_words_for` dispatches before interpreting 25 words. A new layout needs a separate decoder.
- Keep [legacy board rules](../crates/carve-plugins/src/trial.rs) for V1/V2. Shipped presets differ. Identical physics and course rules collide across modes on stages 0 and 1 because only later Surf stages get a separate domain. The unused successor helper hashes `carve/board-rules/v3\0`, mode ID, little-endian stage and style-specific manifest digest. Activate it only at a versioned cutover.
- Restore the ordered nodes and items from each `CVMAPSIM` v1 object verbatim. Tied hits depend on traversal order. The [tree contract and witness](../crates/carve-bsp/src/collision/tree.rs) specify a v2+ total order down to a unique canonical source ordinal, including leaves.
- Retain the `EVD1` reader, incident tables and GC pins even in installations with no reports. Keep `HubControl` and its separate SQLite recovery handle. Pin `glam =0.34.3` and `libm =0.2.16` exactly for replay arithmetic.
