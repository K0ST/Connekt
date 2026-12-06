# Architecture & Failover

Connekt uses a star-topology **Rust Hub** (`connekt-core` / `connekt-hub`) that abstracts away transport mechanics and exposes one unified peer registry across USB and LAN.

<ThemeDiagram name="architecture" />

## Core Design Principles

### Multi-App Safe per Physical Device
Each mobile app uses the same `peer_id` over USB and Wi-Fi. Different apps on the same phone have separate IDs. Each browser peer gets its own `peer_id`, so tabs can connect independently even when they share a stored `device_id`.

### Link Priority & Automatic Deduplication
Each peer can maintain multiple simultaneous transports inside `PeerRegistry`. The Hub ranks transports by deterministic priority:

| Transport | Priority | Mechanism |
| :--- | :---: | :--- |
| **`adb`** | `100` | Android USB via `adb reverse tcp:19527` |
| **`usbmux`** | `100` | iOS USB via `usbmuxd` loopback listener |
| **`lan`** | `50` | LAN WebSocket (`/ws`) discovered via UDP broadcast or Bonjour (`_connekt._tcp`) |
| **`custom`** | `25` | User-supplied custom `Transport` adapter |
| **`relay`** | `10` | Future authenticated WAN WebSocket relay |

When a device is reachable over **both** USB and LAN:
1. Both connections merge under a **single `peer_id`** (never duplicated as two peers).
2. Outbound traffic routes over the highest-priority active transport (`USB`, priority `100`).
3. The `LAN` link stays warm in `HOT_STANDBY` mode.

## USB → Wi-Fi Zero-Loss Reliable Failover

<ThemeDiagram name="failover" />

1. While tethered, messages, RPCs, and binary streams travel over USB (`ADB reverse` / `usbmuxd`). When `reliable_failover` is negotiated in `HELLO` / `HELLO_ACK`, each direction stamps monotonic 64-bit sequence numbers (`FLAG_HAS_SEQ = 0x02`), retains unacknowledged frames in a `4 MiB` replay ring buffer (plus `512 KiB` high-priority headroom), and sends cumulative `ACK` (`0x06`) frames.
2. The moment the USB cable is unplugged — or if an active link stalls without ACK progress for `800ms` while a standby link is warm, or is replaced by a new physical connection (even of the same transport kind, tracked by physical `link_id`) — the session promotes the surviving link and replays unacknowledged frames in strict order with exact-once receiver deduplication.
3. If the last physical transport drops temporarily, both Hub and mobile SDK hold the session, replay buffer, and active streams alive for a `10s` offline grace window (`session_resume_timeout`). Reconnecting with the same `(peer_id, session_id)` resumes with zero loss; if the Hub restarts (`resumed = false`), stale cursors are ignored cleanly.
4. **USB trust & standby Hub isolation**: Once a session authenticates over USB (`adb`/`usbmux`), the Hub protects it for its entire lifetime — while USB is active, after failing over to Wi-Fi, and throughout its offline grace window — rejecting lower-trust (`lan`/`relay`/custom) `HELLO` handshakes carrying a mismatched `session_id` or legacy handshake. On mobile, while a higher-priority USB link is healthy, a standby LAN connection receiving a non-resumed `HELLO_ACK` or mismatched per-instance `hub_id` (`hub-<32 hex>`) from a different Hub is rejected without displacing USB.
5. When the cable is plugged back in, USB reconnects automatically and reclaims priority `100` seamlessly.

::: info iOS Privacy-First LAN Default
Both Android and iOS keep `enableLan = false` by default. This guarantees that pure USB debugging sessions on iOS **never** trigger Apple's "Local Network" permission prompt unless your app explicitly opts into wireless failover (`enableLan = true`).
:::

## Zero-Copy Routing, Stream Multiplexing & Control Security

- **Multicast fan-out**: Sending to `[peerA, peerB]` or `"*"` wraps the payload once in `bytes::Bytes` (reference-counted) and fans out across target queues with zero buffer copies, backed by per-peer bounded FIFO forwarding queues so one slow peer never stalls others.
- **0-RTT Binary Streams**: `STREAM_OPEN` carries optional JSON metadata (`meta`), while every `STREAM_CHUNK` (`0x21`) carries **zero JSON overhead** (only the `19`-byte CK v1 fixed header, or `27` bytes with the optional `8`-byte `seq` when `reliable_failover` is active, plus raw chunk bytes). Client-originated streams use strictly **ODD** non-zero IDs (`1, 3, 5, ...`) and Hub-originated streams use **EVEN** IDs (`2, 4, 6, ...`).
- **Early Reject & Cancel**: Receivers inspect `stream.meta` immediately on `onStream` and can call `reject(reason)` before reading a single byte, tearing down the stream on the sender cleanly.
- **Loopback-only Control API by default**: `connekt-hub` restricts Control routes (`/`, `/api/v1/*`, `/api/v1/control`) to loopback clients with strict `Origin` checks unless explicitly opted into `--lan-control` / `--auth-token` / `--allow-origin`, while LAN device routes (`/ws`, `/sdk/connekt-peer.js`, `/m`) stay seamlessly reachable.

See [Wire Protocol (CK v1)](/protocol) and [PC Control API](/control-api) for exact binary framing, failover, and security specifications.
