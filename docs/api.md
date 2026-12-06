# API Reference

Shared public API across **Android (Kotlin)**, **iOS & macOS (Swift)**, **Browser (`@connekt/client/peer`)**, **PC TypeScript (`@connekt/client`)**, **Python (`connekt`)**, and **Rust (`connekt-core`)**.

## Packages (`v0.2.0`)

| Target | Package | Registry |
| :--- | :--- | :--- |
| **Android** | `dev.mobra.connekt:connekt-sdk` · `connekt-sdk-no-op` | Maven Central |
| **iOS / macOS** | `Connekt` · `ConnektNoOp` (`github.com/K0ST/Connekt`) | SwiftPM |
| **TypeScript & Web** | `@connekt/client` (`.`, `/peer`, `/sidecar`, `/protocol`) | npm |
| **Python 3.9+** | `connekt` | PyPI |
| **Rust** | `connekt-core` | crates.io |
| **Hub Binary** | `connekt-hub` · `connekt-hub-headless` | GitHub Releases |

## IDs & targeting

Treat `peer_id` as an opaque string — formats vary by platform (Android `<id>/<pkg>`, iOS `<bundle>:<id>`, Web `web:<id>`).

| ID | Purpose | Rule |
| :--- | :--- | :--- |
| **`peer_id`** (`peerId`) | Address one app or browser tab | Pass back verbatim from the peer list. |
| **`device_id`** | Group multiple connections on one device | Shared across same-origin browser tabs; **never** pass as a recipient (gives `PEER_OFFLINE`). |
| **`app_id`** | Isolate Hubs for separate products | Public routing scope, not identity proof. |

Filter ready peers by non-empty `transports` (`transports: []` means reconnecting in the grace window; `active_transport` may keep its previous value).

### Delivery rules (PC, Phone A, Phone B connected)

| Call | Sender | Recipients |
| :--- | :--- | :--- |
| `send(data)` / `post(data)` / `request(data)` | Phone A or Browser | **PC only** (PC has no implicit target) |
| `sendTo(peerB, data)` | Phone A or PC | **Phone B only** |
| `sendTo([peerA, peerB, peerB], data)` | Phone A | **Phone B only** (deduplicated, self excluded) |
| `sendTo([peerB, "*"], data)` | Phone A | **PC + Phone B** (`*` escalates list to broadcast) |
| `broadcast(data)` | Phone A / PC | All other online peers (+ PC when sent from a peer) |
| `requestTo(peerB, data)` | Phone A or PC | **Phone B only** (always 1 recipient; never `*` or list) |

> **Empty lists**: Android `sendTo(emptyList(), ...)` throws `INVALID_REQUEST`; Swift `sendTo([], ...)` returns without sending. Check non-empty before sending.

## What success & failure mean

| Primitive | What success proves | Failures & retries |
| :--- | :--- | :--- |
| **`post` / `postTo`** | Local SDK enqueued the frame (can still return `true` during a short mobile grace disconnect). | Returns `false` if busy, expired, or invalid. |
| **`send` / `sendTo` / `broadcast`** | PC returns `delivered_count` (Hub queues accepted, e.g. `2` for two tabs — not handler completion). Mobile/Web resolves on local enqueue. | Single target fails with `PEER_OFFLINE`, `TIMEOUT`, or `INVALID_REQUEST`. |
| **`request` / `requestTo`** | Target handler ran and replied. | Fails with `PEER_OFFLINE`, `NO_HANDLER`, `HANDLER_ERROR`, `TIMEOUT`, `INVALID_REQUEST`, `INTERNAL_ERROR`. On `TIMEOUT`, use an idempotency ID before retrying side effects. |
| **Streams (`close()`)** | Sender queued EOF (Android/iOS/JS reject new writes and drain accepted ones; Python waits on the write lock). Does **not** confirm disk save. | Send an app-level receipt (`transfer_id`, bytes, SHA-256) on another channel. `tryWrite == false` sent zero bytes (safe to retry). Mid-write transport failure aborts with `STREAM_CANCELLED`; start a new stream. |

## Shared types & errors

- **`Target`**: `PC = "pc"`, `ALL = "*"` (Swift: `Target.pc`, `Target.all`).
- **`TransportKind`**: Built-ins `"adb"` (`100`), `"usbmux"` (`100`), `"lan"` (`50`), `"relay"` (`10`), plus custom names (`Custom(String)`, `25`) — treat `active_transport` as an open string.
- **`Payload`**: `.bytes`, `.text`, and `.json()` (JS/Python). Rust uses `bytes::Bytes`.
- **`Subscription`**: Idempotent `cancel()`. Rust uses `clear_message_handlers` / `remove_request_handler` / `remove_stream_handler`.

| Layer | Codes |
| :--- | :--- |
| **Wire (`ErrorCode`)** | `PEER_OFFLINE`, `TIMEOUT`, `NO_HANDLER`, `HANDLER_ERROR`, `INVALID_REQUEST`, `INTERNAL_ERROR`, `STREAM_REJECTED`, `STREAM_CANCELLED` |
| **Control HTTP / WS** | `UNAUTHORIZED` (`401`), `FORBIDDEN` (`403`), `APP_ID_MISMATCH` (`409`, also raised by peers on `HELLO_ACK` mismatch) |
| **SDK local** | Python `CLOSED` (when `close()` cancels `connect()`) |

## Cross-platform reference matrix

| Operation | Android (Kotlin) | iOS (Swift) | Browser (`@connekt/client/peer`) | PC TS (`@connekt/client`) | Python (`connekt`) | Rust (`connekt-core`) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Start / Connect** | Auto (`Connekt.init`) | `Connekt.start()` | `await Connekt.connect()` | `await ConnektClient.connect()` | `with ConnektClient(url) as c:` | `ConnektHub::builder().with_adb(...).start().await` |
| **Channel** | `Connekt.channel("x")` | `Connekt.channel("x")` | `Connekt.channel("x")` | `c.channel("x")` | `c.channel("x")` | `hub.channel("x")` |
| **Send to PC** | `ch.send("hi")` | `try await ch.send("hi")` | `await ch.send("hi")` | — | — | — |
| **Non-blocking** | `ch.postTo(id, "hi")` | `ch.postTo(id, "hi")` | `ch.postTo(id, "hi")` | — | — | — |
| **Send to peer/list** | `ch.sendTo(id, "hi")` | `try await ch.sendTo(id, "hi")` | `await ch.sendTo(id, "hi")` | `await ch.sendTo(id, "hi")` | `ch.send_to(id, "hi")` | `ch.send_to(id, "hi").await?` |
| **Broadcast** | `ch.broadcast("hi")` | `try await ch.broadcast("hi")` | `await ch.broadcast("hi")` | `await ch.broadcast("hi")` | `ch.broadcast("hi")` | `ch.broadcast("hi").await?` |
| **Request** | `ch.requestTo(id, "q")` | `try await ch.requestTo(id, "q")` | `await ch.requestTo(id, "q")` | `await ch.requestTo(id, "q")` | `ch.request_to(id, "q")` | `ch.request_to(id, "q", t).await?` |
| **On message** | `ch.onMessage { }` | `ch.onMessage { }` | `ch.onMessage(() => {})` | `ch.onMessage(() => {})` | `ch.on_message(fn)` | `ch.on_message(fn).await` |
| **On request** | `ch.onRequest { }` | `ch.onRequest { }` | `ch.onRequest(() => ...)` | `ch.onRequest(() => ...)` | `ch.on_request(fn)` | `ch.on_request(fn).await` |
| **Open stream** | `ch.openStream(to, m)` | `try await ch.openStream(to: id, meta: m)` | `ch.openStream(to, m)` | `ch.openStream(to, m)` | `ch.open_stream(to, m)` | `ch.open_stream(to, m).await` |
| **On stream** | `ch.onStream { }` | `ch.onStream { }` | `ch.onStream(async s => {})` | `ch.onStream(async s => {})` | `ch.on_stream(fn)` | `ch.on_stream(fn).await` |
| **Stop / Close** | `Connekt.stop()` | `Connekt.stop()` | `Connekt.disconnect()` | `c.close()` | `c.close()` | `hub.shutdown_and_wait(t).await` |
