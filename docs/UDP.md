# UDP deployment and qualification

## CRV18

Discovery and negotiation retain the permanent version-zero header. Gameplay requires version 18 and capabilities `0xfff`. Bit 10 identifies the directory envelope. Bit 11 requires CRS2 program decoding and checkpoint flag 12 for the Start landing lock. CRV16, CRV17 and pre-CRS2 CRV18 Hello requests receive a readable upgrade rejection before any baseline. Discovery queries retain the version-only envelope. Each datagram stays within 1,200 bytes. The [envelope fixtures](../crates/carve-net/tests/transport/crv18_envelope.rs) pin the byte layout and refusal.

The HUD uses 28 little-endian words and a four-byte change mask. On an ordinary unchanged delta, bit 7 of the baseline distance omits the entire HUD mask. Words 23 and 24 carry signed target differences in ms and u/s. Word 25 packs back and available time in deciseconds, low half first. Word 26 packs the stage and flags. The flag bits in order are rewinding, frozen, exact, approximate, slot, crossed teleport, before restart, target present and target speed present. Word 27 is zero. Race and rewind controls will populate those slots in later releases.

The extension values use 27 words. The new word packs an 8-bit strafe count, 16-bit air duration in ticks and 8 flag bits. Bit 0 marks a measured flight. Bits 1–4 mark values rounded up to the next hundredth for gain, sync, efficiency and speed change respectively. These preserve comparisons at a hundredth boundary. Bit 5 marks positive speed changes rounded to zero. Timer IDs 6, 7 and 8 mean faster split, slower split and group promotion. Unknown nonzero tones play a neutral split. Ordered notices carry a separate semantic byte. Unknown values become plain text.

Reliable key numbers 0–17 stay fixed, including the retired Menu (3) and Select (4) slots. Key 18 stays unassigned. The 19 active keys use dense local storage. Limits below apply before fragmentation.

| Key | Direction | Bytes | Use |
|---|---|---:|---|
| 9 Hub | Server to client | 4,096 | Shared listed directory |
| 13 Sheet | Server to client | 4,096 | Structured lists, unknown columns render as text |
| 14 Ask | Client to server | 128 | Generation-bound actions |
| 15 Context | Server to client | 1,024 | Complete replacement on join or change |
| 16 Slots | Server to client | 2,048 | Saved location metadata |
| 17 Ribbon | Server to client | 512 | Reserved and unused. Trajectory ribbons are permanently cut |
| 19 Personal | Server to client | 1,024 | Party, authorised private directory and capabilities |

### Tables

Sheet (13) carries format 1, the selected track and stage (`u16` each), style byte, stage count (`u16`), a counted list of bonus tracks, a counted list of complete map stems, two column tags and the bounded five-row table including its generation. Counts are bytes. Unknown column tags fall back to text. Ask (14) names the generation and one action. Actions include row selection, watch, race, paging, board change, alternate and close. The server resolves the row against its own snapshot and rejects stale generations or changed attempts. The client may present a table on local input only. These messages reuse the existing reliable limits.

### Directories and travel

Both directories start with format byte 1. Integers are little-endian. Strings carry a one-byte UTF-8 length. A malformed generation clears that directory and increments the client diagnostic. The connection and the other directory remain live.

- Hub carries landing ID (`u16`), total public population (`u32`), count of unlisted rooms (`u16`), recommended server and address strings, then up to 32 rows. Hidden worlds contribute neither a row nor a count.
- Personal carries viewer capabilities (`u32`), a count and up to five party members, then up to eight private rows. Each member has a session and epoch (`u32` each) plus a name. Epoch zero redacts the location. Bits 0–29 unlock the leading listed channel rows in configuration order. Bits 30 and 31 indicate VIP creation and staff status.
- A row list has a one-byte count. A `u16` length bounds each row. Its fields are channel ID (`u16`), epoch (`u32`), state byte, flags, players and capacity (`u16` each), tier byte, label and optional map stem. A zero tier or empty stem means unknown. Epochs are unique when nonzero. Dormant rows use epoch zero and distinct channel IDs. Unknown row tails are skipped and unknown states disable navigation.
- State values 0–4 are Dormant, Preparing, Active, Overtime and Draining. Flag bits 0–6 are channel, rotating, locked, private, unlisted, unranked and watch-only. Personal rows also use bit 7 for the room owner and bit 8 for solo access. Labels fit 32 bytes. When full stems would overflow the byte budget, the encoder omits the longest map hints first and preserves every destination.
- Navigate operation 6 carries a `u16` channel ID. The 81-byte signed room invitation uses scope 4, expiry, generation and recipient session. The Hub checks the recipient, current access and capacity.

Hello and public discovery always use public gravity. After the stateless cookie, a returning Prove can append a session ID and transfer serial (`u32` each) plus a 64-byte client signature binding both to the cookie and ephemeral client key. Serial zero selects the previously authorised generation when its server-side grant is still valid. A nonzero serial permits only a manifest preflight for that session's outstanding Prepare. An ordinary Join cannot redeem it. The encrypted exchange verifies the lease and account again. The old player keeps playing until Prepared, Commit and Enter succeed. Both Commit and Enter recheck access and the initiating attempt.

### Context

Each field starts with a one-byte tag and a two-byte little-endian length. Required tags are map (1), track (3), style (4), tick interval in ns (5) and maximum velocity (6). Missing optional values clear previous fields. Unknown tags skip by length. Spectator changes coalesce at the source to one per second. Unknown reliable keys receive selective acknowledgements without retaining a payload.

## Socket budgets

Each standalone server or Hub requests `8192 × next_power_of_two(max(32, capacity))` bytes for each UDP buffer. At 500 players this requires Linux `net.core.rmem_max` and `net.core.wmem_max` of at least 4,194,304 bytes. Check the policy with `sysctl net.core.rmem_max net.core.wmem_max` before qualification. Linux normally reports twice the request through `getsockopt`, including kernel accounting. A lower effective queue can serve games but invalidates the load result. Carve never changes the host policy. The Hub exports requested, receive and send buffer sizes in bytes and a `carve_udp_qualified` flag.

The endpoint yields at its receive deadline or packet budget. Queued datagrams remain on the socket. Inspect `carve_udp_deadline_yields` and `carve_udp_drain_yields` together with Linux `Udp:RcvbufErrors`, packet reconciliation and the per-world release-to-completion histograms. `late_resets_total` counts every expired wall-clock slot once. Catch-up steps keep the original simulation clock. `late_ticks_total` counts completions exceeding a full interval.

Run `tools/bench/pg-cluster.sh python3 tools/qualify/run.py wire load` on a clean revision. The local fixture runs a real signing Hub and a separate open-loop UDP process, checks PostgreSQL independently and captures the generator's userspace polling resolution alongside the snapshot inter-arrival jitter. The two arms alternate the order of the 150 and 500 runner workloads. These are local functional results only. VPS CPU, link bandwidth and service deadlines require two external hosts.
