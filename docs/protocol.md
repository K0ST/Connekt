# Wire Protocol (CK v1)

Binary wire protocol shared by Rust (`connekt-hub`), Android, iOS/macOS, and Browser (`@connekt/client`).

**One version (`0x01`), three reliability levels**: unsequenced (Browser/H5), single-lane sequenced `reliable_failover`, and domain-scoped `multipath_v1` (Android, iOS/macOS, Rust Hub — negotiated in `HELLO` / `HELLO_ACK` `caps` using `FLAG_HAS_SEQ = 0x02` and `ACK = 0x06`).

## 1. Session flow

1. **Handshake (within `5s`)**. The Client sends `HELLO` (`0x01`). The Hub verifies `app_id`, connection policy and pairing requirements before peer lookup or session resume. On verified USB, the Hub can run a [USB pairing challenge](#usb-pairing-and-encrypted-lan). On success the Hub sends `HELLO_ACK` (`0x02`) and `PEER_LIST` (`0x05`).
2. **Traffic & heartbeats**: Business frames (`DATA`, `REQ`, `RESP`, `STREAM_*`) flow unsequenced or sequenced. Clients send `PING` every `10s`; Hub replies `PONG` on the same physical pipe; idle pipes close after `30s`. With `multipath_v1`, active sessions also exchange 2-second 8-byte RTT probes.
3. **Disconnect**: Non-reliable sessions remove the peer and send `STREAM_CLOSE(PEER_OFFLINE)` immediately. Reliable sessions fail over to a warm standby link or hold the session and open streams for `session_resume_timeout` (`10s` default).

## 2. Binary framing

All multi-byte integers are **Big-Endian**.

```text
 0      2      3      4      5           9          13          15          19          (27)
+------+------+------+------+-----------+-----------+-----------+-----------+-----------+---------------+---------------+
|Magic | Ver  | Type |Flags |   ReqID   | StreamID  | HeaderLen |PayloadLen | Seq (opt) | Header (JSON) | Payload (raw) |
| (2B) | (1B) | (1B) | (1B) |   (4B)    |   (4B)    |   (2B)    |   (4B)    | (0 or 8B) |  (HeaderLen)  |  (PayloadLen) |
+------+------+------+------+-----------+-----------+-----------+-----------+-----------+---------------+---------------+
                                                                             ^ iff (Flags & 0x02) != 0
```

| Field | Size | Details |
| :--- | :--- | :--- |
| `magic` | 2B | `0x43 0x4B` (`"CK"`). Disconnect on mismatch. |
| `version` | 1B | `0x01`. |
| `frame_type` | 1B | See [2.2 Frame types](https://connekt.mobra.dev/protocol#_2-2-frame-types). |
| `flags` | 1B | `0x01` = `FLAG_IS_ERROR` (business, relayed); `0x02` = `FLAG_HAS_SEQ` (session-scoped, stripped on relay); `0x04..0x80` reserved (`0`). |
| `req_id` | 4B | Monotonic `u32 >= 1` on `REQ`, echoed on `RESP`; `0` elsewhere. |
| `stream_id` | 4B | Non-zero `u32` on `STREAM_*`; sequence domain ID on `multipath_v1` `ACK` (`0` = Lane 0, `> 0` = stream); `0` elsewhere (see [Stream IDs and direction](#stream-ids-and-direction)). |
| `header_len` | 2B | UTF-8 JSON length (`0..=65535`). |
| `payload_len` | 4B | Raw payload length (default max `16 MiB`). |
| `seq` | 0B / 8B | Present iff `(flags & 0x02) != 0`; monotonic `u64 >= 1` per direction (and per sequence domain under `multipath_v1`). |

Over WebSocket, each Binary message carries **one exact frame** (`19 + (8 if sequenced else 0) + header_len + payload_len` bytes).

### 2.2 Frame types

| Value | Name | Direction | Sequenced? | Purpose |
| :--- | :--- | :--- | :---: | :--- |
| `0x01` | `HELLO` | Client -> PC | No | Peer identity, `app_id`, metadata, optional `session_id`, `caps`, `last_rx_seq`, `stream_rx_seqs`. |
| `0x02` | `HELLO_ACK` | PC -> Client | No | `hub_id`, `app_id`, `accepted_peer_id`, heartbeat, `lan_urls`, `caps`, `last_rx_seq`, `stream_rx_seqs`, `resumed`, optional `pairing` / `connection`. |
| `0x03` / `0x04` | `PING` / `PONG` | Both | No | Heartbeats and 8-byte BE microsecond RTT probes (empty header, <= 256 payload bytes). USB pairing challenges and AOA open markers use JSON headers with empty payloads. |
| `0x05` | `PEER_LIST` | PC -> Client | No | Full peer snapshot (header JSON, or payload JSON when `peer_list_payload_v1` is negotiated for large rosters). |
| `0x06` | `ACK` | Both | No | Cumulative `u64` BE `ack_seq` (27 B fixed). `stream_id == 0` acknowledges Lane 0; `stream_id > 0` acknowledges that stream under `multipath_v1`. |
| `0x10` | `DATA` | Both / Relayed | Yes* | Unidirectional message (unicast, `dsts`, or `"*"`). |
| `0x11` / `0x12` | `REQ` / `RESP` | Both / Relayed | Yes* | 1-to-1 correlated RPC (`FLAG_IS_ERROR` on error). |
| `0x20` | `STREAM_OPEN` | Both / Relayed | Yes* | 0-RTT stream open with `RouteHeader` + optional `meta`. |
| `0x21` | `STREAM_CHUNK` | Both / Relayed | Yes* | Raw chunk (`header_len = 0`, 64 KiB default). |
| `0x22` | `STREAM_CLOSE` | Both / Relayed | Yes* | Clean EOF (`flags & 0x01 == 0`) or error/reject/cancel (`FLAG_IS_ERROR`). |

*\*Sequenced only when `reliable_failover` is negotiated. Control frames (`0x01..0x06`) never set `FLAG_HAS_SEQ`.*

## 3. Identity, app isolation & routing

### 3.1 Identifiers
- **`peer_id`**: Opaque routing key per app/tab (non-empty, never `"pc"` or `"*"`), identical across a mobile app's USB and LAN links.
- **`device_id`**: Groups multiple apps/tabs on one device; never a routing destination.
- **`session_id`**: Per-process epoch ID shared across a client's USB + LAN links for `reliable_failover` and `multipath_v1`.

### 3.2 App isolation lifecycle (`app_id`)

1. **Port selection**. The standalone Hub uses the defaults below. The Node.js and Python Hub SDKs request a free port for local control and browser interfaces. Whenever LAN is allowed and pairing is enabled, the Hub also opens a dedicated encrypted TLS listener (`wss://`) for paired mobile apps and wireless pairing (`/pair`).
   - Default group (`""`): listens `0.0.0.0:9527`, ADB `19527`, `usbmux` `19530..=19539`.
   - Named group (`!= ""`): listens `0.0.0.0:0` when `--listen` is omitted; USB ports use FNV-1a over trimmed UTF-8 `app_id`: `base = 20000 + (hash % 4000) * 11` (ADB = `base`, `usbmux` = `base+1..=base+10`). Different IDs can hash to the same port (e.g. `"app.208"` and `"app.352"`), so port equality never proves group match.
2. **Discovery**: UDP probes/beacons and Bonjour TXT carry `app_id`; named Hubs answer only exact matches.
3. **Handshake**: Hub verifies `hello.app_id.trim() == hub.app_id` **before** peer lookup or session resume.

| Case | Wire (`HELLO` / `HELLO_ACK`) | Control HTTP / WS |
| :--- | :--- | :--- |
| **Default (`""`)** | Accepted; `HELLO_ACK` omits `app_id`. | Accepted without `?app_id=`. |
| **Matching (`"alpha"`)** | Accepted; `HELLO_ACK` includes `"app_id": "alpha"`. | Accepted with `?app_id=alpha`; `peer_list` includes `"app_id"`. |
| **Mismatch** | Hub closes socket without `HELLO_ACK` (existing sessions untouched). Client mismatch fails with `APP_ID_MISMATCH`. | HTTP `409 Conflict` (`APP_ID_MISMATCH`) + header `x-connekt-error` (except `/health` without `?app_id=`). |

### 3.3 Core JSON headers

#### `HELLO` (`0x01`)
```json
{
  "app_id": "demo",
  "peer_id": "a1b2c3d4/com.demo.shop",
  "device_id": "dev-9f8e7d6c",
  "package_name": "com.demo.shop",
  "app_name": "Demo Shop",
  "process_name": "com.demo.shop",
  "pid": 14820,
  "platform": "android",
  "model": "Pixel 9",
  "manufacturer": "Google",
  "os_version": "15",
  "transport": "adb",
  "sdk_version": "0.4.0",
  "session_id": "sess-7f3a9c12",
  "caps": ["reliable_failover", "multipath_v1", "connection_policy_v1", "usb_pairing_v1", "parallel_links_v1", "peer_list_payload_v1"],
  "last_rx_seq": 12,
  "stream_rx_seqs": {
    "1": 48
  }
}
```

#### `HELLO_ACK` (`0x02`)
```json
{
  "app_id": "demo",
  "hub_id": "hub-9f2a4c01e7b3d812a5c6d7e8f9012345",
  "hub_version": "0.4.0",
  "accepted_peer_id": "a1b2c3d4/com.demo.shop",
  "heartbeat_interval_ms": 10000,
  "lan_urls": ["ws://192.168.1.10:9527/ws"],
  "caps": ["reliable_failover", "multipath_v1", "connection_policy_v1", "usb_pairing_v1", "parallel_links_v1", "peer_list_payload_v1"],
  "last_rx_seq": 5,
  "stream_rx_seqs": {
    "1073741824": 19
  },
  "resumed": true
}
```

Each Hub instance has a random 128-bit `hub_id` (`hub-<32 hex>`). Both sides advertise supported capabilities in `caps`.

#### Session connection policy & custom transports

A native Client advertises `connection_policy_v1` in `caps` alongside `reliable_failover` and may include `"connection": {"allow":["usb","lan"],"prefer":["lan"]}` in `HELLO`. Omission preserves the defaults. A capable Hub echoes the capability in `HELLO_ACK` and returns the negotiated `connection` when either end sets a policy. The Hub alone supplies `wired_usb: true` when its local transport verifies a physical cable; each link must qualify independently.

The allowed set is the intersection of Hub and Client policies. The Hub keeps the first nonempty preference list after filtering (Hub first, then Client; USB wins by default). A preference cannot add a disallowed connection. Reconnects and additional links must keep the same requested and negotiated rules. A Client that requires USB receives no LAN hints.

On rejection, a capable Client receives `connection_error` in the reply before close:

| `connection_error` | Cause |
| :--- | :--- |
| `INVALID_CONNECTION_POLICY` | Malformed, empty, duplicate or unsupported `allow` / `prefer` values. |
| `NO_COMMON_TRANSPORT` | Hub and Client allowed transport sets have an empty intersection. |
| `TRANSPORT_NOT_ALLOWED` | This link's transport kind is disallowed by the negotiated policy or Android USB mode. |
| `USB_NOT_VERIFIED` | A USB transport lacked local host verification of a physical cable. |
| `POLICY_MISMATCH` | Reconnect or relay attempted between incompatible policies. |
| `PAIRING_REQUIRED` | Non-loopback LAN link or previously paired peer connected without a valid paired TLS credential. |
| `TLS_REQUIRED` | A `pairing_token` was presented over a non-TLS (plaintext) listener. |

**Custom transports and physical groups:** Third-party transports register a custom `TransportKind` name (`TransportKind::Custom(name)` in Rust; `StreamTransportClient` on Android; `attachTransport` on Swift) and may declare a `physical_group` / `physicalGroup` (`1..=64` ASCII `[A-Za-z0-9._-]`). Valid custom groups are namespaced as `"custom:<group>"` so they never collide with built-in `"usb"`, `"lan"`, or `"relay"` groups; omitting a group defaults to `"custom"`. Custom transports:
- Cannot be combined with an explicit built-in `transports` policy (`with_transports(...)` in Rust or non-null `transports` on Android/iOS), because explicit policies allow only built-in `usb` and `lan`.
- Require `PairingMode::Optional` on Swift `attachTransport` (and `config.transports == nil`).
- Never qualify as verified wired USB (`wired_usb`) and cannot bootstrap USB pairing credentials.

[Session and forwarding rules](./guide/architecture.md#connection-policy) apply in both directions. Messages skip incompatible destinations; forwarded requests and streams reject incompatible routes.

#### USB pairing and encrypted LAN {#usb-pairing-and-encrypted-lan}

A Client advertising `usb_pairing_v1` proves ownership of its installation's P-256 private key by signing a fresh Hub challenge on a verified USB connection. Its accepted `HELLO_ACK` can then carry a `pairing` object with `hub_id` (stable SHA-256 hex fingerprint of the Hub's TLS certificate DER), `tls_sha256` (lowercase SHA-256 of the certificate DER), `token` (32-byte lowercase hex client bearer credential) and `urls` (`wss://` candidates). The outer `hub_id` still identifies the current Hub process. Discovery beacons carry the public `pairing_hub_id` and candidate addresses. On each TLS connection, the Client verifies the pinned certificate digest before sending `pairing_token` in the encrypted `HELLO`. Store credentials privately and never expose them in logs or discovery replies.

| USB handshake | Fields and encoding |
| --- | --- |
| Client sends `HELLO` | `pairing_public_key` contains the uncompressed P-256 public key (65 bytes, `04` + 128 lowercase hex chars). |
| Hub sends `PING` | `pairing_hub_id` identifies the saved Hub identity. `pairing_challenge` is a fresh 32-byte random value encoded as lowercase hex. |
| Client sends `PONG` | Sign the UTF-8 text `Connekt USB pairing v1\n<hub_id>\n<challenge>` with ECDSA P-256 SHA-256. Send the DER signature as lowercase hex in `pairing_signature`. |

Challenge frames have empty payloads. A previously paired Client can prove its identity on a new USB connection even when its policy allows only USB, in which case the Hub omits the wireless credential from its reply.

#### Wireless pairing (`/pair`)

The Hub's TLS listener also serves a JSON-over-WebSocket pairing endpoint at `wss://<host>:<tls_port>/pair` supporting three methods (`"qr"`, `"code"`, and `"approval"`). Messages are capped at 16 KiB with a 10-second per-step timeout (60 seconds waiting for Hub approval).

**QR payload URI:**

```text
connekt://pair?v=1&h=<pairing_hub_id>&s=<32-hex-secret>&u=<percent-encoded wss url>[&u=...][&a=<percent-encoded app_id>]
```

Every flow begins with the Client sending `pair_hello` (`type: "pair_hello"`, `version: 1`, `method`, `app_id`, `peer_id`, device metadata, and `pairing_public_key` uncompressed P-256 hex):

1. **QR (`"qr"`):** Client connects over TLS, verifies the server certificate SHA-256 matches `h`, and sends `secret: <s>` in `pair_hello`. Hub validates the constant-time 128-bit secret and replies `pair_challenge` (`pairing_hub_id`, `challenge`). Client replies `pair_prove` with its ECDSA P-256 DER `signature` over `Connekt wireless pairing v1\n<hub_id>\n<challenge>`. Hub consumes one use of the code and sends `pair_complete` containing `pairing` (`hub_id`, `tls_sha256`, `token`, `urls`).
2. **6-digit short code (`"code"` — CPace-X25519 + Elligator2 PAKE):** Client includes a fresh 16-byte lowercase hex `client_nonce` in `pair_hello`. Hub generates a 16-byte `hub_nonce` and ephemeral scalar `yb_scalar`, computes `sid = SHA256("Connekt CPace sid v1\n" || app_id || "\n" || client_nonce || "\n" || hub_nonce)`, maps the password + Hub TLS certificate fingerprint to Curve25519 via Elligator2 (`u_G = Elligator2(SHA512("Connekt CPace255 v1\n" || code || "\n" || tls_sha256 || "\n" || hex(sid))[0..32])`), computes `Yb = X25519(yb_scalar, u_G)`, and sends `pair_pake_init` (`pairing_hub_id`, `hub_nonce`, `pake_hub_pub`). Client derives the same `u_G` using the observed TLS certificate digest (preventing MITM), computes `Ya`, `K = X25519(ya_scalar, Yb)`, `ISK = SHA256("Connekt CPace ISK v1\n" || K || Ya || Yb || tls_sha256 || sid || pairing_public_key)`, `client_mac = HMAC-SHA256(ISK, "client-confirm")`, and signs `Connekt wireless pairing v1\n<hub_id>\n<sid_hex>\n<client_mac>` with its P-256 key in `pair_pake_finish`. Hub verifies both MAC and signature (invalidating the code after 5 failed attempts) and replies `pair_complete` with `hub_mac = HMAC-SHA256(ISK, "hub-confirm")` and the `pairing` offer. Client verifies `hub_mac` before pinning `tls_sha256` and persisting `token`.
3. **LAN discovery + SAS approval (`"approval"`):** Hub sends `pair_commit` (`pairing_hub_id`, `commit_h = SHA256(nonce_h)`). Client replies `pair_prove` with a fresh 32-byte `nonce_c` and its P-256 signature over `Connekt approval v1\n<hub_id>\n<commit_h>\n<nonce_c>`. Hub reveals `nonce_h` in `pair_reveal` (`expires_in_ms: 60000`). Both sides verify `SHA256(nonce_h) == commit_h` and compute the 6-digit SAS code: `u32_be(SHA256("Connekt SAS v1\n" || tls_sha256 || "\n" || pairing_public_key || "\n" || nonce_h || "\n" || nonce_c)[0..4]) % 1_000_000`. Once the user approves the matching code on the Hub, Hub sends `pair_complete` with the `pairing` offer; Client pins `tls_sha256` and saves `token`.

On any failure, Hub sends `{"type":"pair_error","code":"...","message":"..."}` (such as `APP_ID_MISMATCH`, `PAIRING_DISABLED`, `INVALID_PAIRING_CODE`, `NO_ACTIVE_CODE`, `INVALID_SIGNATURE`, `PAIRING_REJECTED`, `PAIRING_TIMEOUT`, `PAIRING_UNAVAILABLE`, `HUB_CLOSED`) and closes the socket.

#### Parallel LAN connections (`parallel_links_v1`)

The Hub and native Clients can negotiate `parallel_links_v1` alongside `reliable_failover`. Only after the Hub acknowledges both capabilities may a Client open a second LAN socket (`path_id: "secondary"`) with `join_hub_id` copied from `HELLO_ACK.hub_id`:

```json
{
  "caps": ["reliable_failover", "multipath_v1", "parallel_links_v1"],
  "path_id": "secondary",
  "join_hub_id": "hub-9f2a4c01e7b3d812a5c6d7e8f9012345"
}
```

A join must keep the exact same app, peer, device, package and session identifiers and can never create a new session; the Hub rejects incomplete or mismatched joins without replacing the existing session. The Client verifies that `HELLO_ACK` names the expected Hub, app and peer, confirms both capabilities and sets `resumed: true`. Only the loss of the last usable connection starts the grace period.

#### Multipath reliable lanes (`multipath_v1`)

Native peers and the Hub negotiate `multipath_v1` in `caps` alongside `reliable_failover` to enable concurrent multi-link delivery without head-of-line blocking:

- **Domain-scoped sequence spaces & ACKs:**
  - **Lane 0 (`stream_id == 0`)** sequences `DATA`, `REQ`, and `RESP` in their own sequence space and is acknowledged with `ACK(stream_id = 0, ack_seq)`.
  - **Per-stream domains (`stream_id > 0`)** give every `STREAM_OPEN`, `STREAM_CHUNK`, and `STREAM_CLOSE` stream its own independent sequence space starting at `seq = 1`, acknowledged with `ACK(stream_id, ack_seq)`.
  - On resume, `HELLO` and `HELLO_ACK` exchange `stream_rx_seqs` (`{ "<stream_id>": <last_contiguous_seq> }`) alongside `last_rx_seq` (Lane 0) so only unreceived frames in each domain are replayed.
- **Active RTT probing (2s interval):** Every 2 seconds on idle healthy links, endpoints send a `PING` carrying an 8-byte big-endian monotonic microsecond timestamp. Echoed `PONG` timestamps update per-link EWMA RTT and jitter (`alpha = 0.25`) exposed via `ConnectionInfo.paths`.
- **Stream close tombstones (60s TTL / 256 cap):** When an inbound stream receives `STREAM_CLOSE`, the receiver removes its reorder buffer and records `(stream_id -> final_seq, closed_at)` for 60 seconds (capped at 256 entries). Late duplicate tail frames with `seq <= final_seq` are silently dropped and re-ACKed cleanly without re-creating stream state.
- **`REQ` deduplication (1024 entries):** Each session keeps a bounded `ReqDedupCache` of the 1,024 most recent `req_id` values to prevent duplicate `REQ` handler execution if a frame is replayed across links.
- **Sticky stream affinity with anti-ping-pong hysteresis (35% / 3s):** Lane 0 selects the highest-preference lowest-latency healthy link. Each stream pins to its selected link (or explicit `_mp_group` for multipath files) and migrates to another healthy link only if the candidate's score (`estimated_latency_ms + 1.5 * jitter_ms`) improves by at least **35%** (`best_score < current_score * 0.65`) continuously for **3 seconds**. If the pinned link disconnects or becomes unhealthy, the stream migrates immediately.

#### `PEER_LIST` (`0x05`)
Same `PeerInfo` fields as [HTTP `/api/v1/peers`](https://connekt.mobra.dev/control-api#get-api-v1-peers), pushed on topology changes. Suspended reliable peers keep an entry with `"transports": []` until resume or grace expiry. Clients advertising `peer_list_payload_v1` accept large rosters encoded as UTF-8 JSON in the frame payload with header `{"body":"peers_json_v1"}` (within the 16 MiB payload limit).

#### `DATA`, `REQ`, `RESP`, `STREAM_OPEN`
```json
{
  "src": "pc",
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "network"
}
```

- **Anti-spoofing**: Hub always overwrites `src` with the connection's authenticated `peer_id`.
- **Multicast**: Optional `dsts: [...]` on `DATA` and `STREAM_OPEN` (if `"*"` appears anywhere in `dsts`, it escalates to broadcast).
- **`REQ` / `RESP` relay**: For Peer A -> Peer B `REQ`, the Hub allocates a Hub-scoped `hub_req_id` on the Hub -> Peer B leg, verifies `RESP` comes from Peer B, and restores Peer A's original `req_id` on the return leg.
- **Error `RESP` / `STREAM_CLOSE`**: Set `FLAG_IS_ERROR` (`0x01`) with `err_code` (`PEER_OFFLINE`, `TIMEOUT`, `NO_HANDLER`, `HANDLER_ERROR`, `INVALID_REQUEST`, `INTERNAL_ERROR`, `STREAM_REJECTED`, `STREAM_CANCELLED`) and `err_msg`.

##### Stream IDs and direction

The same rules apply to every connection, with or without reliable failover.

| Who opens the stream | Required `stream_id` |
| :--- | :--- |
| Device, browser or [Control WebSocket](/control-api) client | A nonzero **odd** `u32`, such as `1`, `3` or `5` |
| Hub, including streams it forwards | An **even** `u32` in `0x40000000..=0x7ffffffe` |

Use the ID from the open frame for all chunks and the close frame on that connection. When forwarding a stream, the Hub assigns a new even ID for the receiving connection.

### 3.4 File transfers

The [File API](./file-transfer.md) reuses CK requests and streams on the internal channel `__connekt.file.v1/<channel>`, keeping file traffic isolated from the application's own stream handlers.

Each request is UTF-8 JSON with `op`, a stable file `id` and a fresh random `attempt` per recipient. Both `id` and `attempt` must be nonblank strings of at most 256 UTF-8 bytes each. Match the source, channel, ID and attempt on both requests and streams. Use JSON numbers for byte counts. Each response includes a `status`.

#### File transfer sequence

Use a nonblank `name` of at most 255 UTF-8 bytes. Reject `/`, `\`, `:`, control characters (U+0000–001F and U+007F–009F), and names ending in a space or period. Compare the part before the first period without regard to case and reject `CON`, `PRN`, `AUX`, `NUL`, `COM1` through `COM9` and `LPT1` through `LPT9`, even with extensions.

1. **Offer.** Send `op: "offer"`, `name`, `size` (bytes or `null`), `mime` (string or `null`) and optional `meta` (string keys and values fitting in 8 KiB of compact UTF-8 JSON; entire request <= 16 KiB). Wait for `{"status":"accepted","window":262144}` before sending bytes. Refusals return `{"status":"rejected","reason":"..."}`.
2. **Queue.** The Hub admits four active transfers and up to 64 queued targets across channels (default one active transfer per direction for each pair of peers, plus an optional small-file slot of <= 64 KiB when opted in with `small_file_slot_v1: true`). On `{"status":"queued"}`, repeat the offer with the same attempt after ~100 ms (bounded to 10x the operation timeout). A full queue returns `failed` with reason `QUEUE_FULL`.
3. **Transfer (single-stream).** Open one stream per accepting recipient with `meta: {"file":"1","id":"...","attempt":"..."}`. Send chunks of up to 65,536 bytes. Before exceeding the window, query `op: "progress"` for `{"status":"receiving","bytes":N}`. Only advance on valid cumulative writes.
4. **Commit.** After clean stream close, send `op: "commit"` with `size` and lowercase hex `sha256`. While the receiver replies `receiving`, repeat `commit` with the same attempt. Only clean completion, matching length and SHA-256, and atomic save permit `{"status":"saved","id":"...","name":"...","size":N,"sha256":"..."}`. Neither `ACK` nor `STREAM_CLOSE` confirms a save.
5. **Stop.** `op: "cancel"` deletes unfinished partial data and returns `cancelled` (keeping any committed copy). `op: "interrupt"` releases the current attempt while retaining verified multipath blocks for a later resume. Unknown or expired attempts return `unknown`. Lost final commit confirmation produces `unconfirmed` (`CONFIRMATION_UNKNOWN`).

The receiver caches recent results for up to 120 seconds (max 256 records). While a saved receipt is cached, a repeated `commit` for the same attempt returns that receipt only if `size` and `sha256` match; a new `offer` with the same sender, channel and `id` under a different `attempt` returns `rejected`. Never automatically resend file bytes on `CONFIRMATION_UNKNOWN`.

#### Multipath and resumable file transfers (`file_multipath_v1`)

For regular files of **256 KiB or larger** between native peers (Rust, Node.js/Python via Rust sidecar, Android, iOS/macOS), senders extend the file offer to negotiate random-access block transfer and resume:

- **Fast content fingerprint (`fp1:`):** `fp1:<64 lowercase hex>` = `SHA256("ckfp1:" || u64_be(size) || head || mid || tail)` where `head`, `mid` (centered at `(size - 65536) / 2`), and `tail` are 64 KiB slices (for files <= 64 KiB, `head` is the entire file and `mid`/`tail` are empty).
- **Extended offer JSON:** adds `"fingerprint": "fp1:..."`, `"multipath": true`, `"chunk_size": <bytes>` (`65536` for < 1 MiB, `262144` for 1–8 MiB, `1048576` for >= 8 MiB), and `"verify_progress_v1": true`.
- **Extended acceptance JSON:**
```json
{
  "status": "accepted",
  "window": 262144,
  "multipath": true,
  "receiver_window": 2097152,
  "chunk_size": 1048576,
  "completed_ranges": [[0, 2097152]],
  "verify_progress_v1": true
}
```
  `receiver_window` bounds total in-flight unreceived bytes (default 2 MiB, sender clamps up to 8 MiB). `completed_ranges` lists merged `[start, end)` intervals already verified on disk from a resume checkpoint. When both sides negotiate `verify_progress_v1: true`, `progress` exchanges can report `verified_bytes` during full-file SHA-256 verification to keep inactivity deadlines alive on large files.
- **Worker streams and 12-byte block framing:** For files >= 2 MiB with multiple healthy physical path groups, the sender opens one worker stream per group (up to 3 groups; 1 worker below 2 MiB) with `STREAM_OPEN` metadata `{"file":"1","mp":"1","id":"...","attempt":"...","_mp_group":"<group>"}`. Each block transmitted on a worker stream starts with a **12-byte big-endian header**:
```text
 0                   8           12
+-------------------+-----------+---------------------------+
| offset (u64 BE)   | len (u32) | block payload (len bytes) |
+-------------------+-----------+---------------------------+
```
  Blocks are sliced across `STREAM_CHUNK` frames (up to 64 KiB each) and written at `offset` in the receiver's partial file. Work-stealing and tail-end takeover may re-dispatch an in-flight block over a faster worker; duplicate writes to the same offset are idempotent.
- **Resume checkpoint format (`.ckresume.json`):** Keyed by `key = SHA256(src || 0x00 || channel || 0x00 || name || 0x00 || fingerprint || 0x00 || u64_be(size))[0..24]` (24 lowercase hex chars). Stored as `.connekt-resume-<key>.part` and `.connekt-resume-<key>.ckresume.json` inside an SDK-owned `.connekt-file-state/` directory (mode `0700` with `owner` marker on Rust/iOS/macOS; target/staging directory on Android):
```json
{
  "version": 1,
  "src": "a1b2c3d4/com.demo.shop",
  "channel": "assets",
  "fingerprint": "fp1:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "size": 16777216,
  "completed_ranges": [[0, 2097152], [4194304, 6291456]],
  "updated_at_ms": 1764759612345
}
```
  Exclusive per-checkpoint leases prevent concurrent writers from corrupting the same partial file (a busy checkpoint returns `failed` with reason `QUEUE_FULL`; unsupported locking reports `DESTINATION_UNAVAILABLE`). Checkpoints expire after 24 hours and are deleted immediately on explicit `cancel` or successful commit.

## 4. Reliable failover & interoperability

- **Resume and replay.** When the active connection changes within the same `(peer_id, session_id)`, replay unacknowledged frames (`seq > remote_last_rx_seq`, and per-stream `stream_rx_seqs` under `multipath_v1`). Adding or removing a standby alone does not trigger replay. Fresh sessions reset to `seq = 1` and ignore stale cursors. Out-of-range `ACK`s (`0` or `> last_sent_seq`) are ignored.
- **Buffers & ACKs**: `4 MiB` replay ring (+ `512 KiB` high-priority headroom; single-frame exception up to `16 MiB`), `512`-frame / `16 MiB` reorder buffer (`8 MiB` default on mobile), `ACK` every `8` frames or `20ms` timer, `800ms` ACK-stall promotion when standby is warm, `10s` offline grace window (independent of request timeouts).
- **USB trust & standby isolation**: USB-authenticated sessions reject mismatched/legacy LAN handshakes through their entire lifetime (including grace window). Mobile clients with healthy USB reject standby LAN `HELLO_ACK`s with `resumed = false` or mismatched `hub_id`.
- **Cross-mode relay**: Hub strips `FLAG_HAS_SEQ` and `seq` on relay, keeping only `FLAG_IS_ERROR` (`0x01`), then re-stamps `seq` in the destination's domain only if the destination negotiated `reliable_failover` / `multipath_v1`.

## 5. Transports

- **Timers**: `5s` handshake timeout, `10s` heartbeat, `30s` idle close, reconnect backoff `500ms -> 5s`.
- **ADB (Android)**: Connects to local ADB (`5037`), tries **`reverse:forward:norebind`** first so live Hubs are never hijacked. On conflict, lists mappings and probes `127.0.0.1:<existing_port>` (`150ms`) — reclaims only on `ConnectionRefused` (stale); otherwise retries every `2s`. On shutdown, removes `killforward` only if still owned by this Hub. *(Troubleshoot with `adb reverse --list` and stop the owning Hub; avoid `adb reverse --remove-all`.)*
- **AOA (Android USB Accessory)**: Desktop switches a user-selected Android USB device into accessory mode and exchanges an `aoa_open` marker in a `PING` JSON header before `HELLO`, draining stale frames until the matching `HELLO` arrives. Peers report `aoa` in connection details under the `usb` policy.
- **usbmuxd (iOS)**: Connects via `/var/run/usbmuxd` (or `127.0.0.1:27015` on Windows) to the app's loopback listener (`19530..19539` or `app_id`-derived range).
- **LAN and discovery**: Serves `/ws` (plus the encrypted TLS listener for paired mobile clients and `/pair`) and advertises via UDP (port `19528`) and Bonjour (`_connekt._tcp`). Paired mobile apps verify the pinned certificate fingerprint learned over USB or wireless pairing, so local IP/port changes reconnect automatically without re-pairing.

## Appendix: Wire encoding & relay test vectors

Fixed-input encoding examples matching `clients/js/test/protocol.test.ts` and `server/connekt-core/tests/protocol_interop.rs`.

### Vector 1 — Unsequenced `DATA` (`66` bytes)
`flags = 0x00`, `header = {"src":"pc","dst":"dev1/appA","ch":"ping"}` (42 B), `payload = b"hello"` (5 B):

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
10                                              # [3]      type: DATA
00                                              # [4]      flags: 0x00
00 00 00 00                                     # [5..9]   req_id: 0
00 00 00 00                                     # [9..13]  stream_id: 0
00 2a                                           # [13..15] header_len: 42
00 00 00 05                                     # [15..19] payload_len: 5
7b 22 73 72 63 22 3a 22 70 63 22 2c 22 64 73 74 # [19..35] {"src":"pc","dst
22 3a 22 64 65 76 31 2f 61 70 70 41 22 2c 22 63 # [35..51] ":"dev1/appA","c
68 22 3a 22 70 69 6e 67 22 7d                   # [51..61] h":"ping"}
68 65 6c 6c 6f                                  # [61..66] "hello"
```

### Vector 2 — Sequenced `DATA` (`68` bytes)
`flags = 0x02`, `seq = 0x0102030405060708`, `header = {"src":"phone","dst":"pc","ch":"sync"}` (38 B), `payload = b"abc"` (3 B):

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
10                                              # [3]      type: DATA
02                                              # [4]      flags: 0x02 (FLAG_HAS_SEQ)
00 00 00 00                                     # [5..9]   req_id: 0
00 00 00 00                                     # [9..13]  stream_id: 0
00 26                                           # [13..15] header_len: 38
00 00 00 03                                     # [15..19] payload_len: 3
01 02 03 04 05 06 07 08                         # [19..27] seq
7b 22 73 72 63 22 3a 22 70 68 6f 6e 65 22 2c 22 # [27..43] {"src":"phone","
64 73 74 22 3a 22 70 63 22 2c 22 63 68 22 3a 22 # [43..59] dst":"pc","ch":"
73 79 6e 63 22 7d                               # [59..65] sync"}
61 62 63                                        # [65..68] "abc"
```

### Vector 3 — Hub relay: Reliable `phone` -> Unsequenced `browser` error `RESP`

| Hop | Direction | Type | `req_id` | `flags` | `seq` |
| :--- | :--- | :--- | :---: | :--- | :--- |
| 1 | `browser` -> Hub | `REQ` | `7` | `0x00` | omitted |
| 2 | Hub -> `phone` | `REQ` | `1` (Hub-allocated) | `0x02` | `1` |
| 3 | `phone` -> Hub | `RESP` | `1` | `0x03` (`ERROR \| SEQ`) | `1` |
| 4 | Hub -> `browser` | `RESP` | `7` (restored) | `0x01` (`ERROR` only) | omitted |

Header (90 B): `{"src":"phone","dst":"browser","ch":"fail_op","err_code":"HANDLER_ERROR","err_msg":"boom"}`

- **Hop 3 (`117` B, `phone` -> Hub)**:

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
12                                              # [3]      type: RESP
03                                              # [4]      flags: 0x03
00 00 00 01                                     # [5..9]   req_id: 1 (hub_req_id)
00 00 00 00                                     # [9..13]  stream_id: 0
00 5a                                           # [13..15] header_len: 90
00 00 00 00                                     # [15..19] payload_len: 0
00 00 00 00 00 00 00 01                         # [19..27] seq: 1
7b 22 73 72 63 22 3a 22 70 68 6f 6e 65 22 2c 22 # [27..43] {"src":"phone","
64 73 74 22 3a 22 62 72 6f 77 73 65 72 22 2c 22 # [43..59] dst":"browser","
63 68 22 3a 22 66 61 69 6c 5f 6f 70 22 2c 22 65 # [59..75] ch":"fail_op","e
72 72 5f 63 6f 64 65 22 3a 22 48 41 4e 44 4c 45 # [75..91] rr_code":"HANDLE
52 5f 45 52 52 4f 52 22 2c 22 65 72 72 5f 6d 73 # [91..107] R_ERROR","err_ms
67 22 3a 22 62 6f 6f 6d 22 7d                   # [107..117] g":"boom"}
```

- **Hop 4 (`109` B, Hub -> `browser`)**:

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
12                                              # [3]      type: RESP
01                                              # [4]      flags: 0x01
00 00 00 07                                     # [5..9]   req_id: 7 (restored)
00 00 00 00                                     # [9..13]  stream_id: 0
00 5a                                           # [13..15] header_len: 90
00 00 00 00                                     # [15..19] payload_len: 0
7b 22 73 72 63 22 3a 22 70 68 6f 6e 65 22 2c 22 # [19..35] {"src":"phone","
64 73 74 22 3a 22 62 72 6f 77 73 65 72 22 2c 22 # [35..51] dst":"browser","
63 68 22 3a 22 66 61 69 6c 5f 6f 70 22 2c 22 65 # [51..67] ch":"fail_op","e
72 72 5f 63 6f 64 65 22 3a 22 48 41 4e 44 4c 45 # [67..83] rr_code":"HANDLE
52 5f 45 52 52 4f 52 22 2c 22 65 72 72 5f 6d 73 # [83..99] R_ERROR","err_ms
67 22 3a 22 62 6f 6f 6d 22 7d                   # [99..109] g":"boom"}
```

### Vector 4 — Cumulative `ACK` (`27` bytes)

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
06                                              # [3]      type: ACK
00                                              # [4]      flags: 0x00
00 00 00 00                                     # [5..9]   req_id: 0
00 00 00 00                                     # [9..13]  stream_id: 0 (or stream_id under multipath_v1)
00 00                                           # [13..15] header_len: 0
00 00 00 08                                     # [15..19] payload_len: 8
00 00 00 00 00 00 00 2a                         # [19..27] ack_seq: 42
```
