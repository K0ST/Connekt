# Wire Protocol (CK v1)

Binary wire protocol shared by Rust (`connekt-hub`), Android, iOS, and Browser (`@connekt/client`).

**One version (`0x01`), two framing modes**: unsequenced (Browser/H5) and sequenced `reliable_failover` (Android/iOS, negotiated in `HELLO` / `HELLO_ACK` `caps` using `FLAG_HAS_SEQ = 0x02` and `ACK = 0x06`).

## 1. Session flow

1. **Handshake (within `5s`)**: Client sends `HELLO` (`0x01`) → Hub checks `app_id` first (closes socket on mismatch without `HELLO_ACK`) → Hub replies `HELLO_ACK` (`0x02`) + `PEER_LIST` (`0x05`).
2. **Traffic & heartbeats**: Business frames (`DATA`, `REQ`, `RESP`, `STREAM_*`) flow unsequenced or sequenced. Client sends `PING` every `10s`; Hub replies `PONG` on the same physical pipe; idle pipes close after `30s`.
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
| `frame_type` | 1B | See [2.2 Frame types](#_2-2-frame-types). |
| `flags` | 1B | `0x01` = `FLAG_IS_ERROR` (business, relayed); `0x02` = `FLAG_HAS_SEQ` (session-scoped, stripped on relay); `0x04..0x80` reserved (`0`). |
| `req_id` | 4B | Monotonic `u32 >= 1` on `REQ`, echoed on `RESP`; `0` elsewhere. |
| `stream_id` | 4B | Non-zero `u32` on `STREAM_*`; `0` elsewhere (see [Stream IDs and direction](#stream-ids-and-direction)). |
| `header_len` | 2B | UTF-8 JSON length (`0..=65535`). |
| `payload_len` | 4B | Raw payload length (default max `16 MiB`). |
| `seq` | 0B / 8B | Present iff `(flags & 0x02) != 0`; monotonic `u64 >= 1` per direction. |

Over WebSocket, each Binary message carries **one exact frame** (`19 + (8 if sequenced else 0) + header_len + payload_len` bytes).

### 2.2 Frame types

| Value | Name | Direction | Sequenced? | Purpose |
| :--- | :--- | :--- | :---: | :--- |
| `0x01` | `HELLO` | Client → PC | No | Peer identity, `app_id`, metadata, optional `session_id`, `caps`, `last_rx_seq`. |
| `0x02` | `HELLO_ACK` | PC → Client | No | `hub_id`, `app_id`, `accepted_peer_id`, heartbeat, `lan_urls`, `caps`, `last_rx_seq`, `resumed`. |
| `0x03` / `0x04` | `PING` / `PONG` | Both | No | Heartbeat (`header_len = 0`, payload ≤ `256` B, same pipe). |
| `0x05` | `PEER_LIST` | PC → Client | No | Full peer snapshot. |
| `0x06` | `ACK` | Both | No | Cumulative `u64` BE `ack_seq` (27 B fixed). |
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
- **`session_id`**: Per-process epoch ID shared across a client's USB + LAN links for `reliable_failover`.

### 3.2 App isolation lifecycle (`app_id`)

1. **Port selection**. The standalone Hub uses the defaults below. The Node.js and Python Hub SDKs request a free port and listen only on this computer unless you enable Wi-Fi.
   - Default group (`""`): listens `0.0.0.0:9527`, ADB `19527`, `usbmux` `19530..=19539`.
   - Named group (`!= ""`): listens `0.0.0.0:0` when `--listen` omitted; USB ports use FNV-1a over trimmed UTF-8 `app_id`: `base = 20000 + (hash % 4000) * 11` (ADB = `base`, `usbmux` = `base+1..=base+10`). Different IDs can hash to the same port (e.g. `"app.208"` and `"app.352"`), so port equality never proves group match.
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
  "sdk_version": "0.3.0",
  "session_id": "sess-7f3a9c12",
  "caps": ["reliable_failover"],
  "last_rx_seq": 12
}
```

#### `HELLO_ACK` (`0x02`)
```json
{
  "app_id": "demo",
  "hub_id": "hub-9f2a4c01e7b3d812a5c6d7e8f9012345",
  "hub_version": "0.3.0",
  "accepted_peer_id": "a1b2c3d4/com.demo.shop",
  "heartbeat_interval_ms": 10000,
  "lan_urls": ["ws://192.168.1.10:9527/ws"],
  "caps": ["reliable_failover"],
  "last_rx_seq": 5,
  "resumed": true
}
```

Each Hub instance has a random 128-bit `hub_id` (`hub-<32 hex>`). The only capability negotiated through `caps` is `reliable_failover`.

#### `PEER_LIST` (`0x05`)
Same `PeerInfo` fields as [HTTP `/api/v1/peers`](./control-api.md#get-api-v1-peers), pushed on topology changes. Suspended reliable peers keep an entry with `"transports": []` until resume or grace expiry.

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
- **`REQ` / `RESP` relay**: For Peer A → Peer B `REQ`, the Hub allocates a Hub-scoped `hub_req_id` on the Hub → Peer B leg, verifies `RESP` comes from Peer B, and restores Peer A's original `req_id` on the return leg.
- **Error `RESP` / `STREAM_CLOSE`**: Set `FLAG_IS_ERROR` (`0x01`) with `err_code` (`PEER_OFFLINE`, `TIMEOUT`, `NO_HANDLER`, `HANDLER_ERROR`, `INVALID_REQUEST`, `INTERNAL_ERROR`, `STREAM_REJECTED`, `STREAM_CANCELLED`) and `err_msg`.

##### Stream IDs and direction

The same rules apply to every connection, with or without reliable failover.

| Who opens the stream | Required `stream_id` |
| :--- | :--- |
| Device, browser or [Control WebSocket](/control-api) client | A nonzero **odd** `u32`, such as `1`, `3` or `5` |
| Hub, including streams it forwards | An **even** `u32` in `0x40000000..=0x7ffffffe` |

Use the ID from the open frame for all chunks and the close frame on that connection. When forwarding a stream, the Hub assigns a new even ID for the receiving connection.

## 4. Reliable failover & interoperability

- **Resume (`resumed = true`) vs. Fresh (`resumed = false`)**: Matching `(peer_id, session_id)` replays unacked frames (`seq > remote_last_rx_seq`). Fresh sessions reset to `seq = 1` and ignore stale cursors. Out-of-range `ACK`s (`0` or `> last_sent_seq`) are ignored.
- **Buffers & ACKs**: `4 MiB` replay ring (+ `512 KiB` high-priority headroom; single-frame exception up to `16 MiB`), `512`-frame / `16 MiB` reorder buffer, `ACK` every `8` frames or `20ms` timer, `800ms` ACK-stall promotion when standby is warm, `10s` offline grace window (independent of request timeouts).
- **USB trust & standby isolation**: USB-authenticated sessions reject mismatched/legacy LAN handshakes through their entire lifetime (including grace window). Mobile clients with healthy USB reject standby LAN `HELLO_ACK`s with `resumed = false` or mismatched `hub_id`.
- **Cross-mode relay**: Hub strips `FLAG_HAS_SEQ` and `seq` on relay, keeping only `FLAG_IS_ERROR` (`0x01`), then re-stamps `seq` only if the destination negotiated `reliable_failover`.

## 5. Transports

- **Timers**: `5s` handshake timeout, `10s` heartbeat, `30s` idle close, reconnect backoff `500ms → 5s`.
- **ADB (Android)**: Connects to local ADB (`5037`), tries **`reverse:forward:norebind`** first so live Hubs are never hijacked. On conflict, lists mappings and probes `127.0.0.1:<existing_port>` (`150ms`) — reclaims only on `ConnectionRefused` (stale); otherwise retries every `2s`. On shutdown, removes `killforward` only if still owned by this Hub. *(Troubleshoot with `adb reverse --list` and stop the owning Hub; avoid `adb reverse --remove-all`.)*
- **usbmuxd (iOS)**: Connects via `/var/run/usbmuxd` (or `127.0.0.1:27015` on Windows) to the app's loopback listener (`19530..19539` or `app_id`-derived range).
- **LAN & Discovery**: Serves `/ws`, broadcasts UDP beacons every `2s` on port `19528` + Bonjour `_connekt._tcp` with `{"app_id":"","magic":"connekt","version":1,"ws_port":9527,"hub_name":"..."}`. Mobile `wss://` enforces TLS SAN hostname verification.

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

### Vector 3 — Hub relay: Reliable `phone` → Unsequenced `browser` error `RESP`

| Hop | Direction | Type | `req_id` | `flags` | `seq` |
| :--- | :--- | :--- | :---: | :--- | :--- |
| 1 | `browser` → Hub | `REQ` | `7` | `0x00` | omitted |
| 2 | Hub → `phone` | `REQ` | `1` (Hub-allocated) | `0x02` | `1` |
| 3 | `phone` → Hub | `RESP` | `1` | `0x03` (`ERROR \| SEQ`) | `1` |
| 4 | Hub → `browser` | `RESP` | `7` (restored) | `0x01` (`ERROR` only) | omitted |

Header (90 B): `{"src":"phone","dst":"browser","ch":"fail_op","err_code":"HANDLER_ERROR","err_msg":"boom"}`

- **Hop 3 (`117` B, `phone` → Hub)**:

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

- **Hop 4 (`109` B, Hub → `browser`)**:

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
00 00 00 00                                     # [9..13]  stream_id: 0
00 00                                           # [13..15] header_len: 0
00 00 00 08                                     # [15..19] payload_len: 8
00 00 00 00 00 00 00 2a                         # [19..27] ack_seq: 42
```
