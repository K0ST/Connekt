# Wire Protocol Specification (CK v1)

> This document is the **single source of truth** for the Connekt binary wire protocol shared by Rust (`connekt-core`), Android (`dev.mobra.connekt`), iOS (`Connekt`), and Browser/H5 (`@connekt/client/peer`).
>
> **One protocol version, two framing modes**: Wire `version` is always `0x01`. Unsequenced connections (Browser/H5 and baseline peers) and sequenced reliable-failover connections (Android/iOS) are two modes of **CK v1** negotiated in-band via `HELLO` / `HELLO_ACK` `caps`. Sequenced mode sets `FLAG_HAS_SEQ` (`0x02`) on business frames and exchanges cumulative `ACK` (`0x06`) control frames.

---

## 1. Session flow overview

Every transport (ADB reverse TCP, `usbmuxd` loopback TCP, LAN WebSocket binary messages, or custom byte streams) runs the same lifecycle:

1. **Connect & Handshake (within `5s`)**:
   - Client sends `HELLO` (`0x01`) with `peer_id`, optional `app_id`, device metadata, and optional reliable-session fields (`session_id`, `caps`, `last_rx_seq`).
   - Hub checks `app_id` **first** (before peer lookup or session resume). On mismatch, the Hub closes the transport without sending `HELLO_ACK`.
   - Hub replies with `HELLO_ACK` (`0x02`, returning `hub_id`, optional `app_id`, `accepted_peer_id`, `heartbeat_interval_ms`, `lan_urls`, negotiated `caps`, `last_rx_seq`, `resumed`), followed by a `PEER_LIST` (`0x05`) snapshot.
2. **Steady-state traffic & heartbeats**:
   - Business frames (`DATA`, `REQ`, `RESP`, `STREAM_OPEN`, `STREAM_CHUNK`, `STREAM_CLOSE`) travel unsequenced (`flags & 0x02 == 0`) or sequenced (`flags & 0x02 != 0` with an 8-byte `seq` + `ACK` frames when `reliable_failover` was negotiated).
   - Clients send `PING` (`0x03`) every `10s`; Hub replies `PONG` (`0x04`) on the same physical pipe. Idle pipes close after `30s`.
3. **Close / Disconnect**:
   - **Unsequenced (non-reliable) sessions**: Closing the socket immediately removes the peer and sends `STREAM_CLOSE(PEER_OFFLINE)` to counterparties of open streams.
   - **Reliable sessions (`reliable_failover`)**: Closing one link fails over to any warm standby link; closing the last link holds the session, replay buffer, and active streams alive for `session_resume_timeout` (`10s` default) before expiring.

### Design goals
- **Transport-agnostic**: Identical framing over raw TCP sockets and WebSocket binary messages.
- **Payload-agnostic**: Payloads are opaque byte slices demultiplexed by channel name (`ch`).
- **Three primitives**: Unidirectional `DATA` (unicast, subset `dsts`, or `"*"` broadcast), correlated 1-to-1 `REQ` / `RESP`, and multiplexed 0-RTT streams (`STREAM_*`).
- **Multi-app & multi-link**: Multiple apps per unrooted device share transports under distinct `peer_id`s; simultaneous USB + LAN links for one app merge under one `peer_id`.

---

## 2. Binary framing

All multi-byte integers are encoded in **Big-Endian (Network Byte Order)**.

### 2.1 Frame layout

```text
 0      2      3      4      5           9          13          15          19          (27)
+------+------+------+------+-----------+-----------+-----------+-----------+-----------+--------------------+---------------------+
|Magic | Ver  | Type |Flags |   ReqID   | StreamID  | HeaderLen |PayloadLen | Seq (opt) | Header (UTF-8 JSON)|  Payload (raw bytes)|
| (2B) | (1B) | (1B) | (1B) |   (4B)    |   (4B)    |   (2B)    |   (4B)    | (0 or 8B) |   (HeaderLen B)    |   (PayloadLen B)    |
+------+------+------+------+-----------+-----------+-----------+-----------+-----------+--------------------+---------------------+
                                                                             ^
                                                                             present iff (Flags & 0x02) != 0
```

- **Fixed header size**: `19` bytes.
- **Optional `seq` field**: `8` bytes (`u64` BE) immediately after byte `18` **iff** `FLAG_HAS_SEQ` (`0x02`) is set.
- **Total wire frame size**:
  - Unsequenced (`(flags & 0x02) == 0`): `19 + header_len + payload_len` bytes.
  - Sequenced (`(flags & 0x02) != 0`): `27 + header_len + payload_len` bytes.

#### Field definitions

| Offset | Size | Type | Field | Description |
| :--- | :--- | :--- | :--- | :--- |
| `0..2` | 2B | `[u8; 2]` | `magic` | Fixed `0x43 0x4B` (ASCII `"CK"`). Disconnect immediately on mismatch. |
| `2` | 1B | `u8` | `version` | Protocol version, fixed at `0x01`. Disconnect immediately if unsupported. |
| `3` | 1B | `u8` | `frame_type` | Frame type enum (see [2.2 Frame types](#_2-2-frame-types-frame-type)). |
| `4` | 1B | `u8` | `flags` | Bit flags, default `0x00` (see [Flag bits](#flag-bits-flags)). |
| `5..9` | 4B | `u32` | `req_id` | Request correlation ID (`>= 1`, skipping `0`) on `REQ` and echoed on `RESP`; `0` on all other frames. |
| `9..13` | 4B | `u32` | `stream_id` | Stream identifier: `0` for non-stream frames; non-zero `u32` for `STREAM_*` frames (see [Stream IDs and direction](#stream-ids-and-direction)). |
| `13..15` | 2B | `u16` | `header_len` | Byte length of UTF-8 JSON `header` (`0..=65535`). `0` means no JSON header. |
| `15..19` | 4B | `u32` | `payload_len` | Byte length of raw `payload`. Default cap is `16 MiB` (`16_777_216` bytes); oversized frames fail locally before queueing and disconnect on inbound decode. |
| `19..27` | 0B or 8B | `u64` | `seq` | Present iff `(flags & 0x02) != 0`. Strictly monotonic per-direction session sequence starting at `1`. |
| `19..` or `27..` | `header_len` | UTF-8 | `header` | UTF-8 JSON object (present when `header_len > 0`). |
| following | `payload_len` | `[u8]` | `payload` | Raw opaque payload bytes (present when `payload_len > 0`). |

#### Flag bits (`flags`)

| Bit Mask | Name | Scope | Description |
| :--- | :--- | :--- | :--- |
| `0x01` | `FLAG_IS_ERROR` | Business | Marks an error `RESP` or an error / abort / reject / cancel `STREAM_CLOSE`. Preserved when the Hub relays frames across connections. |
| `0x02` | `FLAG_HAS_SEQ` | Link / Session | Signals that an 8-byte Big-Endian `seq` field follows the 19-byte header. Valid **only** on business frames (`0x10..0x22`) over `reliable_failover` sessions. Stripped by the Hub on relay and re-stamped independently on any reliable destination session. |
| `0x04..0x80` | Reserved | — | MUST be `0` when sent; masked out by the Hub on relay. |

> **WebSocket rule**: Over WebSocket (`LAN` / `Relay`), every WebSocket `Binary Message` carries **one complete frame**. Decoders MUST verify exact message length equality against `19 + (8 if flags & 0x02 else 0) + header_len + payload_len`.

### 2.2 Frame types (`frame_type`)

| Value | Name | Direction | Sequenced (`0x02`)? | Description |
| :--- | :--- | :--- | :--- | :--- |
| `0x01` | `HELLO` | Client → PC | No (control) | First frame after connect; reports `peer_id`, optional `app_id`, device metadata, optional `session_id`, `caps`, `last_rx_seq`. |
| `0x02` | `HELLO_ACK` | PC → Client | No (control) | Handshake reply with `hub_id`, optional `app_id`, `accepted_peer_id`, `heartbeat_interval_ms`, optional `lan_urls`, negotiated `caps`, `last_rx_seq`, `resumed`. |
| `0x03` | `PING` | Bidirectional | No (control) | Heartbeat probe (`header_len = 0`; optional echo payload up to `256` bytes). |
| `0x04` | `PONG` | Bidirectional | No (control) | Heartbeat reply echoing up to `256` bytes (`header_len = 0`, `flags = 0x00`) on the **same physical pipe** (coalesced to at most 1 pending `PONG` per pipe). |
| `0x05` | `PEER_LIST` | PC → Client | No (control) | Full snapshot of registered peers pushed on topology or active-transport changes. |
| `0x06` | `ACK` | Bidirectional | No (control) | Cumulative session acknowledgement (`flags = 0x00`, `header_len = 0`, `payload_len = 8`, `payload = u64_be(ack_seq)`; fixed 27 bytes). |
| `0x10` | `DATA` | Bidirectional / Relayed | Yes (if negotiated) | Unidirectional message (unicast, `dsts` multicast, or `"*"` broadcast). |
| `0x11` | `REQ` | Bidirectional / Relayed | Yes (if negotiated) | Request expecting a correlated `RESP` with the same `req_id`. |
| `0x12` | `RESP` | Bidirectional / Relayed | Yes (if negotiated) | Response carrying matching `req_id` (`FLAG_IS_ERROR` set on error). |
| `0x20` | `STREAM_OPEN` | Bidirectional / Relayed | Yes (if negotiated) | 0-RTT stream open with `stream_id`, `RouteHeader`, and optional `meta`. |
| `0x21` | `STREAM_CHUNK` | Bidirectional / Relayed | Yes (if negotiated) | Raw chunk (**`header_len = 0`, zero JSON overhead**), routed by `stream_id`. |
| `0x22` | `STREAM_CLOSE` | Bidirectional / Relayed | Yes (if negotiated) | Stream end: clean EOF (`FLAG_IS_ERROR = 0, header_len = 0`) or abort / reject / cancel (`FLAG_IS_ERROR = 1`). |

Control frames (`0x01`–`0x06`) MUST NOT set `FLAG_HAS_SEQ` and never consume sequence numbers. See [Appendix: Wire encoding & relay test vectors](#appendix-wire-encoding-and-relay-test-vectors) for byte-level examples.

---

## 3. Identity, app isolation & routing

### 3.1 Device, peer & session identity

- **`peer_id`** (global routing key within an `app_id` group; identical across all transports of the same app instance):
  - Formats vary by SDK (Android `<client_id>/<package>[:process]`, iOS `<bundle>:<random>`, Browser `web:<random>`). Always treat `peer_id` as an opaque string.
  - `peer_id` MUST NOT be empty (after trimming), `"pc"`, or `"*"`.
- **`device_id`**: Groups multiple connections/tabs on the same device (e.g., two browser tabs sharing `localStorage` on the same origin and `app_id`). Never use `device_id` as a routing destination.
- **`session_id`**: Optional per-process session epoch ID for `reliable_failover`, shared across USB and LAN links opened by the same client instance.
- **Reserved addresses**: `"pc"` (the PC Hub) and `"*"` (broadcast to all online peers except sender; valid for `DATA` and `STREAM_OPEN`, invalid for `REQ`).
- **Physical device grouping**: Over USB (`adb` / `usbmux`), the Hub records hardware `serial` / `UDID` and caches `peer_id → serial` so grouping survives Wi-Fi failover. Over LAN-only, peers group by `device_id`.

### 3.2 App isolation lifecycle (`app_id`)

Product isolation spans discovery, port selection, handshake verification, and Control API scoping:

1. **Default vs. named Hub port selection**:
   - **Default group (`app_id == ""`)**: `connekt-hub` listens on `0.0.0.0:9527` (when `--listen` is omitted), ADB reverse uses `19527`, and `usbmux` uses `19530..=19539`.
   - **Named group (`app_id != ""`)**: `connekt-hub` listens on `0.0.0.0:0` (OS-assigned ephemeral port) when `--listen` is omitted. USB ports are derived from 32-bit FNV-1a over UTF-8 bytes of trimmed `app_id`: `base = 20000 + (hash % 4000) * 11`, with ADB on `base` and `usbmux` on `(base + 1)..=(base + 10)`.
   - Port derivation is only a collision-reduction hint: **two distinct `app_id`s can hash to the same USB port** (for example, `"app.208"` and `"app.352"`), so sharing a TCP or USB port never proves group membership.
2. **Discovery beacons**:
   - UDP discovery probes/beacons and Bonjour TXT records carry `app_id`. Named Hubs only respond to probes whose trimmed `app_id` matches byte-for-byte (case-sensitive).
3. **Handshake check order**:
   - On receiving `HELLO`, the Hub parses `app_id` and compares `hello.app_id.trim() == hub.app_id` **before** validating `peer_id`, querying `PeerRegistry`, or attempting reliable session resume.
   - `HELLO_ACK` echoes `"app_id"` when non-empty (omitted for the default empty group). Clients (including `@connekt/client/peer`, Android, and iOS) verify `ack.app_id` matches their configured `app_id` and close the socket with `APP_ID_MISMATCH` if it disagrees.
4. **Three concrete outcomes**:

| Case | Device wire (`HELLO` → `HELLO_ACK`) | PC Control HTTP / WS (`/api/v1/*`) |
| :--- | :--- | :--- |
| **Default group** (Hub `""`, client `""`) | Accepted; `HELLO_ACK` omits `app_id`. | Accepted without `?app_id=`. |
| **Matching named group** (Hub `"alpha"`, client `"alpha"`) | Accepted; `HELLO_ACK` returns `"app_id": "alpha"`. | Accepted with `?app_id=alpha`; initial WS `peer_list` includes `"app_id": "alpha"`. |
| **Mismatched group** (e.g. Hub `"alpha"`, client `""` or `"beta"`, even on a colliding USB port) | Hub rejects before lookup/resume and **closes the socket without sending `HELLO_ACK`** (existing sessions on the Hub are untouched). Client-side mismatch on `HELLO_ACK` fails with `APP_ID_MISMATCH`. | Rejected with **HTTP `409 Conflict`**, header `x-connekt-error: APP_ID_MISMATCH`, and JSON `{"err_code":"APP_ID_MISMATCH",...}` (except `GET /api/v1/health` with no `?app_id=`). |

### 3.3 JSON header schemas

#### 1) `HELLO` (`0x01`, Client → PC)
`payload_len = 0`:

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
  "sdk_version": "0.1.0",
  "session_id": "sess-7f3a9c12",
  "caps": ["reliable_failover", "strict_stream_ids"],
  "last_rx_seq": 12
}
```

Optional fields (omitted when empty or `0`):
- `app_id` (`string`, default `""`): Product isolation group.
- `session_id` (`string`, default `""`): Per-process session epoch identifier.
- `caps` (`string[]`, default `[]`): Capability tokens (`"reliable_failover"`, `"strict_stream_ids"`). Endpoints MUST gate protocol extensions on `caps`, never on `sdk_version`.
- `last_rx_seq` (`u64`, default `0`): Highest contiguous `seq` already received from the Hub in this `session_id`.

#### 2) `HELLO_ACK` (`0x02`, PC → Client)
`payload_len = 0`:

```json
{
  "app_id": "demo",
  "hub_id": "hub-9f2a4c01e7b3d812a5c6d7e8f9012345",
  "hub_version": "0.1.0",
  "accepted_peer_id": "a1b2c3d4/com.demo.shop",
  "heartbeat_interval_ms": 10000,
  "lan_urls": ["ws://192.168.1.10:9527/ws"],
  "caps": ["reliable_failover"],
  "last_rx_seq": 5,
  "resumed": true
}
```

- `hub_id` (`string`): Unique per-instance 128-bit CSPRNG Hub identifier (`hub-<32 lowercase hex chars>`), used by mobile clients to reject standby LAN connections to a different Hub instance. (Routing addresses for the PC Hub in `RouteHeader` remain `"pc"`.)
- `app_id` (`string`, omitted when empty): Hub's product group.
- `lan_urls` (`string[]`, omitted when empty): Candidate LAN WebSocket URLs (`ws://<ip>:<port>/ws`).
- `caps` (`string[]`, omitted when empty): On reliable connections, the Hub returns `["reliable_failover"]` (reliable sessions always enforce strict odd client stream IDs even though `strict_stream_ids` is not echoed in `HELLO_ACK.caps`).
- `last_rx_seq` (`u64`, omitted when `0`): Highest contiguous `seq` received by the Hub from this client in the resumed session.
- `resumed` (`bool`, omitted when `false`): `true` when attaching to or resuming an existing `(peer_id, session_id)`.

#### 3) `PEER_LIST` (`0x05`, PC → Client)
Full snapshot pushed on peer connect, update, suspend, or disconnect (`payload_len = 0`). *(Field definitions match HTTP `GET /api/v1/peers` in [PC Control API](./control-api.md#_2-2-list-registered-peers); here delivered as a CK v1 control frame directly to connected device peers.)*

```json
{
  "peers": [
    {
      "peer_id": "a1b2c3d4/com.demo.shop",
      "device_id": "dev-9f8e7d6c",
      "serial": "DEVICE_SERIAL",
      "package_name": "com.demo.shop",
      "app_name": "Demo Shop",
      "process_name": "com.demo.shop",
      "pid": 14820,
      "platform": "android",
      "model": "Pixel 9",
      "manufacturer": "Google",
      "os_version": "15",
      "sdk_version": "0.1.0",
      "transports": ["adb", "lan"],
      "active_transport": "adb",
      "connected_at_ms": 1764759600000
    }
  ]
}
```

During a reliable session's offline grace window (`session_resume_timeout`, default `10s`), a suspended peer stays in `peers` with `"transports": []` (while `active_transport` may retain its previous value) until a link reattaches or the window expires.

#### 4) `ACK` (`0x06`, Bidirectional)
Control frame (`flags = 0x00`, `header_len = 0`, `payload_len = 8`) carrying Big-Endian `u64` cumulative `ack_seq`, acknowledging ordered delivery of every sequenced business frame with `1 <= seq <= ack_seq`.

#### 5) `DATA` (`0x10`) & `REQ` (`0x11`)

```json
{
  "src": "pc",
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "network"
}
```

- **Subset multicast (`DATA` and `STREAM_OPEN` only)**: Include `dsts` array (omitted when empty):

```json
{
  "src": "dev1/com.appA",
  "dst": "",
  "dsts": ["pc", "dev2/com.appB"],
  "ch": "notice"
}
```

- **Anti-spoofing**: On inbound client frames, the Hub always overwrites `src` with the connection's authenticated `peer_id`.
- **Routing rules**:
  - `dst == "pc"`: Delivered to PC Hub handlers and subscribed Control API clients.
  - `dst == "*"` (or `"*"` present anywhere inside `dsts`): Escalates to full broadcast to all online peers except `src`, plus PC listeners (invalid for `REQ`).
  - Non-empty `dsts`: Deduplicated, excluding `src`, fanned out zero-copy via `Bytes::clone()`.
  - Unicast `peer_id`: Routed over the target's highest-priority active transport. For `REQ` to an offline peer, the Hub immediately replies `RESP` (`FLAG_IS_ERROR`, `err_code = "PEER_OFFLINE"`).
  - **Hub `req_id` remapping on Peer → Peer `REQ`**: When relaying `REQ` from Peer A to Peer B, the Hub allocates a fresh Hub-scoped `hub_req_id` for the Hub → Peer B leg, tracks `(hub_req_id → orig_src, orig_req_id, dst_peer_id)`, and restores `orig_req_id` when forwarding Peer B's `RESP` back to Peer A.

#### 6) `RESP` (`0x12`)
Must carry the exact `req_id` received on that hop's `REQ`:
- **Success (`(flags & 0x01) == 0`)**: Raw response bytes in `payload`, `header = { "src", "dst", "ch" }`.
- **Error (`(flags & 0x01) != 0`)**: `payload_len = 0`:

```json
{
  "src": "a1b2c3d4/com.demo.shop",
  "dst": "pc",
  "ch": "layout",
  "err_code": "PEER_OFFLINE",
  "err_msg": "Target peer is not connected"
}
```

- **Responder & session isolation**: Outbound `RESP` frames are accepted only from the recorded `dst_peer_id`. Inbound `Peer → PC` replies are bound to the originating session epoch so late replies can follow same-session failover but never leak across a `resumed = false` boundary.

#### 7) Multiplexed streams: `STREAM_OPEN` (`0x20`) / `STREAM_CHUNK` (`0x21`) / `STREAM_CLOSE` (`0x22`)
- **`STREAM_OPEN`**: 0-RTT stream open with non-zero `stream_id`, `payload_len = 0`, `RouteHeader`, and optional `meta` (`Map<String, String>`):

```json
{
  "src": "pc",
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "files",
  "meta": { "name": "dump.hprof", "mime": "application/octet-stream" }
}
```

  The Hub keys upstream routes by `(src_peer_id, upstream_stream_id)` and allocates independent downstream stream IDs per target link.
- **`STREAM_CHUNK`**: Hot-path chunk with `header_len = 0` (SDKs default to `64 KiB` chunks).
- **`STREAM_CLOSE`**: Clean EOF (`FLAG_IS_ERROR = 0, header_len = 0, payload_len = 0`) or error/reject/cancel (`FLAG_IS_ERROR = 1` with JSON `err_code` and `err_msg`).
- **Multicast partial reject**: If one receiver rejects or leaves a multicast stream, only that receiver is removed; the upstream sender is cancelled only when the last receiver exits.
- **Disconnect behavior & bounded queues**: Default `32` chunks per stream and `64` concurrent active streams per Hub. On **unsequenced (non-reliable)** connections, abrupt disconnect immediately sends `STREAM_CLOSE(PEER_OFFLINE)` to counterparties and frees routing entries. On **reliable sessions (`reliable_failover`)**, open streams survive during the `session_resume_timeout` (`10s` default) grace window and fail with `PEER_OFFLINE` only if the session expires or restarts without resuming.

##### Stream IDs and direction

Devices and the Hub open streams from disjoint ID ranges:

- **Clients (reliable peers, strict unsequenced peers, strict Control clients)**: nonzero **odd** `u32` (`1, 3, 5, ...`).
- **Hub (including streams forwarded to devices or Control clients)**: **even** IDs in `0x40000000..=0x7ffffffe` (`1073741824, 1073741826, ...`).

**Exact enforcement by connection mode** (notice that **reliable sessions ALWAYS enforce strict odd IDs** even though `HELLO_ACK.caps` only returns `["reliable_failover"]`):

| Client-chosen `stream_id` | Reliable device peer (`reliable_failover`) | Non-reliable device peer with `strict_stream_ids` | Legacy non-reliable device peer (no `strict_stream_ids`) | Control client (`strict_stream_ids: true`) | Legacy Control client (flag omitted) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `0` | Rejected (`INVALID_REQUEST`) | Rejected (`INVALID_REQUEST`) | Rejected (`INVALID_REQUEST`) | Rejected (`INVALID_REQUEST`) | Rejected (`INVALID_REQUEST`) |
| `1` (nonzero odd) | Accepted | Accepted | Accepted | Accepted | Accepted |
| `2` (even `< 0x40000000`) | **Rejected (`INVALID_REQUEST`)** | **Rejected (`INVALID_REQUEST`)** | Accepted (legacy compat) | **Rejected (`INVALID_REQUEST`)** | Accepted (legacy compat) |
| `0x40000000..=0x7ffffffe` (Hub-reserved even) | Rejected (`INVALID_REQUEST`) | Rejected (`INVALID_REQUEST`) | Rejected (`INVALID_REQUEST`) | Rejected (`INVALID_REQUEST`) | Rejected (`INVALID_REQUEST`) |

Only the sender can signal clean EOF (`ok: true` / `FLAG_IS_ERROR = 0`). To reject or cancel a download, echo the exact Hub-assigned stream ID; to abort an upload, send `STREAM_CLOSE` with the ID you opened.

### 3.4 Standard error codes (`err_code`)

| Code | Meaning |
| :--- | :--- |
| `PEER_OFFLINE` | Target peer is offline or disconnected |
| `TIMEOUT` | Request deadline expired or a full send queue did not drain in time |
| `NO_HANDLER` | Remote peer or Control plane has no registered handler for `ch` |
| `HANDLER_ERROR` | Remote handler failed or sender called `abort()` |
| `INVALID_REQUEST` | Malformed request (e.g., `REQ` with `"*"`, empty target list, invalid `stream_id`, oversized payload, or stream limit exceeded) |
| `INTERNAL_ERROR` | Internal routing or transport failure |
| `STREAM_REJECTED` | Receiver rejected stream via `reject(reason)` |
| `STREAM_CANCELLED` | Receiver cancelled or dropped the stream before EOF |

---

## 4. Reliable session failover & interoperability

### 4.1 Capability negotiation & session lifecycle (`reliable_failover`)

1. **Negotiation**: A client requests sequenced mode by sending a non-empty `session_id` and `"reliable_failover"` in `HELLO.caps` plus `last_rx_seq`. If accepted, the Hub returns `"reliable_failover"` in `HELLO_ACK.caps`, its `last_rx_seq`, and `resumed`. Otherwise the link runs in unsequenced CK v1 mode.
2. **Resume vs. fresh session**:
   - **Resumed (`HELLO_ACK.resumed == true`)**: Matching `(peer_id, session_id)` found in active or grace-window state. Both sides keep sequence counters, acknowledge up to the peer's `last_rx_seq`, and replay all frames with `seq > remote_last_rx_seq` in ascending order before newly queued frames.
   - **Fresh (`resumed == false` or omitted)**: Both sides start at `seq = 1`. The Hub ignores any stale `HELLO.last_rx_seq`, and the client resets its replay buffer and `next_expected_seq = 1`. Out-of-range `ACK` values (`0` or `> last_sent_seq`) are ignored.
3. **Active pipe replacement & half-open stall detection**: Multiple physical pipes (`adb`/`usbmux` + `lan` standby) attach concurrently under priority `adb/usbmux (100) > lan (50) > custom (25) > relay (10)`. Replacing the active pipe (including same transport kind, tracked by `link_id`) triggers immediate unacked replay. If an active pipe makes zero ACK progress for `ack_stall_timeout` (`800ms` default) while a standby pipe is warm, the sender proactively promotes the standby pipe.
4. **Offline grace window vs. request timeouts**: When the last physical pipe closes, both sides hold the session, replay buffer, and active streams for `session_resume_timeout` (`10s` default). **Request timeouts (`5s` default on mobile) run independently**: an unsent `REQ` whose deadline expires while suspended is discarded before sequence stamping, and an in-flight `REQ` can time out even if the session resumes later within the 10-second grace window. If a reconnect handshake fails mid-way, grace-window expiry cleanup stays armed.
5. **USB trust precedence**: Once a reliable session authenticates over USB (`adb` / `usbmux`), the Hub marks it `usb_authenticated = true` across active USB, Wi-Fi failover, and its offline grace window — rejecting lower-trust (`lan` / `relay` / custom) handshakes carrying a mismatched `session_id` or legacy unsequenced `HELLO` without disturbing the session.
6. **Standby Hub isolation**: While a mobile client has a healthy USB link, any standby LAN connection receiving `resumed = false` or a mismatched `HELLO_ACK.hub_id` is closed without displacing USB.
7. **Per-peer forwarding isolation**: Relayed traffic uses bounded per-peer FIFO queues so one slow peer never stalls healthy peers.

### 4.2 Sequencing, replay buffer, reordering & ACK cadence

- **Sequence numbers**: Each direction independently stamps reliable business frames (`0x10..0x22`) with `seq = 1, 2, 3, ...` and `FLAG_HAS_SEQ` (`0x02`).
- **Sender replay buffer**: Bounded by `replay_max_bytes` (`4 MiB` default, plus `512 KiB` headroom for high-priority small frames; single-frame exception when `unacked` is empty so a frame up to `16 MiB` never deadlocks).
- **Receiver deduplication & reordering**: Duplicates (`seq < next_expected_seq`) are dropped with an immediate reminder `ACK`; out-of-order frames (`seq > next_expected_seq`) are buffered up to `512` frames and `16 MiB`, dropping excess with a reminder `ACK`.
- **Cumulative ACK cadence**: Sent every `8` contiguous delivered frames, on duplicate/out-of-order receipt, on active link switchover, and on a `20ms` periodic flush timer whenever un-ACKed frames exist.

### 4.3 Interoperability across reliable & unsequenced peers

1. **Per-link isolation**: The Hub never emits `FLAG_HAS_SEQ` or `ACK` frames on unsequenced connections.
2. **Flag sanitization on relay**: When relaying any business frame, the Hub masks flags to `frame.flags & FLAG_IS_ERROR` (`0x01`), clears `FLAG_HAS_SEQ` and `seq`, and lets the destination session pump stamp fresh destination sequence numbers if the destination negotiated `reliable_failover`.

---

## 5. Transport & discovery details

### 5.1 Timers & backoff

1. **Handshake timeout**: `5s`.
2. **Heartbeat**: `PING` every `10s`, idle pipe timeout `30s`.
3. **Reconnect backoff**: `500ms → 1s → 2s → 4s → 5s` (cap), reset on successful handshake.

### 5.2 ADB USB transport (Android)

- Connects to the local ADB server at `127.0.0.1:${ANDROID_ADB_SERVER_PORT:-5037}` (spawning `adb start-server` once if refused) and streams `host:track-devices-l` (falling back to `host:track-devices`).
- For each online `device` `<serial>`:
  1. Binds an ephemeral local loopback listener `127.0.0.1:0` → `<local_port>`.
  2. Attempts **`reverse:forward:norebind:tcp:<device_port>;tcp:<local_port>`** first so a second Hub never steals a port already owned by a running Hub.
  3. If `norebind` fails, queries `reverse:list-forward` (`adb reverse --list`) and probes the existing `127.0.0.1:<existing_port>` with a short TCP connect (`150ms`). Only if the probe fails with `ConnectionRefused` (proving the previous owner is dead/stale) does the Hub reclaim the mapping with `reverse:forward`. If another Hub is still alive on that port, the waiting Hub leaves the mapping untouched and retries periodically (default every `2s`).
  4. Tags accepted sockets with `transport = "adb"` and `serial = "<serial>"`.
- **Ownership-checked cleanup**: On device detach or Hub shutdown, the Hub inspects `reverse:list-forward` and removes `reverse:killforward:tcp:<device_port>` **only** if the mapping still points to this Hub's `<local_port>`.
- **Troubleshooting port conflicts**: Run `adb reverse --list` to see which Hub owns `tcp:19527` (or your `app_id`-derived port), stop the conflicting Hub, and let the waiting Hub rebind automatically on its next retry. Do **not** blindly run `adb reverse --remove-all` if other tools or Hubs are using ADB forwarding.
- On Android, `AdbTransportClient` connects over plain TCP to `127.0.0.1:<device_port>` (requires only `INTERNET` permission; zero root).

### 5.3 usbmuxd USB transport (iOS)

- Connects to `/var/run/usbmuxd` (macOS/Linux) or `127.0.0.1:27015` (Windows) using native binary/XML plist framing.
- Watches attach/detach events and connects into the iOS SDK's local USB loopback listener (`127.0.0.1:19530..19539` by default, or the `app_id`-derived range) without Xcode or `iproxy`.

### 5.4 LAN WebSocket & discovery

- Listens on `0.0.0.0:9527` (default group) or `0.0.0.0:0` (named group when `--listen` is omitted), serving device WebSockets at `/ws`.
- Broadcasts UDP discovery beacons every `2s` on port `19528` (and responds to active UDP probes matching `app_id`) plus Bonjour/mDNS `_connekt._tcp`:

```json
{
  "app_id": "",
  "magic": "connekt",
  "version": 1,
  "ws_port": 9527,
  "hub_name": "MacBook-Pro"
}
```

- Peers can also connect via an explicit URL (`ws://<pc_ip>:<port>/ws` or `wss://<host>/ws`) when UDP broadcast is blocked. Mobile `wss://` connections enforce TLS certificate hostname verification (SAN verification down to Android API 21).

---

## Appendix: Wire encoding and relay test vectors

These fixed-input examples illustrate CK v1 binary encoding and Hub relay translation (matching `clients/js/test/protocol.test.ts` and `server/connekt-core/tests/protocol_interop.rs`). They document wire layout for fixed inputs rather than claiming every SDK asserts every prose example verbatim.

### Vector 1 — Fixed-input unsequenced `DATA` (`flags = 0x00`)

- **Fixed input** (matches `clients/js/test/protocol.test.ts`):
  - `version = 1`, `frame_type = 0x10 (DATA)`, `flags = 0x00`, `req_id = 0`, `stream_id = 0` (no `seq`)
  - `header = {"src":"pc","dst":"dev1/appA","ch":"ping"}` (`42` bytes = `0x002a`)
  - `payload = b"hello"` (`5` bytes)
- **Wire bytes (`19 + 42 + 5 = 66` bytes)**:

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
10                                              # [3]      type: DATA (0x10)
00                                              # [4]      flags: 0x00 (unsequenced)
00 00 00 00                                     # [5..9]   req_id: 0
00 00 00 00                                     # [9..13]  stream_id: 0
00 2a                                           # [13..15] header_len: 42
00 00 00 05                                     # [15..19] payload_len: 5
7b 22 73 72 63 22 3a 22 70 63 22 2c 22 64 73 74 # [19..35] {"src":"pc","dst
22 3a 22 64 65 76 31 2f 61 70 70 41 22 2c 22 63 # [35..51] ":"dev1/appA","c
68 22 3a 22 70 69 6e 67 22 7d                   # [51..61] h":"ping"}
68 65 6c 6c 6f                                  # [61..66] "hello"
```

### Vector 2 — Fixed-input sequenced `DATA` (`flags = 0x02`)

- **Fixed input** (matches `clients/js/test/protocol.test.ts`):
  - `version = 1`, `frame_type = 0x10 (DATA)`, `flags = 0x02 (FLAG_HAS_SEQ)`, `req_id = 0`, `stream_id = 0`
  - `seq = 0x0102030405060708` (`72623859790382856`)
  - `header = {"src":"phone","dst":"pc","ch":"sync"}` (`38` bytes = `0x0026`)
  - `payload = b"abc"` (`3` bytes)
- **Wire bytes (`19 + 8 + 38 + 3 = 68` bytes)**:

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
10                                              # [3]      type: DATA (0x10)
02                                              # [4]      flags: 0x02 (FLAG_HAS_SEQ)
00 00 00 00                                     # [5..9]   req_id: 0
00 00 00 00                                     # [9..13]  stream_id: 0
00 26                                           # [13..15] header_len: 38
00 00 00 03                                     # [15..19] payload_len: 3
01 02 03 04 05 06 07 08                         # [19..27] seq: 0x0102030405060708
7b 22 73 72 63 22 3a 22 70 68 6f 6e 65 22 2c 22 # [27..43] {"src":"phone","
64 73 74 22 3a 22 70 63 22 2c 22 63 68 22 3a 22 # [43..59] dst":"pc","ch":"
73 79 6e 63 22 7d                               # [59..65] sync"}
61 62 63                                        # [65..68] "abc"
```

### Vector 3 — End-to-end Hub relay: Reliable `phone` → Unsequenced `browser` error `RESP`

Modeled directly on `legacy_browser_peer_receives_clean_v1_error_reply_preserving_error_flag_only` in `server/connekt-core/tests/protocol_interop.rs`:

| Hop | Direction | Type | `src` → `dst` | `req_id` | `flags` | `seq` |
| :--- | :--- | :--- | :--- | :---: | :--- | :--- |
| 1 | `browser` → Hub (unsequenced) | `REQ` (`0x11`) | `"browser"` → `"phone"` | `7` (caller ID) | `0x00` | omitted |
| 2 | Hub → `phone` (reliable) | `REQ` (`0x11`) | `"browser"` → `"phone"` | `1` (Hub-allocated `hub_req_id`) | `0x02` (`FLAG_HAS_SEQ`) | `1` |
| 3 | `phone` → Hub (reliable) | `RESP` (`0x12`) | `"phone"` → `"browser"` | `1` (echoes `hub_req_id`) | `0x03` (`FLAG_IS_ERROR \| FLAG_HAS_SEQ`) | `1` |
| 4 | Hub → `browser` (unsequenced) | `RESP` (`0x12`) | `"phone"` → `"browser"` | `7` (restored caller ID) | `0x01` (`FLAG_IS_ERROR` only) | omitted |

Header on Hops 3 & 4 (`90` bytes = `0x005a`):
`{"src":"phone","dst":"browser","ch":"fail_op","err_code":"HANDLER_ERROR","err_msg":"boom"}`

- **Hop 3 bytes (`phone` → Hub, `19 + 8 + 90 + 0 = 117` bytes)**:

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
12                                              # [3]      type: RESP (0x12)
03                                              # [4]      flags: 0x03 (FLAG_IS_ERROR | FLAG_HAS_SEQ)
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

- **Hop 4 bytes (Hub → `browser`, `19 + 90 + 0 = 109` bytes; `req_id` restored to `7`, `flags` masked to `0x01`, `seq` omitted)**:

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
12                                              # [3]      type: RESP (0x12)
01                                              # [4]      flags: 0x01 (FLAG_IS_ERROR only)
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

### Vector 4 — Cumulative `ACK` control frame (`frame_type = 0x06`)

- **Fixed input**: `version = 1`, `frame_type = 0x06 (ACK)`, `flags = 0x00`, `req_id = 0`, `stream_id = 0`, `header_len = 0`, `payload = u64_be(42)` (`8` bytes).
- **Wire bytes (`19 + 0 + 8 = 27` bytes)**:

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
06                                              # [3]      type: ACK (0x06)
00                                              # [4]      flags: 0x00 (control frame)
00 00 00 00                                     # [5..9]   req_id: 0
00 00 00 00                                     # [9..13]  stream_id: 0
00 00                                           # [13..15] header_len: 0
00 00 00 08                                     # [15..19] payload_len: 8
00 00 00 00 00 00 00 2a                         # [19..27] ack_seq: 42 (u64 BE)
```
