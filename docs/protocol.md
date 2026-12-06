# Wire Protocol Specification (CK v1)

> This document is the **single source of truth** for the Connekt binary wire protocol shared by Rust (`connekt-core`), Android (`dev.mobra.connekt`), iOS (`Connekt`), and Browser/H5 (`@connekt/client/peer`).
>
> The wire `version` byte remains `0x01` across active unsequenced (Browser/H5) and sequenced (`reliable_failover` mobile) peers. Zero-loss multi-link failover (`reliable_failover`) is negotiated in-band via `HELLO` / `HELLO_ACK` `caps` and signaled per-frame with `FLAG_HAS_SEQ` (`0x02`) plus the `ACK` (`0x06`) control frame.
>
> **Strict stream ID parity (`v0.2+` / current `main`)**: Current Hubs enforce strictly **ODD** non-zero client `stream_id`s (`1, 3, 5, ...`) and **EVEN** Hub `stream_id`s (`2, 4, 6, ...`), rejecting `0` and even client `STREAM_OPEN` frames with `INVALID_REQUEST`. Pre-parity `v0.1.0` clients that allocate sequential `1, 2, 3, ...` stream IDs must upgrade to a parity-compliant SDK. Feature detection MUST always use negotiated `caps` tokens rather than `sdk_version`.

---

## 1. Design Goals

1. **Transport-agnostic**: The exact same binary framing runs over ADB reverse TCP sockets, `usbmuxd` loopback TCP sockets, LAN WebSocket binary messages, and future WAN WSS relays.
2. **Payload-agnostic**: Payloads are always opaque raw byte arrays (`bytes`). Business modules are demultiplexed by `ch` (channel name) without coupling the wire layer to any application schema.
3. **Three first-class primitives**: Unidirectional messages (`DATA`, supporting unicast, subset multicast, and `*` broadcast), correlated RPC (`REQ` / `RESP` with `req_id` and timeouts), and zero-copy multiplexed streams (`STREAM_OPEN` / `STREAM_CHUNK` / `STREAM_CLOSE`).
4. **Multi-device, multi-app, zero-loss multi-link merge**: Supports multiple apps on one unrooted phone, merges simultaneous USB + LAN transports under a single `peer_id`, and supports zero-loss session migration across USB ↔ Wi-Fi transitions when `reliable_failover` is negotiated.

---

## 2. Binary Framing

All multi-byte integers are encoded in **Big-Endian (Network Byte Order)**.

### 2.1 Frame Layout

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
- **Optional sequence field size**: `8` bytes (`u64` BE) immediately following byte `18` **if and only if** `FLAG_HAS_SEQ` (`0x02`) is set in `flags`.
- **Total wire frame size**:
  - **Unsequenced (CK v1 baseline, `(flags & 0x02) == 0`)**: `19 + header_len + payload_len` bytes.
  - **Sequenced (`reliable_failover`, `(flags & 0x02) != 0`)**: `27 + header_len + payload_len` bytes (`19 + 8 + header_len + payload_len`).

#### Fixed & Variable Field Definitions

| Offset | Size | Type | Field | Description |
| :--- | :--- | :--- | :--- | :--- |
| `0..2` | 2B | `[u8; 2]` | `magic` | Fixed magic `0x43 0x4B` (ASCII `"CK"`). Disconnect immediately on mismatch. |
| `2` | 1B | `u8` | `version` | Protocol version, fixed at `0x01`. Disconnect immediately if unsupported. |
| `3` | 1B | `u8` | `frame_type` | Frame type enum (see [2.2 Frame Types](#_2-2-frame-types-frame-type)). |
| `4` | 1B | `u8` | `flags` | Bit flags, default `0x00` (see [Flag Bits](#flag-bits-flags)). |
| `5..9` | 4B | `u32` | `req_id` | Request correlation ID. Monotonically incremented per connection starting at `1` (skipping `0`) on `REQ`, echoed verbatim on `RESP`; `0` on all other frames. |
| `9..13` | 4B | `u32` | `stream_id` | Stream identifier. `0` for non-stream frames; non-zero `u32` for `STREAM_*` frames enabling frame-level multiplexing (see [Stream ID Parity & Direction Rules](#stream-id-parity-direction-rules)). |
| `13..15` | 2B | `u16` | `header_len` | Byte length of `header` (`0..=65535`). `0` indicates no JSON header. |
| `15..19` | 4B | `u32` | `payload_len` | Byte length of `payload`. Default max frame payload is `16 MiB` (`16_777_216` bytes); oversized frames are rejected locally before queueing/recording and disconnected on inbound decode. |
| `19..27` | 0B or 8B | `u64` | `seq` | **Optional.** Present iff `(flags & 0x02) != 0`. Strictly monotonic per-direction session sequence number starting at `1` (`0` is never a valid reliable sequence number). |
| `19..` or `27..` | `header_len` | UTF-8 | `header` | UTF-8 encoded JSON object (present when `header_len > 0`). Starts at offset `27` when `FLAG_HAS_SEQ` is set, or offset `19` otherwise. |
| following | `payload_len` | `[u8]` | `payload` | Raw opaque payload bytes (present when `payload_len > 0`). |

#### Flag Bits (`flags`)

| Bit Mask | Name | Scope | Description |
| :--- | :--- | :--- | :--- |
| `0x01` | `FLAG_IS_ERROR` | Business | Indicates an error `RESP` or an error / abort / reject / cancel `STREAM_CLOSE`. Preserved when the Hub relays frames across connections. |
| `0x02` | `FLAG_HAS_SEQ` | Link / Session | Indicates an 8-byte Big-Endian `seq` field immediately follows the 19-byte fixed header. Valid **only** on reliable business frames (`0x10..0x22`) over sessions that negotiated `reliable_failover`. Stripped by the Hub when relaying across connections and re-stamped per destination session if that destination negotiated `reliable_failover`. |
| `0x04..0x80` | Reserved | — | Reserved for future extensions; MUST be `0` when sent. |

> **WebSocket transport rule**: Over WebSocket (`LAN` / `Relay`), every WebSocket `Binary Message` carries **one complete frame** (`19 + (8 if flags & 0x02 else 0) + header_len + payload_len` bytes), reusing the exact same encoder/decoder as raw TCP streams. Decoders MUST verify exact WebSocket message length equality against this formula.

### 2.2 Frame Types (`frame_type`)

| Value | Name | Direction | Sequenced (`0x02`)? | Description |
| :--- | :--- | :--- | :--- | :--- |
| `0x01` | `HELLO` | Client → PC | No (control) | First frame after connect; reports peer identity, device metadata, optional `session_id`, `caps`, and `last_rx_seq`. |
| `0x02` | `HELLO_ACK` | PC → Client | No (control) | Handshake acknowledgement returning Hub info, accepted `peer_id`, heartbeat interval, optional `lan_urls`, negotiated `caps`, `last_rx_seq`, and `resumed`. |
| `0x03` | `PING` | Bidirectional | No (control) | Heartbeat probe (`header_len = 0`; optional opaque echo payload up to `256` bytes). |
| `0x04` | `PONG` | Bidirectional | No (control) | Heartbeat acknowledgement echoing up to `256` bytes of the originating `PING` payload (with `header_len = 0`, `flags = 0x00`) on the **same physical link** (coalesced to at most 1 pending `PONG` per pipe). |
| `0x05` | `PEER_LIST` | PC → Client | No (control) | Full snapshot of online peers pushed whenever topology or active transport changes. |
| `0x06` | `ACK` | Bidirectional | No (control) | Cumulative session acknowledgement (`flags = 0x00`, `header_len = 0`, `payload_len = 8`, `payload = ack_seq` as `u64` BE; fixed 27 bytes total). |
| `0x10` | `DATA` | Bidirectional / Relayed | Yes (if negotiated) | Unidirectional message (unicast, `dsts` subset multicast, or `"*"` broadcast). |
| `0x11` | `REQ` | Bidirectional / Relayed | Yes (if negotiated) | Request frame expecting a correlated `RESP` with the same `req_id`. |
| `0x12` | `RESP` | Bidirectional / Relayed | Yes (if negotiated) | Response frame carrying the matching `req_id` (`FLAG_IS_ERROR` set on error). |
| `0x20` | `STREAM_OPEN` | Bidirectional / Relayed | Yes (if negotiated) | 0-RTT stream open carrying `stream_id`, `RouteHeader`, and optional `meta` (unicast, subset multicast, or broadcast). |
| `0x21` | `STREAM_CHUNK` | Bidirectional / Relayed | Yes (if negotiated) | Stream data chunk (**`header_len = 0`, zero JSON overhead**), routed solely by `stream_id`. |
| `0x22` | `STREAM_CLOSE` | Bidirectional / Relayed | Yes (if negotiated) | Stream termination: clean EOF (`FLAG_IS_ERROR = 0, header_len = 0`) or abort / receiver `reject` / `cancel` (`FLAG_IS_ERROR = 1`). |

> **Control vs. business rule**: Control frames (`0x01`–`0x06`) MUST NOT set `FLAG_HAS_SEQ` and never consume session sequence numbers. Only business frames (`0x10`, `0x11`, `0x12`, `0x20`, `0x21`, `0x22`) participate in session sequencing and replay.

### 2.3 Concrete Byte-Verified Golden Test Vectors

All SDKs validate byte-for-byte encoding and decoding parity against these vectors.

#### Vector 1 — Unsequenced `DATA` Frame (CK v1 Baseline, `flags = 0x00`)

- **Input**:
  - `version = 1`, `frame_type = 0x10 (DATA)`, `flags = 0x00`, `req_id = 0`, `stream_id = 0` (no `seq` field)
  - `header = {"src":"pc","dst":"dev1/appA","ch":"ping"}` (`42` bytes = `0x002a`)
  - `payload = b"hello"` (`5` bytes = `0x00000005`)
- **Wire output** (`19 + 42 + 5 = 66` bytes):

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

#### Vector 2 — Sequenced `DATA` Frame (`reliable_failover`, `flags = 0x02`)

- **Input**:
  - `version = 1`, `frame_type = 0x10 (DATA)`, `flags = 0x02 (FLAG_HAS_SEQ)`, `req_id = 0`, `stream_id = 0`
  - `seq = 0x0102030405060708` (`72623859790382856`)
  - `header = {"src":"pc","dst":"dev1/appA","ch":"sync"}` (`42` bytes = `0x002a`)
  - `payload = b"abc"` (`3` bytes = `0x00000003`)
- **Wire output** (`19 + 8 + 42 + 3 = 72` bytes):

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
10                                              # [3]      type: DATA (0x10)
02                                              # [4]      flags: 0x02 (FLAG_HAS_SEQ)
00 00 00 00                                     # [5..9]   req_id: 0
00 00 00 00                                     # [9..13]  stream_id: 0
00 2a                                           # [13..15] header_len: 42
00 00 00 03                                     # [15..19] payload_len: 3
01 02 03 04 05 06 07 08                         # [19..27] seq: 0x0102030405060708
7b 22 73 72 63 22 3a 22 70 63 22 2c 22 64 73 74 # [27..43] {"src":"pc","dst
22 3a 22 64 65 76 31 2f 61 70 70 41 22 2c 22 63 # [43..59] ":"dev1/appA","c
68 22 3a 22 73 79 6e 63 22 7d                   # [59..69] h":"sync"}
61 62 63                                        # [69..72] "abc"
```

#### Vector 3 — Combined Flags: Sequenced Error `RESP` (`flags = 0x03`) vs. v1-Relayed Error `RESP` (`flags = 0x01`)

When a `reliable_failover` mobile peer sends an error `RESP` (`flags = 0x03 = FLAG_IS_ERROR | FLAG_HAS_SEQ`), the Hub strips `FLAG_HAS_SEQ` (and omits `seq`) before forwarding to a non-reliable CK v1 peer (such as a Browser/H5 peer), preserving only `FLAG_IS_ERROR` (`0x01`):

- **Input (on reliable link)**:
  - `version = 1`, `frame_type = 0x12 (RESP)`, `flags = 0x03 (FLAG_IS_ERROR | FLAG_HAS_SEQ)`, `req_id = 7`, `stream_id = 0`, `seq = 42` (`0x000000000000002a`)
  - `header = {"src":"dev1/appA","dst":"pc","ch":"echo","err_code":"NO_HANDLER","err_msg":"unknown"}` (`86` bytes = `0x0056`)
  - `payload = b""` (`0` bytes)
- **Wire output on reliable link** (`19 + 8 + 86 + 0 = 113` bytes):

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
12                                              # [3]      type: RESP (0x12)
03                                              # [4]      flags: 0x03 (FLAG_IS_ERROR | FLAG_HAS_SEQ)
00 00 00 07                                     # [5..9]   req_id: 7
00 00 00 00                                     # [9..13]  stream_id: 0
00 56                                           # [13..15] header_len: 86
00 00 00 00                                     # [15..19] payload_len: 0
00 00 00 00 00 00 00 2a                         # [19..27] seq: 42
7b 22 73 72 63 22 3a 22 64 65 76 31 2f 61 70 70 # [27..43] {"src":"dev1/app
41 22 2c 22 64 73 74 22 3a 22 70 63 22 2c 22 63 # [43..59] A","dst":"pc","c
68 22 3a 22 65 63 68 6f 22 2c 22 65 72 72 5f 63 # [59..75] h":"echo","err_c
6f 64 65 22 3a 22 4e 4f 5f 48 41 4e 44 4c 45 52 # [75..91] ode":"NO_HANDLER
22 2c 22 65 72 72 5f 6d 73 67 22 3a 22 75 6e 6b # [91..107] ","err_msg":"unk
6e 6f 77 6e 22 7d                               # [107..113] nown"}
```

- **Wire output after Hub relays to an unsequenced CK v1 peer** (`19 + 86 + 0 = 105` bytes; `flags` masked to `0x01`, `seq` omitted):

```text
43 4b                                           # [0..2]   magic: "CK"
01                                              # [2]      version: 1
12                                              # [3]      type: RESP (0x12)
01                                              # [4]      flags: 0x01 (FLAG_IS_ERROR only)
00 00 00 07                                     # [5..9]   req_id: 7
00 00 00 00                                     # [9..13]  stream_id: 0
00 56                                           # [13..15] header_len: 86
00 00 00 00                                     # [15..19] payload_len: 0
7b 22 73 72 63 22 3a 22 64 65 76 31 2f 61 70 70 # [19..35] {"src":"dev1/app
41 22 2c 22 64 73 74 22 3a 22 70 63 22 2c 22 63 # [35..51] A","dst":"pc","c
68 22 3a 22 65 63 68 6f 22 2c 22 65 72 72 5f 63 # [51..67] h":"echo","err_c
6f 64 65 22 3a 22 4e 4f 5f 48 41 4e 44 4c 45 52 # [67..83] ode":"NO_HANDLER
22 2c 22 65 72 72 5f 6d 73 67 22 3a 22 75 6e 6b # [83..99] ","err_msg":"unk
6e 6f 77 6e 22 7d                               # [99..105] nown"}
```

#### Vector 4 — Cumulative `ACK` Control Frame (`frame_type = 0x06`)

- **Input**:
  - `version = 1`, `frame_type = 0x06 (ACK)`, `flags = 0x00` (control frame: **never** sets `FLAG_HAS_SEQ`), `req_id = 0`, `stream_id = 0`, `header_len = 0`
  - `payload = u64_be(42)` (`8` bytes = `0x00000008`)
- **Wire output** (`19 + 0 + 8 = 27` bytes):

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

---

## 3. Identity & Routing

### 3.1 Device, Peer & Session Identity

To support **multiple apps per device** and **multi-link merge (USB + LAN)** simultaneously:

- **`peer_id`** (global routing key, generated by the peer SDK and identical across every transport):
  - Mobile apps use `<client_id>/<package_or_bundle_id>` with an optional `:<process_suffix>` for multi-process apps.
  - Mobile SDKs persist `client_id` locally in `SharedPreferences` or `UserDefaults`.
  - Browser peers use a separate default `peer_id` per instance so tabs can coexist. Instances can share a persistent `device_id` for grouping. Set `persistIdentity: false` to skip browser storage.
  - Because the same app instance reports the exact same `peer_id` over both USB and LAN, the PC Hub merges both links automatically.
  - `peer_id` MUST NOT be empty, `"pc"`, or `"*"`.
- **`session_id`** (optional per-process session epoch ID for `reliable_failover`):
  - Generated once per SDK process lifecycle (or explicit client restart) and shared across all physical transports (`adb`/`usbmux` + `lan`) opened by that client instance.
  - Identifies which connections belong to the same sequence-number space for zero-loss migration and grace-window resumption.
- **Reserved addresses**:
  - `"pc"` — The PC Hub itself.
  - `"*"` — Broadcast to all online peers except the sender (valid for `DATA` and `STREAM_OPEN`, invalid for `REQ`).
- **Physical device grouping**:
  - Over **ADB** or **usbmuxd**, the Hub captures the hardware USB `serial` / `UDID` and caches `peer_id → serial` so device grouping survives unplug failover onto Wi-Fi.
  - Over **LAN-only**, peers group by their reported `device_id`.

### 3.2 JSON Header Schemas

#### 1) `HELLO` (`0x01`, Client → PC)
`payload_len = 0`:

```json
{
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
  "caps": ["reliable_failover"],
  "last_rx_seq": 12
}
```

Optional reliable-session fields (omitted by CK v1 baseline clients and omitted when empty or `0`):
- `session_id` (`string`, default `""`): Per-process session epoch identifier.
- `caps` (`string[]`, default `[]`): Supported capability tokens. Advertising `"reliable_failover"` together with a non-empty `session_id` opts into sequenced zero-loss failover. Endpoints MUST gate protocol extensions strictly on `caps`, never by parsing `sdk_version`.
- `last_rx_seq` (`u64`, default `0`): Highest contiguous `seq` already received from the Hub in this `session_id` (`0` on initial connect).

#### 2) `HELLO_ACK` (`0x02`, PC → Client)
`payload_len = 0`:

```json
{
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

Key fields:
- `hub_id` (`string`): Unique per-instance Hub identifier generated on startup from a 128-bit OS CSPRNG formatted as `hub-<32 lowercase hex chars>` (36 bytes total), emitted on both reliable and legacy handshakes so mobile clients can distinguish distinct Hub instances on the same LAN. *(Routing addresses in `RouteHeader.src` / `RouteHeader.dst` for the PC Hub remain `"pc"` unchanged.)*

Optional fields (omitted when empty / `0` / `false`):
- `lan_urls` (`string[]`): Ordered candidate LAN WebSocket URLs (`ws://<ip>:<port>/ws`) advertised by the Hub so USB-connected peers can establish hot-standby Wi-Fi failover without manual IP entry.
- `caps` (`string[]`): Negotiated capabilities supported by **both** Hub and client (`["reliable_failover"]` when enabled; omitted/empty for CK v1 baseline connections).
- `last_rx_seq` (`u64`): Highest contiguous `seq` already received by the Hub from this client in the resumed session (`0` on a fresh / non-resumed session).
- `resumed` (`bool`): `true` when this connection attached to an existing live session or resumed a suspended session with matching `(peer_id, session_id)`; `false` (or omitted) when a fresh session was created (initial connect, new `session_id`, expired grace window, or restarted Hub).

#### 3) `PEER_LIST` (`0x05`, PC → Client)
Full online snapshot pushed on peer connect, disconnect, or active transport change (`payload_len = 0`):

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

> During a reliable session's brief offline grace window (`session_resume_timeout`, default `10s`), a suspended peer may temporarily appear with `"transports": []` until a new transport attaches or the grace window expires.

#### 4) `ACK` (`0x06`, Bidirectional)
Control frame with `flags = 0x00`, `header_len = 0`, `payload_len = 8`. Its 8-byte payload is the Big-Endian `u64` cumulative `ack_seq`, acknowledging receipt and ordered delivery of every sequenced business frame with `1 <= seq <= ack_seq`.

#### 5) `DATA` (`0x10`) & `REQ` (`0x11`)

```json
{
  "src": "pc",
  "dst": "a1b2c3d4/com.demo.shop",
  "ch": "network"
}
```

- **Subset multicast (`DATA` and `STREAM_OPEN` only)**: Include optional `dsts` array (omitted when empty so unicast/broadcast pay zero overhead):
  ```json
  {
    "src": "dev1/com.appA",
    "dst": "",
    "dsts": ["pc", "dev2/com.appB"],
    "ch": "notice"
  }
  ```
- **Anti-spoofing**: On inbound client frames, the Hub always overwrites `src` with the authenticated `peer_id` of that connection.
- **Routing rules**:
  - `dst == "pc"`: Delivered to PC Hub handlers and subscribed Control API clients.
  - `dst == "*"`: Broadcast to every online peer except `src`, plus PC listeners (invalid for `REQ`).
  - Non-empty `dsts`: Deduplicated once in `PeerRegistry`, excluding `src`, and fanned out zero-copy via `Bytes::clone()`.
  - Unicast `peer_id`: Routed via the target peer's highest-priority active transport. For `REQ` to an offline peer, the Hub immediately replies with `RESP` (`FLAG_IS_ERROR`, `err_code = "PEER_OFFLINE"`).

#### 6) `RESP` (`0x12`)
Must carry the exact `req_id` of the originating `REQ`:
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
- **Responder & session isolation**:
  - For outbound requests (`PC → Peer` and `Peer → Peer`), the Hub verifies that the `peer_id` sending a `RESP` matches the original destination `dst_peer_id` recorded for that `req_id`; a `RESP` from any other peer is ignored and does not consume the pending entry.
  - For inbound `Peer → PC` requests (`on_request` async handlers and Control API `respond`), replies are bound to the originating peer session (`session_epoch` / connection) so a late reply can follow same-session failover/reconnect but is never delivered across a `resumed = false` session boundary to a brand-new session.

#### 7) Multiplexed Streams: `STREAM_OPEN` (`0x20`) / `STREAM_CHUNK` (`0x21`) / `STREAM_CLOSE` (`0x22`)
- **`STREAM_OPEN`**: 0-RTT stream open with non-zero `stream_id`, `payload_len = 0`, standard `RouteHeader` plus optional `meta` (`Map<String, String>`):
  ```json
  {
    "src": "pc",
    "dst": "a1b2c3d4/com.demo.shop",
    "ch": "files",
    "meta": { "name": "dump.hprof", "mime": "application/octet-stream" }
  }
  ```
  - **Collision-free remapping**: The Hub keys upstream routes by `(src_peer_id, upstream_stream_id)` and allocates an independent `downstream_stream_id` per downstream link so concurrent senders never collide.
- **`STREAM_CHUNK`**: Hot-path chunk with **`header_len = 0`**. SDKs auto-chunk payloads at **64 KiB** by default to prevent head-of-line blocking, and the Hub fans chunks out zero-copy via `Bytes::clone()`.
- **`STREAM_CLOSE`**:
  - Clean EOF: `(flags & 0x01) == 0, header_len = 0, payload_len = 0`.
  - Abort / reject / cancel: `(flags & 0x01) != 0` (`FLAG_IS_ERROR`) with JSON `err_code` and `err_msg`.
  - **Partial multicast reject**: If one receiver rejects or disconnects from a multicast stream, the Hub removes only that receiver; the upstream sender is cancelled only when the last receiver exits.
  - **Bounded queues**: Default `32` chunks per stream and `64` concurrent active streams per Hub; abrupt disconnect sends `STREAM_CLOSE(PEER_OFFLINE)` to all counterparties and frees routing entries immediately.

##### Stream ID Parity & Direction Rules

To keep bidirectional streams on any link mathematically disjoint:

| Stream Originator | `stream_id` Parity | Examples |
| :--- | :--- | :--- |
| **Hub** (PC → Peer, Hub-relayed downstream leg, Hub → Control Client) | **EVEN** non-zero `u32` (`(id & 1) == 0`) | `2, 4, 6, ...` |
| **Peer / Control Client** (Peer → Hub, Control Client → Hub) | **ODD** non-zero `u32` (`(id & 1) == 1`) | `1, 3, 5, ...` |

`STREAM_CLOSE` & `STREAM_OPEN` parity enforcement:
1. **Strict `STREAM_OPEN` validation**: Client-originated `STREAM_OPEN` frames MUST use a non-zero **ODD** `stream_id` (`1, 3, 5, ...`). If a client sends `stream_id == 0` or an **EVEN** `stream_id` (`(stream_id & 1) == 0`), the Hub rejects it immediately with `STREAM_CLOSE` (`FLAG_IS_ERROR`, `err_code = "INVALID_REQUEST"`) without registering a route. Hub-originated streams always allocate non-zero **EVEN** IDs (`2, 4, 6, ...`).
2. **Clean EOF (`(flags & 0x01) == 0`)**: Can **only** be sent by the stream's upstream sender and ONLY closes the ODD upstream route (never a downstream/inbound receiver route).
3. **Error / reject / cancel (`(flags & 0x01) != 0`)**: Routed **strictly by `stream_id` parity** with zero cross-table fallback:
   - **EVEN `stream_id`** (`(stream_id & 1) == 0`) → targets only a Hub-originated downstream/inbound receiver leg (receiver `reject` / `cancel`; partial multicast removal never falls through to upstream and cancels the upstream sender only when the last receiver exits).
   - **ODD `stream_id`** (`(stream_id & 1) == 1`) → targets only a Client-originated upstream sender route (sender `abort`).
   - All Connekt SDKs (Rust Hub, Android, iOS, Browser/H5 Peer, Node/TS Control, Python Control) enforce EVEN Hub / ODD Client parity so bidirectional stream IDs are mathematically disjoint.

### 3.3 Standard Error Codes (`err_code`)

| Code | Meaning |
| :--- | :--- |
| `PEER_OFFLINE` | Target peer is offline or disconnected mid-flight |
| `TIMEOUT` | Local caller timed out waiting for `RESP` |
| `NO_HANDLER` | Remote peer has no registered request or stream handler for `ch` |
| `HANDLER_ERROR` | Remote handler threw an error or sender called `abort()` |
| `INVALID_REQUEST` | Malformed request (e.g. `REQ` with `"*"`, empty target list, oversized payload, or stream limit exceeded) |
| `INTERNAL_ERROR` | Internal routing or transport failure |
| `STREAM_REJECTED` | Receiver rejected stream via `stream.reject(reason)` after inspecting `meta` |
| `STREAM_CANCELLED` | Receiver cancelled or dropped the stream before EOF |

---

## 4. Reliable Session Failover & Cross-Version Interoperability

### 4.1 Capability Negotiation & Session Lifecycle (`reliable_failover`)

1. **Negotiation**:
   - A client requests reliable session mode by sending a non-empty `session_id` and `"reliable_failover"` in `HELLO.caps`, plus `last_rx_seq` (the highest contiguous `seq` it has already received from the Hub in this `session_id`, or `0` on initial connect).
   - If the Hub accepts, it echoes `"reliable_failover"` in `HELLO_ACK.caps` along with `last_rx_seq` and `resumed`.
   - If either side omits `"reliable_failover"` (or `session_id` is empty), the connection runs in **CK v1 baseline mode** (unsequenced frames, no `FLAG_HAS_SEQ`, no `ACK`).
2. **Session attach vs. fresh session**:
   - **Resumed / attached (`HELLO_ACK.resumed == true`)**: The Hub found an active or grace-window suspended session with matching `(peer_id, session_id)`. Both sides keep their existing sequence counters, acknowledge up to the peer's reported `last_rx_seq`, and immediately replay all unacknowledged frames with `seq > remote_last_rx_seq` in strict ascending `seq` order before transmitting any newly queued frames.
   - **Fresh session (`HELLO_ACK.resumed == false` or omitted)**: Triggered on first connection, a new `session_id`, a restarted Hub, or reconnection after the grace window expired. Both sides start sequencing from `seq = 1`.
     - **Stale-cursor rule**: When `resumed == false`, the Hub **MUST ignore** any non-zero `HELLO.last_rx_seq` carried over from a previous Hub/session, and the client **MUST reset** its outbound replay state and inbound expected sequence (`next_expected_seq = 1`) for the new session.
     - **ACK range bound**: Cumulative `ACK(ack_seq)` values with `ack_seq == 0` or `ack_seq > last_sent_seq` (exceeding the highest sequence number actually assigned in the current session) are **rejected** as out-of-range — they MUST NOT advance `acked_seq` or discard unacknowledged frames.
3. **Active pipe replacement & failover**:
   - Multiple physical links (e.g. `adb` / `usbmux` + `lan` hot-standby) can attach concurrently to the same reliable session. Outbound traffic uses the highest-priority active pipe (`adb`/`usbmux` > `lan` > `custom` > `relay`), while `PING`/`PONG` runs independently per physical pipe so standby links stay verified.
   - Replacing the active physical pipe — whether switching transport kinds (USB ↔ Wi-Fi) **or replacing the same transport kind** (USB → USB, Wi-Fi → Wi-Fi, tracked by physical `link_id` rather than `TransportKind`) — triggers immediate unacknowledged replay on the new active pipe.
   - Replacing or closing a **standby** pipe does not interrupt the active pipe.
4. **Proactive half-open blackhole detection**:
   - When at least one unacknowledged frame is in flight and a standby link is connected, if no ACK progress occurs for `ack_stall_timeout` (default `800ms`), the sender proactively evicts the stalled active pipe and fails over to the standby pipe, replaying unacknowledged frames from `acked_seq + 1`.
5. **Offline grace window**:
   - When the last physical pipe of a reliable session closes, the Hub and mobile SDK hold the session, outbound replay buffer, and active streams alive for `session_resume_timeout` (default `10s`).
   - If a transport reconnects with the same `(peer_id, session_id)` within the grace window, the grace timer is cancelled once handshake succeeds, `HELLO_ACK.resumed = true` is returned, and in-flight streams and RPCs continue with zero loss.
   - If a reconnect handshake fails before completing, the grace timer cleanup remains active so offline sessions cannot leak indefinitely.
6. **USB transport trust precedence (session lifetime + offline grace window)**:
   - Physically tethered USB transports (`adb`, `usbmux`) have higher trust than network transports (`lan`, `relay`, custom).
   - Once a reliable session authenticates over USB (`adb` or `usbmux`), the Hub marks that session as USB-authenticated (`usb_authenticated = true`) for its entire lifetime — while USB is active, after failing over onto Wi-Fi, **and while suspended inside its offline grace window (`transports = []`)**. Until the session expires (`PeerOffline`), the Hub **rejects** any lower-trust (`lan` / `relay` / custom) `HELLO` carrying a mismatched `session_id` or legacy non-reliable handshake, closing the new connection cleanly without sending `HELLO_ACK` and without disturbing the existing session.
   - Legitimate flows remain unaffected: `lan` attaching with the **same `session_id`** (hot-standby / failover), a USB connection replacing an existing USB or LAN session, and `lan` connecting after the USB session has expired past its grace window. Pure Wi-Fi sessions (never USB-authenticated) keep trusted-LAN convenience mode.
7. **Standby Hub isolation (mobile clients)**:
   - Each `ConnektHub` instance advertises a unique 128-bit CSPRNG `HELLO_ACK.hub_id` (`hub-<32 lowercase hex chars>`), while `RouteHeader.src` / `RouteHeader.dst` for PC Hub routing remains `"pc"`.
   - While a mobile client has a healthy higher-priority USB link (`adb` / `usbmux`), any lower-priority standby `lan` connection that receives a `HELLO_ACK` with `resumed = false` or a mismatched `hub_id` (e.g. a second developer machine on the same LAN) is rejected and closed without displacing USB or resetting session state.
8. **Per-peer forwarding isolation**:
   - Relayed messages and requests use bounded per-peer FIFO forwarding queues so a single slow peer cannot starve healthy peers or grow Hub memory without bound.

### 4.2 Sequencing, Replay Buffer, Reordering & ACK Cadence

- **Monotonic sequence numbers**: Each direction independently stamps reliable business frames (`DATA`, `REQ`, `RESP`, `STREAM_OPEN`, `STREAM_CHUNK`, `STREAM_CLOSE`) with `seq = 1, 2, 3, ...` and sets `FLAG_HAS_SEQ` (`0x02`).
- **Sender replay buffer**: Retains zero-copy clones of unacknowledged frames while checking `unacked_bytes + next_frame_bytes <= replay_max_bytes` (default `4 MiB`, plus `512 KiB` extra headroom for high-priority small frames so RPCs/control messages are not starved by bulk streams). An explicit single-frame exception applies only when `unacked` is empty so a single valid frame up to `16 MiB` never deadlocks.
- **Receiver deduplication & reordering**:
  - `seq < next_expected_seq`: Duplicate from failover replay; drop silently and emit an immediate reminder `ACK(last_contiguous_seq)`.
  - `seq == next_expected_seq`: Deliver in order and drain any contiguous buffered frames (`next_expected_seq + 1, ...`).
  - `seq > next_expected_seq`: Buffer out-of-order frames bounded by **both** `MAX_REORDER_BUFFER_FRAMES = 512` frames **and** `DEFAULT_MAX_REORDER_BUFFER_BYTES = 16 MiB`; excess out-of-order frames are dropped while emitting an immediate reminder `ACK(last_contiguous_seq)` and recover cleanly via sender replay.
- **Cumulative ACK cadence**:
  - Immediate `ACK(last_contiguous_seq)` every `8` contiguous delivered business frames (`ACK_EVERY_N_FRAMES = 8`), on duplicate/out-of-order receipt, and on active link switchover.
  - Periodic flush timer of `20ms` (`ACK_FLUSH_INTERVAL`) whenever contiguous un-ACKed frames exist so single small messages are acknowledged promptly.

### 4.3 v1 / v2 Cross-Connection Interoperability Rules

A single Hub routinely bridges **reliable peers** (Android / iOS SDKs negotiating `reliable_failover`) and **unsequenced CK v1 baseline peers** (Browser/H5 Peer SDK over LAN WebSocket, or clients that do not advertise `reliable_failover`):

1. **Per-link framing isolation**: `FLAG_HAS_SEQ` and the 8-byte `seq` field are strictly link/session-scoped. The Hub MUST NEVER emit `FLAG_HAS_SEQ` (or `ACK` frames) on a connection that did not negotiate `reliable_failover`.
2. **Flag sanitization on relay**: When the Hub forwards or reconstructs a `DATA`, `REQ`, `RESP`, or `STREAM_*` frame from peer A to peer B:
   - Inbound flags are masked strictly to business-level flags (`frame.flags & FLAG_IS_ERROR`, i.e. `0x01`).
   - Transport-level flags (`FLAG_HAS_SEQ = 0x02`) are cleared and `seq` is reset to `0`.
   - If destination peer B negotiated `reliable_failover`, peer B's outbound session pump stamps a fresh destination-session `seq` and sets `FLAG_HAS_SEQ` right before writing to peer B's active pipe.
   - If destination peer B is an unsequenced CK v1 peer, the frame is written without `FLAG_HAS_SEQ` and without the 8-byte `seq` field (`19 + header_len + payload_len` bytes, `flags = 0x00` or `0x01`).
3. **Request deadlines across offline grace windows**: An unsent `REQ` whose timeout expires while the target peer is offline/suspended is discarded before sequence stamping and transmission so expired requests are never delivered for the first time after reconnection.

---

## 5. Connection Lifecycle, Heartbeat & Transport Details

### 5.1 Lifecycle & Timers

1. **Handshake timeout**: Clients must send `HELLO` within `5s` of opening a TCP/WebSocket connection. The Hub replies with `HELLO_ACK` followed by `PEER_LIST`.
2. **Heartbeat**:
   - Clients send `PING` every `10s` (as advertised in `HELLO_ACK`, with payload up to `256` bytes); the Hub replies with `PONG` (echoing up to `256` bytes with `header_len = 0, flags = 0x00`, coalesced to 1 pending `PONG` per pipe across up to 16 pipes) targeted to the exact physical pipe that sent the `PING`.
   - Either side closes the physical pipe if no frame arrives for `30s` (`idle_timeout`).
3. **Reconnect backoff**: Exponential backoff `500ms → 1s → 2s → 4s → 5s (cap)`, resetting on successful handshake.
4. **Multi-link priority**: **`adb` (100) / `usbmux` (100) > `lan` (50) > `custom` (25) > `relay` (10)**. Reconnecting on the same `(peer_id, transport)` smoothly replaces the previous socket.

### 5.2 ADB USB Transport (Android)
- Connects to local ADB server at `127.0.0.1:${ANDROID_ADB_SERVER_PORT:-5037}` (spawns `adb start-server` once if refused).
- Streams `host:track-devices-l` (falling back to `host:track-devices`).
- For each online `device` `<serial>`:
  1. Binds an ephemeral local loopback listener `127.0.0.1:0` → `<local_port>`.
  2. Issues `host:transport:<serial>` + `reverse:forward:tcp:19527;tcp:<local_port>`.
  3. Tags all accepted sockets with `transport = "adb"` and `serial = "<serial>"`.
- On device unplug or graceful Hub shutdown, tears down listeners and cleans up `reverse:killforward:tcp:19527`.
- On Android, `AdbTransportClient` connects as a plain TCP client to `127.0.0.1:19527` (only standard `INTERNET` permission; 100% zero-root Android 5–15).

### 5.3 usbmuxd USB Transport (iOS)
- Connects to `/var/run/usbmuxd` (macOS/Linux) or `127.0.0.1:27015` (Windows) using native binary/XML plist framing.
- Listens for iOS device attach/detach events and connects into the iOS SDK's local USB loopback listener (`127.0.0.1:19530..19539`) without requiring Xcode or `iproxy`.

### 5.4 LAN WebSocket & Discovery
- Hub listens on `0.0.0.0:9527` (configurable), serving device WebSockets at `/ws`.
- Broadcasts UDP discovery beacons every `2s` to port `19528` (and directed subnet broadcasts) plus Bonjour/mDNS `_connekt._tcp`:
  ```json
  {
    "magic": "connekt",
    "version": 1,
    "ws_port": 9527,
    "hub_name": "MacBook-Pro"
  }
  ```
- Peers can also connect via an explicit URL (`ws://<pc_ip>:9527/ws` or `wss://<host>/ws`) or QR code when UDP broadcast is restricted by corporate Wi-Fi.
- Over `wss://`, mobile clients enforce TLS certificate hostname verification (including Android API 21+ compatibility).
