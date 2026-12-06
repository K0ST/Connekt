# Architecture & Failover

Connekt runs a star-topology **Rust Hub** (`connekt-core` / `connekt-hub`) on your computer. All desktop, mobile, and browser traffic flows through the Hub — app-to-app messages are **relayed by the Hub**, not sent phone-to-phone.

<ThemeDiagram name="architecture" />

## What happens when you unplug

| Setup | Behavior on unplug | Notes |
| :--- | :--- | :--- |
| **USB only (mobile default)** | Link drops; session waits in a `10s` grace window and resumes if USB returns in time. | `enableLan = false` by default. Zero iOS Local Network prompt. |
| **USB + LAN Wi-Fi (`enableLan = true`)** | Traffic promotes to warm Wi-Fi under the same `peer_id`, replaying unacked frames with zero drops. Plugging USB back in reclaims primary priority. | Requires `enableLan = true`, iOS `Info.plist` + permission, and reaching the **same** Hub. |
| **Browser / H5** | Reconnects automatically, but ends open streams and pending requests. | Browser peers do not use `reliable_failover`; listeners stay active. |

<ThemeDiagram name="failover" />

*Animation illustrates the dual-link setup (`enableLan = true` in `HOT_STANDBY` connected to the same Hub).*

## Connection recovery vs. request timeout

Session recovery (`10s` default) and mobile request timeout (`5s` default) run on **separate timers**:

| Outage scenario | Session & streams | In-flight requests |
| :--- | :--- | :--- |
| **1. One link drops, standby warm** | Seamless replay on standby link. | Continue normally. |
| **2. All links drop, reconnect within `10s`** (e.g. at 6s) | Resumes cleanly (`resumed = true`). | A `5s` request already failed with `TIMEOUT` at 5s. Never blindly retry side effects — use an idempotency ID. |
| **3. Grace window expires (> `10s`)** | Session closes; peer leaves list; streams fail (`PEER_OFFLINE`). | All pending requests fail. |
| **4. Hub restarts (`resumed = false`)** | Fresh session starts from `seq = 1`. | Old requests and streams do not carry over. |

While paused in the grace window, a peer stays in the peer list with `"transports": []` (while `active_transport` may keep its last value). Filter by non-empty `transports` before sending.

## Transport priority & guarantees

| Transport | Priority | Mechanism |
| :--- | :---: | :--- |
| **`adb`** | `100` | Android USB (`adb reverse`, default port `19527`) |
| **`usbmux`** | `100` | iOS USB (`usbmuxd`, default ports `19530..19539`) |
| **`lan`** | `50` | LAN WebSocket (`/ws`) via UDP, Bonjour (`_connekt._tcp`), or explicit URL |
| **`custom`** | `25` | Custom `Transport` adapter |
| **`relay`** | `10` | Authenticated WAN WebSocket relay |

- **Link merging**: USB and LAN from the same app share one `peer_id` and merge into a single peer entry.
- **USB trust & Hub isolation**: Once authenticated over USB, the Hub rejects mismatched LAN handshakes for that session's lifetime (including grace window). Mobile clients also reject standby LAN links pointing at a different `hub_id`.
- **Bounded per-peer queues**: Multicast fans out zero-copy via `bytes::Bytes` with bounded queues so one slow peer never stalls others.
- **Loopback Control default**: Control routes (`/`, `/api/v1/*`, `/api/v1/control`) are loopback-only unless `--lan-control` is set; device routes (`/ws`, `/m`, `/sdk/connekt-peer.js`) stay open on LAN.

See [Wire Protocol (CK v1)](/protocol) and [PC Control API](/control-api) for exact specifications.
