# Architecture & Failover

Connekt uses a star-topology **Rust Hub** (`connekt-core` / `connekt-hub`) on your computer. All traffic between desktop tools, mobile apps, and browser tabs flows through the Hub — app-to-app messages are **relayed by the Hub**, not sent over direct phone-to-phone connections.

<ThemeDiagram name="architecture" />

## What link switching means for your app

How your app behaves when a cable is unplugged depends on which transports are enabled:

| Setup | What happens when USB is unplugged | Prerequisites |
| :--- | :--- | :--- |
| **USB only (mobile default)** | The link drops immediately. The session enters the offline grace window (`10s` default) and resumes only if USB is plugged back in before the window expires. | Default (`enableLan = false` on Android & iOS). Zero iOS Local Network permission prompt. |
| **USB + optional LAN Wi-Fi (dual-link)** | Traffic promotes onto the warm Wi-Fi link under the same `peer_id`, replaying unacknowledged frames in order so in-flight RPCs and streams continue without dropped frames. Plugging USB back in reclaims primary priority. | Explicitly set `enableLan = true`, grant LAN permission on iOS (`Info.plist` + system prompt), and reach the **same** Hub instance over Wi-Fi. |
| **All links disconnected (or Browser/H5)** | Mobile reliable sessions pause for up to `session_resume_timeout` (`10s` default); `transports` becomes `[]` in peer lists. Browser/H5 peers do **not** negotiate `reliable_failover`, so reconnecting a browser tab ends any open streams and pending requests. | Registered message/request/stream listeners stay active across reconnects. |

<ThemeDiagram name="failover" />

*The animation above illustrates the **dual-link** setup (`enableLan = true` with `HOT_STANDBY` connected to the same Hub).*

## Connection recovery vs. request timeout

Session recovery and request timeouts run on **independent timers**:

- **Session resume grace window** (`session_resume_timeout` / `sessionResumeTimeoutMs`): defaults to **`10s`**.
- **Mobile request timeout** (`defaultRequestTimeoutMs`): defaults to **`5s`** (unless overridden per call via `timeoutMs`).

Because these timers are independent, an app can recover its session while an older request still times out:

| Outage scenario | Session & streams | In-flight requests | What your app should do |
| :--- | :--- | :--- | :--- |
| **1. One link drops, standby link is warm** | Session promotes immediately; unacknowledged frames replay in order. | Continue normally. | No action needed. |
| **2. All links drop, reconnect within grace window (e.g. at second 6)** | Session resumes (`resumed = true`) with streams and replay state intact. | Requests with a `5s` timeout already failed with `TIMEOUT` at second 5 (even though the session survived). Longer timeouts (e.g. `15s`) can still succeed. | Do **not** blindly retry side-effecting operations after a timeout — include an idempotency / operation ID. |
| **3. Grace window expires (> `10s`)** | Session terminates; peer leaves the peer list (`peer_offline`); open streams fail with `PEER_OFFLINE`. | All pending requests fail. | Wait for reconnect (new session) and start fresh transfers. |
| **4. Hub restarts (`resumed = false`)** | A brand-new session starts from `seq = 1`. Stale cursors, old streams, and old requests are never carried across a Hub restart. | Pending requests fail or time out. | Re-establish application state and restart any transfers. |

::: tip Checking peer availability
While a peer is inside its offline grace window, it stays in the peer list with `"transports": []` (while `active_transport` may still display its previous link). Filter by non-empty `transports` before sending new commands, or check `online_peers` vs. `reconnecting_peers` on `/api/v1/health`.
:::

## Core routing mechanics

### Multi-app identity per physical device
Each mobile app keeps the same `peer_id` across USB and Wi-Fi so the Hub merges both links under one peer entry. Separate apps on the same phone get separate `peer_id`s. Each browser tab gets its own `peer_id` even when tabs on the same origin share a stored `device_id`.

### Transport priority & link deduplication
Inside `PeerRegistry`, transports rank by deterministic priority:

| Transport | Priority | Mechanism |
| :--- | :---: | :--- |
| **`adb`** | `100` | Android USB via `adb reverse` (default port `19527`, or derived from `app_id`) |
| **`usbmux`** | `100` | iOS USB via `usbmuxd` loopback listener (`19530..19539`, or derived from `app_id`) |
| **`lan`** | `50` | LAN WebSocket (`/ws`) via UDP discovery, Bonjour (`_connekt._tcp`), or explicit URL |
| **`custom`** | `25` | User-supplied custom `Transport` adapter |
| **`relay`** | `10` | Authenticated WAN WebSocket relay |

When both USB and LAN are connected to the same Hub:
1. Both links merge under one `peer_id` (never duplicated as two peers).
2. Outbound traffic uses the highest-priority active transport (`USB`, priority `100`).
3. The `LAN` link stays warm in `HOT_STANDBY` mode and takes over automatically on cable unplug or an ACK stall (`800ms` default).

### Security & isolation highlights
- **USB trust precedence**: Once a reliable session authenticates over USB (`adb` / `usbmux`), the Hub protects it across active USB, Wi-Fi failover, and its offline grace window — rejecting lower-trust LAN handshakes with a mismatched `session_id` or legacy non-reliable handshake.
- **Standby Hub isolation**: While a mobile client has a healthy USB link, a standby LAN connection receiving a non-resumed `HELLO_ACK` or a different `hub_id` from another computer on the LAN is rejected without displacing USB.
- **Zero-copy Hub fan-out & bounded queues**: Multicast and broadcast payloads are wrapped once in reference-counted `bytes::Bytes` and fanned out through bounded per-peer FIFO queues so one slow receiver cannot block healthy peers.
- **Loopback-only Control API by default**: `connekt-hub` restricts Control routes to loopback unless `--lan-control` is passed, while keeping device routes (`/ws`, `/sdk/connekt-peer.js`, `/m`) accessible on LAN.

For wire framing, sequence replay, `app_id` isolation, and Control API security rules, see [Wire Protocol (CK v1)](/protocol) and [PC Control API](/control-api).
