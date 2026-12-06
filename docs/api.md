# Unified API Contract

> This specification defines the shared public API across all six Connekt targets — **Android (Kotlin)**, **iOS & macOS (Swift)**, **Browser / H5 (`@connekt/client/peer`)**, **PC TypeScript (`@connekt/client`)**, **Python (`connekt`)**, and **Rust (`connekt-core`)**. Together with [Wire Protocol (CK v1)](./protocol.md) and [PC Control API](./control-api.md), it forms the single source of truth for the project.

::: info Version notice
All examples below match the current **`main` source checkout**. See [Getting Started](./guide/getting-started.md) for local installation. Published `v0.1.0` registry artifacts use earlier method names.
:::

---

## 1. SDK packages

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

## 2. Identifiers & selecting online peers

Connekt uses three distinct identifiers. Treat `peer_id` as an opaque routing key returned by the Hub — different platforms format it differently (for example, Android uses `<client_id>/<package>`, iOS uses `<bundle>:<random>`, and Web uses `web:...`).

| Purpose | Which ID to use | Notes |
| :--- | :--- | :--- |
| Address one app or browser tab | `peer_id` (`peerId` on mobile/Web) | Always pass back verbatim from the peer list. |
| Group multiple connections on the same device | `device_id` | Can be shared (for example, two browser tabs sharing storage). **Never** use `device_id` as a recipient — requesting it fails with `PEER_OFFLINE`. |
| Separate Hubs for different products | `app_id` | Agreed by Hub and clients to isolate groups. Public routing scope, **not** cryptographic identity proof. |

### Online vs. reconnecting peers

During a brief disconnect on a reliable mobile session, the Hub keeps the peer in the peer list while waiting for reconnection. While reconnecting:

- `transports` is **empty** (`[]`).
- `active_transport` may still hold the previous transport name.
- `/api/v1/health` separates `online_peers` from `reconnecting_peers`.

Always filter for active targets with non-empty `transports` (`p.transports.length > 0`, `!p.transports.isEmpty`, or `if p.transports`), or display a "reconnecting" state in your UI. When a chosen peer disconnects, keep its `peer_id` or prompt the user — do **not** silently fall back to another peer.

### Who receives each call

Assume **PC**, **Phone A**, and **Phone B** are connected to the same Hub:

| Call | Sender | Actual recipients | Notes |
| :--- | :--- | :--- | :--- |
| `send(data)` / `post(data)` / `request(data)` | Phone A (or browser peer) | **PC only** | Mobile/Web shortcuts always target `"pc"`. The PC has no implicit destination. |
| `sendTo(peerB, data)` | Phone A or PC | **Phone B only** | Unicast routed through the Hub. |
| `sendTo([peerA, peerB, peerB], data)` | Phone A | **Phone B only** | Duplicates are collapsed and the sender is excluded. |
| `sendTo([peerB, "*"], data)` | Phone A | **PC and Phone B** | Including `"*"` anywhere in a target list escalates the call to a full broadcast. |
| `broadcast(data)` | Phone A | **PC and Phone B** | Reaches the PC and every other online peer; sender is excluded. |
| `broadcast(data)` | PC | **Phone A and Phone B** | Reaches every online peer. |
| `requestTo(peerB, data)` | Phone A or PC | **Phone B only** | Requests accept **exactly one** recipient (`"*"` and lists are invalid). |

::: warning Empty target lists
Behavior on an empty target list differs across mobile SDKs: Android `sendTo(emptyList(), ...)` throws `ConnektException(INVALID_REQUEST)`, whereas Swift `sendTo([], ...)` returns immediately without sending. Always deduplicate, filter out your own `peerId`, and skip the call when the target list is empty.
:::

---

## 3. Common actions across SDKs

Pick the action you need, then select your language. Assume you have already connected and checked that each target `peer_id` has non-empty `transports`.

### Send to the computer (mobile & browser peers)

::: code-group

```kotlin [Android]
val telemetry = Connekt.channel("telemetry")
telemetry.send("""{"fps":60}""")         // waits for queue space
val queued = telemetry.post("heartbeat") // returns false if busy/expired
```

```swift [iOS]
let telemetry = Connekt.channel("telemetry")
try await telemetry.send("{\"fps\":60}")
let queued = telemetry.post("heartbeat")
```

```ts [Browser Peer]
import { Connekt } from "@connekt/client/peer";

const telemetry = Connekt.channel("telemetry");
await telemetry.send(JSON.stringify({ fps: 60 }));
const queued = telemetry.post("heartbeat");
```

:::

### Send to one app, a filtered group, or everyone

::: code-group

```kotlin [Android]
val chat = Connekt.channel("chat")
val targets = Connekt.peers.value
    .filter { it.peerId != Connekt.peerId && it.transports.isNotEmpty() }
    .map { it.peerId }
    .distinct()

if (targets.isNotEmpty()) {
    chat.sendTo(targets.first(), "hello one")
    chat.sendTo(targets.take(2), "hello group")
}
chat.broadcast("hello everyone")
```

```swift [iOS]
let chat = Connekt.channel("chat")
let targets = Array(NSOrderedSet(array: Connekt.peers
    .filter { $0.peerId != Connekt.peerId && !$0.transports.isEmpty }
    .map { $0.peerId })) as! [String]

if let first = targets.first {
    try await chat.sendTo(first, "hello one")
    try await chat.sendTo(Array(targets.prefix(2)), "hello group")
}
try await chat.broadcast("hello everyone")
```

```ts [PC TypeScript / Browser]
// Use `client` (PC ConnektClient) or `Connekt` (Browser peer).
const chat = client.channel("chat");
const selfId = "peerId" in client ? client.peerId : "";
const targets = [...new Set(
  client.peers
    .filter((p) => p.peer_id !== selfId && p.transports.length > 0)
    .map((p) => p.peer_id),
)];

if (targets.length > 0) {
  await chat.sendTo(targets[0], "hello one");
  await chat.sendTo(targets.slice(0, 2), "hello group");
}
await chat.broadcast("hello everyone");
```

```python [Python]
chat = client.channel("chat")
targets = list(dict.fromkeys(
    p.peer_id for p in client.refresh_peers() if p.transports
))

if targets:
    chat.send_to(targets[0], "hello one")
    chat.send_to(targets[:2], "hello group")
chat.broadcast("hello everyone")
```

```rust [Rust]
let chat = hub.channel("chat");
let targets: Vec<String> = hub
    .list_peers()
    .await
    .into_iter()
    .filter(|p| !p.transports.is_empty())
    .map(|p| p.peer_id)
    .collect();

if let Some(first) = targets.first() {
    chat.send_to(first, "hello one").await?;
    let group: Vec<&str> = targets.iter().take(2).map(String::as_str).collect();
    chat.send_to(group.as_slice(), "hello group").await?;
}
chat.broadcast("hello everyone").await?;
```

:::

### Request a reply (1-to-1 RPC)

::: code-group

```kotlin [Android]
// To PC:
val fromPc = Connekt.channel("echo").request("ping", timeoutMs = 3_000)
// To one peer:
val fromPeer = Connekt.channel("echo").requestTo(targetPeerId, "ping", timeoutMs = 3_000)
```

```swift [iOS]
// To PC:
let fromPc = try await Connekt.channel("echo").request("ping", timeoutMs: 3_000)
// To one peer:
let fromPeer = try await Connekt.channel("echo").requestTo(targetPeerId, "ping", timeoutMs: 3_000)
```

```ts [PC TypeScript / Browser]
// From PC (or Browser to another peer):
const reply = await client.channel("echo").requestTo(targetPeerId, "ping", 3000);
// Browser shortcut to PC:
// const fromPc = await Connekt.channel("echo").request("ping", 3000);
```

```python [Python]
reply = client.channel("echo").request_to(target_peer_id, "ping", timeout_ms=3000)
print(reply.text)
```

```rust [Rust]
use std::time::Duration;

let reply = hub
    .channel("echo")
    .request_to(&target_peer_id, "ping", Duration::from_secs(3))
    .await?;
```

:::

### Transfer a binary file (0-RTT stream)

::: code-group

```kotlin [Android]
val out = Connekt.channel("files").openStream(targetPeerId, mapOf("name" to "sample.txt"))
try {
    out.write("hello".toByteArray())
    out.close() // stops new writes and sends EOF after accepted writes drain
} catch (err: Throwable) {
    out.abort("transfer failed")
    throw err
}
```

```swift [iOS]
let out = try await Connekt.channel("files").openStream(to: targetPeerId, meta: ["name": "sample.txt"])
do {
    try await out.write(Data("hello".utf8))
    out.close()
} catch {
    out.abort(reason: "transfer failed")
    throw error
}
```

```ts [PC TypeScript / Browser]
const out = client.channel("files").openStream(targetPeerId, { name: "sample.txt" });
try {
  await out.write("hello");
  out.close();
} catch (err) {
  out.abort("transfer failed");
  throw err;
}
```

```python [Python]
with client.channel("files").open_stream(target_peer_id, {"name": "sample.txt"}) as out:
    out.write(b"hello")
```

```rust [Rust]
use std::collections::BTreeMap;

let mut meta = BTreeMap::new();
meta.insert("name".into(), "sample.txt".into());
let stream = hub.channel("files").open_stream(&target_peer_id, meta).await?;
stream.write(b"hello".as_slice()).await?;
stream.close().await?;
```

:::

---

## 4. What success & failure mean

### Messages (`post` / `send` / `broadcast`)

| Call | What success guarantees | Failure behavior |
| :--- | :--- | :--- |
| `post`, `postTo` | Returning `true` means the **local SDK** accepted the frame into its queue (which can still happen during a short reliable-session grace window on mobile). It does **not** prove the remote app received or handled it. | Returns `false` if uninitialized, session expired, queue full, or payload/header exceeds limits. |
| `send`, `sendTo`, `broadcast` | On PC (`ConnektClient` / Rust), the returned `delivered_count` is the number of target peer queues that **accepted the frame at the Hub** (for example, two browser tabs sharing `device_id` yield `2`). It does **not** prove the remote app finished processing. On mobile/Web, resolving means the local SDK accepted the frame. | Unicast fails with `PEER_OFFLINE` if missing or `TIMEOUT` if the target queue stays full; oversize payloads/headers fail with `INVALID_REQUEST`. |

### Requests (`request` / `requestTo`)

- **Success**: Exactly one recipient executed its handler and returned a reply.
- **Failure**: Fails with `PEER_OFFLINE`, `NO_HANDLER`, `HANDLER_ERROR`, `INVALID_REQUEST`, `INTERNAL_ERROR`, or `TIMEOUT`.
- **Retries**: After a `TIMEOUT`, the remote handler may still have run. Never retry a side-effecting operation (such as creating an order or charging a balance) unless your application sends a unique idempotency / operation ID.

### Binary streams (`openStream` / `write` / `close`)

Closing a stream does **not** mean the receiver saved the file:

- **Android, iOS, and TypeScript (`@connekt/client` & `@connekt/client/peer`)**: `close()` immediately rejects any further writes while previously accepted writes continue draining before EOF is sent.
- **Python**: `close()` acquires the stream's write lock, waits for any in-progress write to finish, and then sends EOF.
- **Confirming a saved file**:
  1. Sender awaits all `write` / `writeFrom` / `writeFromBlob` calls.
  2. Sender calls `close()` (or `abort(reason)` if any write failed — never let an exception fall into `close()`).
  3. Receiver reads until clean EOF, flushes to disk, verifies size/checksum, and discards any temporary file on error or cancellation (even if cancelled after the last chunk arrives).
  4. Receiver sends an explicit receipt (transfer ID, byte count, SHA-256) on a separate channel.
  5. Only after receiving that receipt should the sender display the transfer as saved.
- **Retrying writes**: When `tryWrite` / `try_write` returns `false`, zero bytes from that call were sent or queued, so you may retry the whole call. In JavaScript and Python, a transport failure mid-write aborts the stream and raises `STREAM_CANCELLED`; the receiver may have partial bytes, so discard any incomplete copy and open a new stream. On mobile, use `write` or `writeFrom` for payloads larger than the default 2 MiB bulk queue.

---

## 5. Shared value types & error categories

- **`Target`**: `PC = "pc"`, `ALL = "*"` (Swift: `Target.pc`, `Target.all`). Rust accepts a `peer_id`, a slice/array of IDs, or `"*"` directly.
- **`TransportKind`**: Built-in transport names are `"adb"` (priority `100`), `"usbmux"` (`100`), `"lan"` (`50`), and `"relay"` (`10`). Custom transports (`TransportKind::Custom(String)`, priority `25`) serialize as their own custom string name, so `PeerInfo.active_transport` and `PeerInfo.transports` are open strings rather than a fixed 4-value enum.
- **`Payload`**: Use `.bytes` for raw bytes and `.text` for UTF-8 (and `.json()` in JS/Python). In Python, `len(payload)` returns the byte count. Rust uses `bytes::Bytes` directly.
- **`PeerInfo`**: `platform` is `"android" | "ios" | "web"`; `transports` lists currently attached links (empty while reconnecting); `active_transport` is the active transport name (or the last active name while reconnecting).
- **`Subscription`**: Safe to call `cancel()` more than once. In Rust, handlers are removed via `hub.clear_message_handlers(ch).await`, `remove_request_handler`, or `remove_stream_handler`.

### Error categories

| Layer | Codes | When they occur |
| :--- | :--- | :--- |
| **Wire protocol (`ErrorCode`)** | `PEER_OFFLINE`, `TIMEOUT`, `NO_HANDLER`, `HANDLER_ERROR`, `INVALID_REQUEST`, `INTERNAL_ERROR`, `STREAM_REJECTED`, `STREAM_CANCELLED` | Returned across CK v1 frames, Control REST/WS results, and all SDK exceptions. |
| **Control HTTP / WS middleware** | `UNAUTHORIZED` (HTTP `401`), `FORBIDDEN` (HTTP `403`), `APP_ID_MISMATCH` (HTTP `409`) | Missing/invalid Bearer token, disallowed `Origin` or non-loopback client without `--lan-control`, or mismatched `app_id`. (Browser/mobile peers also surface `APP_ID_MISMATCH` if `HELLO_ACK.app_id` disagrees.) |
| **Local SDK lifecycle** | Python `CLOSED` | Raised locally by the Python SDK when `client.close()` interrupts a pending `connect()`. |

---

## Appendix: Cross-platform API reference matrix

| Operation | Android (Kotlin) | iOS (Swift) | H5 Peer (`@connekt/client/peer`) | PC Control (`@connekt/client`) | Python (`connekt`) | Rust (`connekt-core`) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Start / Connect** | `Connekt.init(ctx)` | `Connekt.start()` | `await Connekt.connect({ url })` | `await client.connect(timeoutMs?)` | `with ConnektClient(url) as c:` | `ConnektHub::builder().with_adb(...).start().await` |
| **Channel handle** | `Connekt.channel("x")` | `Connekt.channel("x")` | `Connekt.channel("x")` | `c.channel("x")` | `c.channel("x")` | `hub.channel("x")` |
| **Send to the PC** | `ch.send("hi")` | `try await ch.send("hi")` | `await ch.send("hi")` | — | — | — |
| **Send without waiting** | `ch.postTo(id, "hi")` | `ch.postTo(id, "hi")` | `ch.postTo(id, "hi")` | — | — | — |
| **Send to a peer / list** | `ch.sendTo(id, "hi")` | `try await ch.sendTo(id, "hi")` | `await ch.sendTo(id, "hi")` | `await ch.sendTo(id, "hi")` | `ch.send_to(id, "hi")` | `ch.send_to(id, "hi").await?` |
| **Broadcast** | `ch.broadcast("hi")` | `try await ch.broadcast("hi")` | `await ch.broadcast("hi")` | `await ch.broadcast("hi")` | `ch.broadcast("hi")` | `ch.broadcast("hi").await?` |
| **Request a reply** | `ch.requestTo(id, "q")` | `try await ch.requestTo(id, "q")` | `await ch.requestTo(id, "q")` | `await ch.requestTo(id, "q")` | `ch.request_to(id, "q")` | `ch.request_to(id, "q", t).await?` |
| **Receive messages** | `ch.onMessage { }` | `ch.onMessage { }` | `ch.onMessage(() => {})` | `ch.onMessage(() => {})` | `ch.on_message(fn)` | `ch.on_message(fn).await` |
| **Handle requests** | `ch.onRequest { }` | `ch.onRequest { }` | `ch.onRequest(() => ...)` | `ch.onRequest(() => ...)` | `ch.on_request(fn)` | `ch.on_request(fn).await` |
| **Open stream** | `ch.openStream(to, m)` | `try await ch.openStream(to: id, meta: m)` | `ch.openStream(to, m)` | `ch.openStream(to, m)` | `ch.open_stream(to, m)` | `ch.open_stream(to, m).await` |
| **Receive stream** | `ch.onStream { }` | `ch.onStream { }` | `ch.onStream(async s => {})` | `ch.onStream(async s => {})` | `ch.on_stream(fn)` | `ch.on_stream(fn).await` |
| **Stop / Close** | `Connekt.stop()` | `Connekt.stop()` | `Connekt.disconnect()` | `c.close()` | `c.close()` | `hub.shutdown_and_wait(t).await` |
