# UDP deployment and qualification

## CRV20

Set `[hub] min_version = 20`, issue CET3 tickets and distribute the Hub public keys before switching players over. Keep each Hub seed private and stable across restarts. The [CRV20 vectors](../crates/carve-net/tests/crv20_envelope.rs) pin the 23 packet kinds and 13 base reliable keys. The [CRV19 source](../crates/carve-net/tests/crv19_envelope.rs) remains a frozen historical fixture.

### Discovery and admission

Every datagram fits 1,200 bytes. Integers are little-endian. Strings have a one-byte UTF-8 byte count. The clear control envelope uses `CRV\0`, a tag, a 64-bit nonce or token and a trailing CRC32. Discovery is an untrusted hint. The client waits for a verified Offer and authenticated manifest before selecting files.

1. Query advertises a minimum and maximum version, padded to 448 bytes including framing. Info identifies the selected version. Hello has the same two bytes followed by a `u32` capability mask, a nonzero `u64` nonce, a fresh 32-byte X25519 public key, Identity and player name. Zero padding brings Hello to 625 bytes including framing.
2. Select the lower of the two maxima if it reaches both minima. This release supports only 20. A client advertising 20–21 can use 20. Mandatory bits are `0x3fff`, including CRS2 at bit 11, CRV19 at bit 12 and CRV20 at bit 13. Extra Hello bits are allowed. A disjoint range or missing required capability gets `UpgradeRequired`. CRV19 Query and Hello get the same message in their original length-prefixed text grammar. The new decoder recognises that exact historical frame as code 1. No gameplay parser runs on those requests.
3. Cookie authenticates the domain `carve/cookie/20`, five-second bucket, return endpoint and complete serialized Hello using HMAC-SHA256. Prove echoes the bucket, MAC, public key and length-prefixed Hello. Only the current and previous buckets are accepted. Both copies of the key must agree and the MAC must verify before the Hub looks up an invite or touches a public key.
4. Offer commits to the selected version, capabilities, client nonce, ServerInfo, ephemeral server key and challenge. The Hub signs the client key, Hello and unsigned Offer transcript with Ed25519. The signed Offer fits 608 bytes. Cookie, Info, upgrade replies and admission rejections fit their initiating requests. The client verifies the signer before sending any certificate or lease. X25519 and HKDF-SHA256 derive independent directional keys. Protected packets carry the selected version, high tag bit, routing token, ChaCha20-Poly1305 tag and monotonic 64-bit sequence. The receive window covers 128 sequences.
5. The encrypted Join carries the possession proof. Catalog requests use the same authentication without allocating a player. A verified manifest binds downloads to the signed scene. Identity carries three `u32` package hints (directory, gameplay and supplement CRCs), then the gameplay and supplement SHA-256 values. Admission compares both digests. A texture or lighting repack may change the directory ID without changing either digest. A changed plane or collision supplement requires a new match.

One Hub shares admission budgets across its worlds. There is one invite per socket address for five seconds, at most four per canonical IP, and at most `max(64, hub.capacity)` in total. IPv4-mapped IPv6 addresses share the IPv4 allowance. Public-key work requires a token from each of two buckets, including before Resume route verification. The IP bucket holds 12 and refills at 8/s. The Hub bucket holds 32 and refills at 125/s. The table holds at most 512 source buckets. Excess requests can receive `RateLimited`. An identical Prove reuses the exact cached Offer without spending tokens or extending its lifetime. A conflicting request cannot displace it. Once admitted, Join and matching Enter retries share a 100 ms full-snapshot cooldown. Reliable delivery and normal input-driven snapshots continue independently.

Before the first gameplay input, a staged client may repeat its authenticated Join. A complete authenticated snapshot for the same tick, world and installed course can then refresh the ten-second receive deadline once. Sending the retry alone cannot refresh it. The client keeps its original prediction baseline and excludes this reply from gameplay snapshot counts. Once play starts, only advancing snapshots refresh that deadline.

### Hub identity and key rotation

Each server prints its 32-byte Ed25519 public key as 64 hex digits at the end of its ready line. Distribute this value through an authenticated channel. The Hub signs Offers and Resume leases. The credential issuer signs player certificates and has its own key.

The client ships [two built-in pins](../crates/carve-client/src/config/trust.rs). They cover `surf-eu.carve-rs.dev:27025` and `bhop-eu.carve-rs.dev:27026`, including their resolved addresses and direct connections to `54.38.33.101` on those ports. Connection workers resolve the original hostname independently of the directory preview. A mismatch fails admission.

To add pins or explicitly override a built-in pin, add a top-level table in `client.toml`. Replace the placeholders with public keys. Keys are indexed by literal socket address including the port. Use brackets around IPv6 addresses.

```toml
[pinned_hubs]
"192.0.2.10:27025" = ["<active public key>", "<next public key>"]
"[2001:db8::1]:27026" = ["<public key>"]
```

- `HubTrust::Pinned` accepts one or two distinct configured keys. Generate the next seed on an isolated instance, verify its ready line and distribute both pins while the old key is active. After clients have the overlap, switch the Hub to the new private seed. New connections accept either pin. An old Resume lease requires its original signer, so use a fresh Join after the switch. During rollback retain both pins and restore the old seed. After rollout remove the retired pin. Remove a compromised pin immediately.
- A community address without pins uses `HubTrust::Tofu`. The client requires a valid signature on first contact. The first authenticated catalog fixes the key in `client.toml.hubs/<address>` beside the profile, with colons replaced by underscores. A custom profile gets the same `.hubs` suffix. With `--no-config` the record lives in memory. An unauthenticated first contact cannot establish who owns a server. Verify its fingerprint independently when identity matters. A malformed record or changed signer fails closed. To move intentionally, verify the new key with the operator and install an explicit pin.
- An absent signature gives `NetError::UnsignedOffer`. An invalid signature or wrong signer gives `NetError::HubIdentityMismatch`. Only explicitly configured loopback fixtures may use `AllowUnsignedLocalOnly`. There is no client setting for it.
- A prepared transfer stays on its authenticated transport. A second connection for Resume or transfer preflight must verify the same signer. FastDL disables HTTP redirects, checks each file's size and SHA-256, then verifies a new catalog under the exact original key before committing staged files. A second pin permits a fresh connection, never a signer change during a download.

### Player credentials

The Steam button starts a single-use loopback listener for up to 180 seconds. Only the public key, random state and port go to the browser. The client checks the returned CET3 signature against the pinned issuer and binds it to the fresh client key before saving. For local issuer tests, `auth_url` accepts HTTPS or HTTP on literal loopback with an explicit port. Changing the URL leaves the trusted issuer key unchanged. Keep `steam.ticket` private.

The client uses the same pinned issuer set for the browser callback and each saved Steam ticket. Without an override, the bundled key is `carve-rs.dev` / `k1`. To rotate or self-host, set `auth.issuer_keys` in the client profile. This replaces the entire set. Supply one to 64 distinct `(iss, kid)` pairs with Ed25519 public keys. For an overlap, distribute both pins before changing the signer. Replace the placeholder below with the real replacement public key obtained from the issuer. Remove the retired entry after the transition. A ticket signed with a removed key requires a new sign-in.

```toml
[auth]
issuer_keys = [
  { iss = "carve-rs.dev", kid = "k1", pubkey_hex = "5c6fb4cb348fdeabd7cb9fb4a42f05305d123b957a878c1b225ca36b8c8e2412" },
  { iss = "carve-rs.dev", kid = "k2", pubkey_hex = "<replacement public key as 64 hex digits>" },
]
```

The server independently enforces its own issuer policy, revocations and sanctions. Reissue CET2 tickets. The CET3 local ticket holds a private client seed. Only the signed certificate and fresh possession proof cross the encrypted connection. Configure trusted issuer public keys in `[auth]` or `[[auth.keys]]`. The exact signed pair `(iss, kid)` selects the issuer key. The server verifies the audience, assurance, name, issuer signature and client proof.

```toml
[auth]
max_ttl_seconds = 604800
clock_skew_seconds = 60
```

The example shows the defaults. The three signed `u64` times are Unix seconds. Issued-at (`iat`) and not-before (`nbf`) may lead the server clock by at most the configured skew. Expiry (`exp`) must exceed `iat`, reach `nbf` and be strictly later than the current time. Skew never extends expiry. The maximum lifetime must be positive. The server rejects a longer lifetime and the unbounded value `u64::MAX`.

The signed CRR2 lease binds session, local account, client key and, for an authenticated player, issuer, key ID, signed account ID and certificate expiry. Each grant lasts at most 180 seconds and ends by `exp`. The short-lived in-memory route also respects that deadline. A returning player proves possession and presents matching credentials. A different expiry or issuer requires a fresh Join. Tick, transfer and renewal recheck expiry and the [published key revocations](STORAGE.md#revoke-a-credential-key). An expired or revoked player receives an encrypted refusal before removal. A terminal refusal can cross a transfer boundary even if the two ends disagree about the current world.

### Refusals

CRV20 Reject carries a `u8` reason and optional length-prefixed display text of up to 192 bytes. Unknown codes become `Other`. The text is for display only. Recovery uses `NetError::Rejected { reason: MapMismatch, .. }` for a changed map and the separate local `NetError::TimedOut` for silence. Timeouts have no wire code.

| Code | Reason | Code | Reason |
|---:|---|---:|---|
| 0 | Other | 6 | AuthExpired |
| 1 | UpgradeRequired | 7 | AuthRevoked |
| 2 | MapMismatch | 8 | Banned |
| 3 | ServerFull | 9 | InvalidSession |
| 4 | RateLimited | 10 | HubIdentityMismatch |
| 5 | AuthRequired | | |

### Gameplay fields

ServerInfo, Offer and WorldTransition carry the full `u8` mode ID and a framed Physics block. Format 1 has a one-byte format, a `u16` payload length of 58, then a `u16` simulation revision, arithmetic, tick rate and body bytes. Five independent 0/1 bytes select autobhop, jump alignment, ramp fix, equalized weapon speed and contact offset. Twelve binary32 values follow in [codec order](../crates/carve-net/src/physics.rs). Live play requires portable V2. Proof and replay readers retain their original 51-byte physics layout and recorded revision. Scores use separate style, phase and flags bytes. Bit 0 means spectating and bit 1 means single stage. The remaining flags are reserved.

The packet tags in order are Hello (1), Offer, Join, Reject, Input, State, Fragment, Peers, Bye, Query and Info (11). Tag 12 is reserved. The remaining tags are Scores (13), ScoreRequest, Cookie, Prove, Reliable, Ack, Recover, Catalog, Events, EventsAck, Enter and Stay (24).

`ServerInfo.features` is a little-endian `u16`. Bits 0–4 indicate practice tools, zones, replays, voting and downloads. Bits 5–6 must be clear. Bits 7 and 8 advertise ranked play and widgets. Decoders preserve bits 9–15. A guest remains unranked even on a ranked server.

### Snapshots

State flag bit 2 and queue bit 7 are reserved and must be clear. The queue is bounded at 64. Ordered events carry notices and chat. Notice tone 7 and chat channel 3 are reserved. Timer tones 1–7 indicate start, split, finish, PR, WR, faster split and slower split. Tone 8 is reserved.

The HUD uses 28 little-endian words and a four-byte change mask. On an unchanged delta, bit 7 of the baseline distance omits the HUD mask. Words 23 and 24 carry signed target differences in ms and u/s. Word 25 packs back and available time in deciseconds, low half first. Word 26 packs the stage and flags. The flag bits in order are rewinding, frozen, exact, approximate, slot, crossed teleport, before restart, target present and target speed present. Word 27 carries the noclip trigger preference in bit 0 for presentation. Only the V2 map checkpoint supplies the simulated flag (bit 13 of the flags field). Bits 1–2 of word 27 select the map timer kind (0 none, 1 active, 2 overtime, 3 vote). Bits 16–31 hold remaining seconds and must be zero for kind 0. Writers leave bits 3–15 zero. Readers ignore them.

`carve-net` owns the eight presentation slots and all 24 signed scalar lanes, three per slot. The reliable definition list starts with the number of slots through the last definition. Each occupied slot contains its zero-based ID, order, accent, caption (up to 20 bytes), a one-byte `hints_len` and exactly 11 bytes of hints. Invalid lengths and truncation fail decoding. An unused slot takes one `0xff` byte. Eight maximum definitions take 289 payload bytes. A replay timeline carries no extra widget values.

### Reliable messages

Thirteen base keys and eight optional extensions map to sparse wire tags. Tags 3, 4, 12 and 16–20 are reserved. Unknown keys receive selective acknowledgements without retaining a payload. The limits below apply before fragmentation.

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
| 21 | BrowseAsk | Client | 512 |
| 22 | Browse | Server | 8,192 |
| 23 | Tools | Server | 1,024 |
| 24 | WatchAsk | Client | 64 |
| 25 | WatchMeta | Server | 4,096 |
| 26 | WatchSamples | Server | 2,048 |
| 27 | RunStatus | Server | 128 |
| 28 | Ballot | Server | 512 |

[Ballot](../crates/carve-net/src/ballot.rs) v1 belongs to the viewer’s world even while watching another runner. The header carries the version, world epoch and election ID followed by Closed (0), Extend (1) or Map (2). Active stages add the sample tick, remaining ticks, interval in ns, personal choice and two to five counted options. A choice of zero means uncast. The client discounts delivery age and advances its local countdown. Stage changes, personal choices and an explicit reliable Closed publish immediately. Tally changes alone follow roster cadence. Mapless admission retires the lane. TAB sends the stage and election ID with the vote. TAB Follow sends `!follow` so the server always selects the current head.

[Watch](../crates/carve-net/src/watch.rs) v1 uses independent lanes for opt-in, focus and movement. A client sends WatchAsk on connection and when SSJ changes. WatchMeta identifies a world, view, source generation, selector and holder. Its focus epoch stays stable across seeks and changes on viewer replacement, including a new viewing of the same record. It supplies live runner count, ping and PR or exact replay duration and up to 512 stage ticks. Tick zero is implicit. Checkpoints never create stage marks.

Only opted-in live and input-backed replay viewers receive WatchSamples. A sliding batch covers up to 32 consecutive source ticks. It replaces the previous batch independently of metadata. The receiver checks the world and generation, discards duplicate ticks and drops partial flight statistics on gaps. Replay windows starting at zero can carry the airborne launch totals from before the start crossing. Local playback uses the same projection. An unknown version leaves the last understood state intact.

[RunStatus](../crates/carve-net/src/results.rs) v1 changes only on a view or world change, zone or Practice validity change, or completion update. It identifies the crossing by serial and source tick and retains its mode statistics, old records and launch rank with population. Writer results and the matching rank publication enrich that same crossing. The existing timer readout carries elapsed Practice time. Validity, start and end occupancy and clocked checkpoint bits come from RunStatus. An unclocked crossing has no time or comparisons and Practice has no ranked outcome or timer tone.

The optional [browse](../crates/carve-net/src/browse.rs) and [tool](../crates/carve-net/src/tools.rs) messages start with format byte 1. BrowseAsk and Browse carry a nonzero request serial. A same-transport Leave retires old actions and pending pages while preserving the client serial counter. Pages and notices share one bounded outbox per link. The server waits for the previous publication’s acknowledgement before publishing another page and activating its record handles. A catalog page has up to 24 maps. A record page has up to ten rows, a server generation, the selected board and group cutoffs. The server resolves Spec and Ghost by generation and zero-based row against its own record handles. A display token can only highlight an active comparison. A failed jump leaves the visible snapshot valid.

**Copy link** uses an ordered `!top link` request against the pinned generation and row, a published finish serial, or the current replay view epoch. A private reply returns the selection and numeric record ID. The client matches that selection to a recent click in the same world, then builds the URL with the connected address and optional local cursor. The clipboard helper runs off the frame thread. Older Hubs can still open explicit record links through `!spec record` but may lack copy support. Playback needs the matching map revision and rate on the connected world.

Catalog rows and WR use the same Main · Normal board identity for times. If an inactive map needs course discovery, the worker resolves it without mounting a world and keeps only the board key and counts for that map and saved zone digest. An unavailable row has no times or counts and displays a dash for its format. Local file scans use only known SQLite metadata.

A newer search can replace a queued search. Keep ordered clicks across acknowledgements with a limit of eight pending requests per endpoint. The Hub starts at most one query per peer every 80 ms. A single worker handles inactive maps with up to 32 outstanding tasks. Current boards use the mounted projection. Tools carries private comparison labels, the accepted nomination, three saved times, remaining finish time and up to 15 checkpoints. A nonempty checkpoint list includes the owner’s track so another player’s camera cannot relabel it. The list and scoreboard use stage zero for a linear Main course. Tapes stay with the runner.

The first two comparison slots use the existing View fields. A second sparse Peers window carries up to four additional poses and a displaced comparison if a replay camera borrows a View slot. Its first entry holds the marker `u32::MAX` with no pose. The following six positions reserve IDs `u32::MAX - 6` through `u32::MAX - 1`. Only poses with the current epoch and snapshot tick can render. This leaves real player interest and the base snapshot codec intact.

### Tables

Sheet carries format 1, the selected track and stage (`u16` each), style byte, stage count (`u16`), a counted list of bonus tracks, a counted list of complete map stems, two column tags and the bounded five-row table including its generation. Counts are bytes. Unknown column tags fall back to text. Table kinds are Records (0), Styles (1), Maps (2) and Saves (5). Kinds 3, 4, 6 and 7 are reserved.

Ask carries a nonzero generation and a choice. Choices are Pick (1), Watch (2), Previous (4), Next (5), Alternate (6), Close (7) and Board (8). Tag 3 is reserved. The server resolves the row against its own snapshot and rejects stale generations or changed attempts.

### Directories and travel

A fresh encrypted Join ending in `LBY` and byte 1 requests mapless membership. It uses no movement input. The client sends an idle Status heartbeat once per second. A direct world client can opt in with BrowseAsk. The private Session reply appends `HS`, version 1, length 4, the VIP bit, membership kind (0 lobby, 1 channel, 2 solo) and a little-endian channel ID or zero. Only the original signed CRR2 prefix is a resume ticket. The server rechecks eligibility during travel. Neither membership nor VIP status enters the shared Hub directory. Leave keeps the authenticated link and releases the world seat. Disconnect releases the link.

Between Leave and acknowledgment of the Lobby Session, an authenticated input packet can still arrive from the old world. The Hub checks the packet and counts it in `carve_udp_retired_inputs_total`. It discards all movement and command text without refreshing the idle timeout. Malformed batches, input on a fresh Lobby join and movement after acknowledgment still fail validation.

Hub starts with format byte 1, landing channel ID (`u16`), public population (`u32`) and a byte count of up to 32 rows. Hidden worlds contribute neither a row nor a count. Integers are little-endian. Strings carry a one-byte UTF-8 length.

- A `u16` length bounds each row. Its fields are channel ID (`u16`), epoch (`u32`), state byte, flags, players and capacity (`u16` each), tier byte, label and optional map stem. A zero tier or empty stem means unknown. Epochs are unique when nonzero. Dormant rows use epoch zero and distinct channel IDs. Unknown row tails are skipped and unknown states disable navigation.
- State values 0–4 are Dormant, Preparing, Active, Overtime and Draining. Flag bits 0, 1, 2, 5, 6 and 7 are channel, rotating, locked, unranked, watch-only and restricted. Labels fit 32 bytes. When full stems would overflow the byte budget, the encoder omits the longest map hints first and preserves every destination.
- Navigate carries a byte tag followed by a nonzero identifier. Watch (1) takes a session ID (`u32`), World (2) an epoch (`u32`) and Channel (6) a channel ID (`u16`). Tags 0 and 3–5 are reserved.

Hello and public discovery always use public gravity. After the stateless cookie, a returning Prove can append a session ID and transfer serial (`u32` each) plus a 64-byte client signature binding both to the cookie and ephemeral client key. Serial zero selects the previously authorised generation when its server-side grant is still valid. A nonzero serial permits only a manifest preflight for that session's outstanding Prepare. An ordinary Join cannot redeem it. The encrypted exchange verifies the lease and account again. The old player keeps playing until Prepared, Commit and Enter succeed. Both Commit and Enter recheck access and the initiating attempt.

The Hub sets bit 31 of a nonzero transfer serial for automatic moves. The client prepares those scenes silently while gameplay continues. Explicit transfers use a clear high bit. Comparisons, preflight signatures and Enter use the entire serial in both cases. The CRV20 layout is unchanged.

The live manifest and active course use the effective movement digest. This is separate from the composite rules manifest. Single-launch starts introduced a distinct identity in 2.6d. Peers that send their earlier course identity now fail that live check, so update the Hub and clients together. The archive verifier can select historical movement from the recorded digest before applying commands and checking the board fingerprint. All other courses retain their previous identity.

Cold FastDL runs before admission. Requests identify the client version and allow ten seconds for response headers. Each body read has a five-second stall timeout, with no global body deadline. In-session Prepare allows 90 seconds for local-only destinations and 30 minutes for destinations advertising FastDL. The active connection must keep sending inputs or Lobby heartbeats. Ten seconds of silence expires that transport. Retiring a destination can also withdraw an offer. Once the server publishes Commit, Enter still has 12 seconds.

Automatic preparation shares a Hub-wide budget across prewarm and idle moves. It refills one credit per 8 ms and holds four credits. FastDL offers cost two credits to allow for a catalog and a final check. Other offers cost one. A locally verified authenticated transfer can skip the catalog entirely. A catalog exchange retries only a rate-limit refusal with jitter and cancellation checks. Join does not use this retry loop.

### Context

Each field starts with a one-byte tag and a two-byte little-endian length. Required tags are map (1), track (3), style (4), tick interval in ns (5) and maximum velocity (6). The optional, zero-length tag 19 marks a historical imported WR. Its absence clears the badge. Missing optional values clear previous fields. Unknown tags skip by length, including the retired vote tag 20. The world and view epochs (21, 22) are little-endian `u32` values. Zero is omitted and matches only zero. The viewer discards mismatched cards. Tag 23 carries the subject’s authoritative `u64` serial during a run, so a rearm can invalidate a pending gesture even across an identical HUD snapshot. A spectator never adopts another runner’s serial. Spectator changes coalesce at the source to one per second. Unknown reliable keys receive selective acknowledgements without retaining a payload.

## Socket budgets

Each standalone server or Hub requests `8192 × next_power_of_two(max(32, capacity))` bytes for each UDP buffer. At 500 players this requires Linux `net.core.rmem_max` and `net.core.wmem_max` of at least 4,194,304 bytes. Check the policy with `sysctl net.core.rmem_max net.core.wmem_max` before qualification. Linux normally reports twice the request through `getsockopt`, including kernel accounting. A lower effective queue can serve games but invalidates the load result. Carve never changes the host policy. The Hub exports requested, receive and send buffer sizes in bytes and a `carve_udp_qualified` flag.

The endpoint yields at its receive deadline or packet budget. Queued datagrams remain on the socket. Inspect `carve_udp_deadline_yields` and `carve_udp_drain_yields` together with Linux `Udp:RcvbufErrors`, packet reconciliation and the per-world release-to-completion histograms. `late_resets_total` counts every expired wall-clock slot once. Catch-up steps keep the original simulation clock. `late_ticks_total` counts completions exceeding a full interval.

Run `tools/bench/pg-cluster.sh python3 tools/qualify/run.py wire load` on a clean revision. The local fixture runs a real signing Hub and a separate open-loop UDP process, checks PostgreSQL independently and captures the generator's userspace polling resolution alongside the snapshot inter-arrival jitter. The two arms alternate the order of the 150 and 500 runner workloads. These are local functional results only. VPS CPU, link bandwidth and service deadlines require two external hosts.

### Unknown presentation tags

Readers keep the surrounding message when a newer peer uses an unknown
presentation tag. An unknown `TimerTone` falls back to `Split` in snapshots
and leaves the optional finish tone unset in context updates. Unknown
`NoticeTone` and `Column` values decode as `Plain` and `Text` respectively.
