# UDP deployment and qualification

## CRV19

The version-zero `CRV\0` header remains available for discovery and negotiation. Gameplay requires version 19 and capabilities `0x1fff`. Bit 11 selects CRS2 with checkpoint flag 12 for the Start landing lock. Bit 12 selects CRV19. An incompatible v18 Hello receives “Upgrade Carve • this server requires CRV19 + CRS2” before any baseline. Datagram size is bounded by 1,200 bytes. Discovery and negotiation replies fit the padded request. See the [frozen vectors](../crates/carve-net/tests/crv19_envelope.rs) and [transport budgets](../crates/carve-net/tests/transport/envelope.rs).

The packet tags in order are Hello (1), Offer, Join, Reject, Input, State, Fragment, Peers, Bye, Query and Info (11). Tag 12 is reserved. The remaining tags are Scores (13), ScoreRequest, Cookie, Prove, Reliable, Ack, Recover, Catalog, Events, EventsAck, Enter and Stay (24).

`ServerInfo.features` is a little-endian `u16`. Bits 0–4 indicate practice tools, zones, replays, voting and downloads. Bits 5–6 must be clear. Bits 7 and 8 advertise ranked play and widgets. Decoders preserve bits 9–15. A guest remains unranked even on a ranked server.

### Snapshots

State flag bit 2 and queue bit 7 are reserved and must be clear. The queue is bounded at 64. Ordered events carry notices and chat. Notice tone 7 and chat channel 3 are reserved. Timer tones 1–7 indicate start, split, finish, PB, WR, faster split and slower split. Tone 8 is reserved.

The HUD uses 28 little-endian words and a four-byte change mask. On an unchanged delta, bit 7 of the baseline distance omits the HUD mask. Words 23 and 24 carry signed target differences in ms and u/s. Word 25 packs back and available time in deciseconds, low half first. Word 26 packs the stage and flags. The flag bits in order are rewinding, frozen, exact, approximate, slot, crossed teleport, before restart, target present and target speed present. Word 27 is zero.

Widget values occupy 24 words, three signed integers per slot. The reliable definition list starts with the number of slots through the last definition. Each slot contains its zero-based ID, order, accent, caption and v4 hints, or a single `0xff` for an unused slot. A replay timeline carries no extra widget values.

### Reliable messages

Thirteen dense local indices map to sparse wire tags. Tags 3, 4, 12 and 16–19 are reserved. Unknown keys receive selective acknowledgements without retaining a payload. The limits below apply before fragmentation.

| Tag | Key | Sender | Maximum bytes |
|---:|---|---|---:|
| 0 | Manifest | Server | 4,096 |
| 1 | Course | Server | 73,728 |
| 2 | Widgets | Server | 4,096 |
| 5 | Transition | Server | 512 |
| 6 | Prepared | Client | 16 |
| 7 | Navigate | Client | 8 |
| 8 | Session | Server | 512 |
| 9 | Hub | Server | 4,096 |
| 10 | ChatMap | Server | 4,096 |
| 11 | Subscribe | Client | 8 |
| 13 | Sheet | Server | 4,096 |
| 14 | Ask | Client | 128 |
| 15 | Context | Server | 1,024 |

### Tables

Sheet carries format 1, the selected track and stage (`u16` each), style byte, stage count (`u16`), a counted list of bonus tracks, a counted list of complete map stems, two column tags and the bounded five-row table including its generation. Counts are bytes. Unknown column tags fall back to text. Table kinds are Records (0), Styles (1), Maps (2) and Saves (5). Kinds 3, 4, 6 and 7 are reserved.

Ask carries a nonzero generation and a choice. Choices are Pick (1), Watch (2), Previous (4), Next (5), Alternate (6), Close (7) and Board (8). Tag 3 is reserved. The server resolves the row against its own snapshot and rejects stale generations or changed attempts.

### Directories and travel

Hub starts with format byte 1, landing channel ID (`u16`), public population (`u32`) and a byte count of up to 32 rows. Hidden worlds contribute neither a row nor a count. Integers are little-endian. Strings carry a one-byte UTF-8 length.

- A `u16` length bounds each row. Its fields are channel ID (`u16`), epoch (`u32`), state byte, flags, players and capacity (`u16` each), tier byte, label and optional map stem. A zero tier or empty stem means unknown. Epochs are unique when nonzero. Dormant rows use epoch zero and distinct channel IDs. Unknown row tails are skipped and unknown states disable navigation.
- State values 0–4 are Dormant, Preparing, Active, Overtime and Draining. Flag bits 0, 1, 2, 5 and 6 are channel, rotating, locked, unranked and watch-only. Labels fit 32 bytes. When full stems would overflow the byte budget, the encoder omits the longest map hints first and preserves every destination.
- Navigate carries a byte tag followed by a nonzero identifier. Watch (1) takes a session ID (`u32`), World (2) an epoch (`u32`) and Channel (6) a channel ID (`u16`). Tags 0 and 3–5 are reserved.

Hello and public discovery always use public gravity. After the stateless cookie, a returning Prove can append a session ID and transfer serial (`u32` each) plus a 64-byte client signature binding both to the cookie and ephemeral client key. Serial zero selects the previously authorised generation when its server-side grant is still valid. A nonzero serial permits only a manifest preflight for that session's outstanding Prepare. An ordinary Join cannot redeem it. The encrypted exchange verifies the lease and account again. The old player keeps playing until Prepared, Commit and Enter succeed. Both Commit and Enter recheck access and the initiating attempt.

### Context

Each field starts with a one-byte tag and a two-byte little-endian length. Required tags are map (1), track (3), style (4), tick interval in ns (5) and maximum velocity (6). Missing optional values clear previous fields. Unknown tags skip by length. Spectator changes coalesce at the source to one per second. Unknown reliable keys receive selective acknowledgements without retaining a payload.

## Socket budgets

Each standalone server or Hub requests `8192 × next_power_of_two(max(32, capacity))` bytes for each UDP buffer. At 500 players this requires Linux `net.core.rmem_max` and `net.core.wmem_max` of at least 4,194,304 bytes. Check the policy with `sysctl net.core.rmem_max net.core.wmem_max` before qualification. Linux normally reports twice the request through `getsockopt`, including kernel accounting. A lower effective queue can serve games but invalidates the load result. Carve never changes the host policy. The Hub exports requested, receive and send buffer sizes in bytes and a `carve_udp_qualified` flag.

The endpoint yields at its receive deadline or packet budget. Queued datagrams remain on the socket. Inspect `carve_udp_deadline_yields` and `carve_udp_drain_yields` together with Linux `Udp:RcvbufErrors`, packet reconciliation and the per-world release-to-completion histograms. `late_resets_total` counts every expired wall-clock slot once. Catch-up steps keep the original simulation clock. `late_ticks_total` counts completions exceeding a full interval.

Run `tools/bench/pg-cluster.sh python3 tools/qualify/run.py wire load` on a clean revision. The local fixture runs a real signing Hub and a separate open-loop UDP process, checks PostgreSQL independently and captures the generator's userspace polling resolution alongside the snapshot inter-arrival jitter. The two arms alternate the order of the 150 and 500 runner workloads. These are local functional results only. VPS CPU, link bandwidth and service deadlines require two external hosts.
