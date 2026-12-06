# Unified API Contract

> This specification defines the shared public API across all six Connekt targets — **Android (Kotlin)**, **iOS (Swift)**, **Browser / H5 (`@connekt/client/peer`)**, **PC TypeScript (`@connekt/client`)**, **Python (`connekt`)**, and **Rust (`connekt-core`)**. Together with [Wire Protocol (CK v1)](./protocol.md) and [PC Control API](./control-api.md), it forms the single source of truth for the project.

---

## 1. SDK packages

The examples use the current source checkout. See [Getting Started](./guide/getting-started.md) for local installation. The `v0.1.0` tag uses earlier method names.

| Target | Package / Artifact | Registry | Role |
| :--- | :--- | :--- | :--- |
| **Android (Kotlin)** | `dev.mobra.connekt:connekt-sdk`<br>`dev.mobra.connekt:connekt-sdk-no-op` | Maven Central | Peer SDK (+ Release No-Op) |
| **iOS / macOS (Swift)** | `Connekt` / `ConnektNoOp` (`https://github.com/K0ST/Connekt.git`) | SwiftPM | Peer SDK (+ Release No-Op) |
| **Browser / H5 (TS)** | `@connekt/client/peer` (or `/sdk/connekt-peer.js`) | npm | Peer SDK |
| **PC TypeScript / Node** | `@connekt/client` & `@connekt/client/sidecar` | npm | Control SDK & Sidecar |
| **PC Python 3.9+** | `connekt` | PyPI | Control SDK & Sidecar |
| **PC Rust** | `connekt-core` | crates.io | Embedded Hub Core |
| **PC Hub Binary** | `connekt-hub` & `connekt-hub-headless` | GitHub Releases | Standalone Hub / Sidecar |

---

## 2. Choose who receives the message

Use `sendTo(id, data)` for one device, `sendTo(ids, data)` for a list, and `broadcast(data)` for everyone. To wait for a reply from one device, use `requestTo(id, data)`. Python and Rust use `send_to` and `request_to`. Streams follow the same target-first order.

On Android, iOS and browser peers, `send(data)`, `request(data)` and `post(data)` always go to the PC. For a quick update that can be skipped when busy, use `postTo(id, data)` and check the returned boolean. The PC has no implicit destination.

### The same call across SDKs

Assume `id` is a connected device ID and `ids` is a list of selected device IDs. Use these calls inside a coroutine or async function where required.

::: code-group

```kotlin [Android]
val chat = Connekt.channel("chat")
chat.sendTo(id, "hello")
chat.sendTo(ids, "team")
chat.broadcast("everyone")
val reply = Connekt.channel("echo").requestTo(id, "ping", timeoutMs = 3000)
```

```swift [iOS]
let chat = Connekt.channel("chat")
try await chat.sendTo(id, "hello")
try await chat.sendTo(ids, "team")
try await chat.broadcast("everyone")
let reply = try await Connekt.channel("echo").requestTo(id, "ping", timeoutMs: 3000)
```

```ts [JavaScript / TypeScript]
// Use your PC client or a browser peer as client.
const chat = client.channel("chat");
await chat.sendTo(id, "hello");
await chat.sendTo(ids, "team");
await chat.broadcast("everyone");
const reply = await client.channel("echo").requestTo(id, "ping", 3000);
```

```python [Python]
chat = client.channel("chat")
chat.send_to(id, "hello")
chat.send_to(ids, "team")
chat.broadcast("everyone")
reply = client.channel("echo").request_to(id, "ping", timeout_ms=3000)
```

```rust [Rust]
use std::time::Duration;

let chat = hub.channel("chat");
chat.send_to(&id, "hello").await?;
chat.send_to(ids, "team").await?;
chat.broadcast("everyone").await?;
let reply = hub.channel("echo")
    .request_to(&id, "ping", Duration::from_secs(3)).await?;
```

:::

### Which SDK to use

- Android, iOS and browser peers connect to the Hub. Android and iOS default to USB. Enable LAN if you want Wi-Fi failover.
- Node.js and Python connect to a running Hub or start one as a child process. Use `@connekt/client` to control a Hub and `@connekt/client/peer` to join as a device.
- Rust embeds the Hub in your process. Use `hub.channel(name)` to group calls on a channel.

### What a successful call tells you

| Call | What you know | When you need more |
| :--- | :--- | :--- |
| `post`, `postTo` | The local SDK accepted the message if it returned `true`. | Use `send` or `sendTo` if you can wait for space. |
| `send`, `sendTo`, `broadcast` | On the PC, the count tells you how many devices accepted the message into their queues. On a device, the SDK accepted the outgoing message. | Use `requestTo` if you need the other app to confirm it handled the data. |
| `request`, `requestTo` | One device replied. | After a timeout, the app may already have taken the action. Use a unique operation ID before retrying an action such as creating an order. |
| Closing a stream | The sender finished writing. | To confirm a file was saved, have the receiver reply on a separate channel with the transfer ID, byte count and checksum after saving. |

During a short disconnect, the Hub keeps a device in the peer list to allow it to reconnect. An empty `transports` list indicates that no link is currently active. Keep the selected device ID or ask the user to choose another. Use `broadcast` only when everyone should receive the message.

## 3. Shared Value Types

- **`Target`**: `PC = "pc"`, `ALL = "*"` (Swift: `Target.pc`, `Target.all`). Rust accepts a peer ID, a list of IDs or `"*"` directly.
- **`TransportKind`**: `adb (100)`, `usbmux (100)`, `lan (50)`, `custom (25)`, `relay (10)`.
- **`ErrorCode`**: `PEER_OFFLINE`, `TIMEOUT`, `NO_HANDLER`, `HANDLER_ERROR`, `INVALID_REQUEST`, `INTERNAL_ERROR`, `STREAM_REJECTED`, `STREAM_CANCELLED`. *(HTTP Control middleware additionally returns HTTP `401` `UNAUTHORIZED` and `403` `FORBIDDEN` for missing/invalid tokens, disallowed `Origin`, or non-loopback requests when `--lan-control` is off.)*
- **`Payload`**: Use `.bytes` for raw data and `.text` for UTF-8. In Python, `len(payload)` gives the byte count. Rust uses `bytes::Bytes` directly.
- **`PeerInfo`**: `platform` is `"android" | "ios" | "web"`; `active_transport` is `"adb" | "usbmux" | "lan" | "relay"`.
- **`Subscription`**: You can call `cancel()` more than once. Rust registers handlers directly. Use `hub.clear_message_handlers(ch).await` to remove all message listeners for a channel, or `remove_request_handler` and `remove_stream_handler` for the other two kinds.

---

## 4. Cross-Platform API Comparison Matrix

| Operation | Android (Kotlin) | iOS (Swift) | H5 Peer (`@connekt/client/peer`) | PC Control (`@connekt/client`) | Python (`connekt`) | Rust (`connekt-core`) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Start / Connect** | `Connekt.init(ctx)` | `Connekt.start()` | `await Connekt.connect({ url })` | `await client.connect(timeoutMs?)` | `with ConnektClient(url) as c:` | `ConnektHub::builder().start().await` |
| **Channel handle** | `Connekt.channel("x")` | `Connekt.channel("x")` | `Connekt.channel("x")` | `c.channel("x")` | `c.channel("x")` | `hub.channel("x")` |
| **Send to the PC** | `ch.send("hi")` | `try await ch.send("hi")` | `await ch.send("hi")` | — | — | — |
| **Send without waiting** | `ch.postTo(id, "hi")` | `ch.postTo(id, "hi")` | `ch.postTo(id, "hi")` | — | — | — |
| **Send to a device** | `ch.sendTo(id, "hi")` | `try await ch.sendTo(id, "hi")` | `await ch.sendTo(id, "hi")` | `await ch.sendTo(id, "hi")` | `ch.send_to(id, "hi")` | `ch.send_to(id, "hi").await?` |
| **Broadcast** | `ch.broadcast("hi")` | `try await ch.broadcast("hi")` | `await ch.broadcast("hi")` | `await ch.broadcast("hi")` | `ch.broadcast("hi")` | `ch.broadcast("hi").await?` |
| **Request a reply** | `ch.requestTo(id, "q")` | `try await ch.requestTo(id, "q")` | `await ch.requestTo(id, "q")` | `await ch.requestTo(id, "q")` | `ch.request_to(id, "q")` | `ch.request_to(id, "q", t).await?` |
| **Receive messages** | `ch.onMessage { }` | `ch.onMessage { }` | `ch.onMessage(() => {})` | `ch.onMessage(() => {})` | `ch.on_message(fn)` | `ch.on_message(fn).await` |
| **Handle requests** | `ch.onRequest { }` | `ch.onRequest { }` | `ch.onRequest(() => ...)` | `ch.onRequest(() => ...)` | `ch.on_request(fn)` | `ch.on_request(fn).await` |
| **Open stream** | `ch.openStream(to, m)` | `try await ch.openStream(to: id, meta: m)` | `ch.openStream(to, m)` | `ch.openStream(to, m)` | `ch.open_stream(to, m)` | `ch.open_stream(to, m).await` |
| **Receive stream** | `ch.onStream { }` | `ch.onStream { }` | `ch.onStream(async s => {})` | `ch.onStream(async s => {})` | `ch.on_stream(fn)` | `ch.on_stream(fn).await` |
| **Stop / Close** | `Connekt.stop()` | `Connekt.stop()` | `Connekt.disconnect()` | `c.close()` | `c.close()` | `hub.shutdown_and_wait(t).await` |

> **Retrying a write** — When `tryWrite` or `try_write` returns `false`, no chunks from that call were sent or queued. You can retry the whole write. In JavaScript and Python, a transport failure during transmission ends the stream and raises an error. The receiver may already have part of the data. Start a new stream and discard any incomplete copy. On mobile, use `write` or `writeFrom` for writes larger than the default 2 MiB queue.
