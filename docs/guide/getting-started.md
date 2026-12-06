# Getting Started

Go from zero to sending messages, RPC requests, and binary streams across PC, mobile, and Web.

## 1. Start the Hub

Download `connekt-hub` from [GitHub Releases](https://github.com/K0ST/Connekt/releases/latest) (or run `make server` from source):

```bash
./connekt-hub
```

This starts the Hub on `http://127.0.0.1:9527` with:
- **`/`** — Web Debugger (inspect peers, copy `peer_id`, test calls)
- **`/m`** — Built-in browser peer (open one tab to test right away without a phone)

## 2. Install & initialize

| Platform | Need manual init? | Default transport |
| :--- | :--- | :--- |
| **Android** | **No** — auto-starts via `ContentProvider` | USB (`adb reverse`), `enableLan = false` |
| **iOS / macOS** | **Yes** — call `Connekt.start()` once | USB (`usbmuxd`), `enableLan = false` |
| **TypeScript / Python** | **Yes** — connect to `http://127.0.0.1:9527` | HTTP + Control WebSocket |
| **Browser / H5** | **Yes** — call `Connekt.connect()` | WebSocket (`/ws`) |
| **Rust** | **Yes** — embed `ConnektHub::builder()` | Pick USB and/or LAN transports |

::: code-group

```kotlin [Android]
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:0.2.0")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:0.2.0")
}

// Auto-starts over USB. Optional custom setup in Application.onCreate():
Connekt.init(this) {
    appName = "My App"
    enableLan = true // opt into Wi-Fi handover
}
```

```swift [iOS / macOS]
// Package.swift
.package(url: "https://github.com/K0ST/Connekt.git", from: "0.2.0")

// App startup (USB-only by default; zero Local Network prompt)
import Connekt
Connekt.start()
```

```ts [TypeScript (Node)]
// npm install @connekt/client
import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect(); // http://127.0.0.1:9527
```

```ts [Browser / H5]
// npm install @connekt/client  (or import from /sdk/connekt-peer.js)
import { Connekt } from "@connekt/client/peer";

await Connekt.connect({ url: "ws://127.0.0.1:9527/ws" });
```

```python [Python]
# pip install connekt
from connekt import ConnektClient

client = ConnektClient("http://127.0.0.1:9527")
client.connect()
```

```rust [Rust]
// cargo add connekt-core tokio --features tokio/full
use connekt_core::{AdbConfig, ConnektHub, UsbmuxConfig};

// Stop standalone connekt-hub first if both use USB.
let hub = ConnektHub::builder()
    .with_adb(AdbConfig::default())
    .with_usbmux(UsbmuxConfig::default())
    .start().await?;
```

:::

## 3. Send & receive messages

Messages are unidirectional (`String`, bytes, or `Payload`). Mobile/Web shortcuts (`send`, `post`) target the PC; `sendTo` targets one `peer_id` or a list; `broadcast` sends to everyone else.

Always pick online recipients with non-empty `transports` (`p.transports.length > 0`).

::: code-group

```kotlin [Android]
val chat = Connekt.channel("chat")
val sub = chat.onMessage { msg -> println("${msg.src}: ${msg.text}") }

chat.post("""{"fps":60}""")     // non-blocking to PC (returns Boolean)
chat.send("hello pc")           // suspending to PC
chat.sendTo(peerId, "hi")       // to one peer
chat.broadcast("reload")        // to PC + all other peers
```

```swift [iOS / macOS]
let chat = Connekt.channel("chat")
let sub = chat.onMessage { msg in print("\(msg.src): \(msg.text)") }

chat.post("{\"fps\":60}")
try await chat.send("hello pc")
try await chat.sendTo(peerId, "hi")
try await chat.broadcast("reload")
```

```ts [TypeScript]
const chat = client.channel("chat");
const sub = chat.onMessage((msg) => console.log(msg.src, msg.text));

const peer = (await client.refreshPeers()).find((p) => p.transports.length > 0);
if (peer) await chat.sendTo(peer.peer_id, "hi");
await chat.broadcast("reload");
```

```python [Python]
chat = client.channel("chat")
sub = chat.on_message(lambda msg: print(msg.src, msg.text))

peers = [p for p in client.refresh_peers() if p.transports]
if peers:
    chat.send_to(peers[0].peer_id, "hi")
chat.broadcast("reload")
```

```rust [Rust]
let chat = hub.channel("chat");
chat.on_message(|msg| println!("{}: {:?}", msg.src, msg.payload)).await;

chat.send_to(&peer_id, "hi").await?;
chat.broadcast("reload").await?;
```

:::

## 4. Request & reply (RPC)

Requests are 1-to-1 with timeouts and typed errors. Register `onRequest` on the receiving side.

::: tip Testing phone → PC replies
The `/m` tab replies to `echo` automatically. On the PC Web Debugger (`/`), click **Enable demo replies** (or register `echo` in your PC script) before calling `request("ping")` from a phone.
:::

::: code-group

```kotlin [Android]
val echo = Connekt.channel("echo")
val sub = echo.onRequest { req -> req.payload }

val reply = echo.request("ping", timeoutMs = 5_000)
println(reply.text) // ping
```

```swift [iOS / macOS]
let echo = Connekt.channel("echo")
let sub = echo.onRequest { req in req.payload }

let reply = try await echo.request("ping", timeoutMs: 5_000)
print(reply.text) // ping
```

```ts [TypeScript]
const echo = client.channel("echo");
echo.onRequest((req) => req.payload);

const reply = await echo.requestTo(peerId, "ping", 5000);
console.log(reply.text); // ping
```

```python [Python]
echo = client.channel("echo")
echo.on_request(lambda req: req.payload)

reply = echo.request_to(peer_id, "ping", timeout_ms=5000)
print(reply.text)  # ping
```

```rust [Rust]
use std::time::Duration;

let echo = hub.channel("echo");
echo.on_request(|req| async move { Ok(req.payload) }).await;

let reply = echo.request_to(&peer_id, "ping", Duration::from_secs(5)).await?;
```

:::

## 5. Send a file / binary stream

Streams are 0-RTT, auto-chunked at 64 KiB, and carry JSON `meta`. Receivers can call `reject()` before reading any bytes.

::: code-group

```kotlin [Android]
// Send
val out = Connekt.channel("files").openStream(meta = mapOf("name" to file.name))
try {
    file.inputStream().use { out.writeFrom(it) }
    out.close()
} catch (e: Throwable) {
    out.abort("failed"); throw e
}

// Receive
Connekt.channel("files").onStream { stream ->
    if (stream.meta["mime"] == "video/mp4") { stream.reject("blocked"); return@onStream }
    targetFile.outputStream().use { stream.readTo(it) }
}
```

```swift [iOS / macOS]
// Send
let out = try await Connekt.channel("files").openStream(meta: ["name": fileURL.lastPathComponent])
do {
    try await out.writeFrom(fileURL: fileURL)
    out.close()
} catch {
    out.abort(reason: "failed"); throw error
}

// Receive
Connekt.channel("files").onStream { stream in
    if stream.meta["mime"] == "video/mp4" { stream.reject(reason: "blocked"); return }
    try? await stream.readTo(fileURL: destURL)
}
```

```ts [TypeScript]
// Send
const out = client.channel("files").openStream(peerId, { name: "photo.png", mime: "image/png" });
await out.write(pngBytes);
out.close();

// Receive
client.channel("files").onStream(async (stream) => {
  if (stream.meta.mime === "video/mp4") { stream.reject("blocked"); return; }
  for await (const chunk of stream) console.log(chunk.bytes.length);
});
```

```python [Python]
# Send
with client.channel("files").open_stream(peer_id, {"name": "photo.png"}) as out:
    out.write(png_bytes)

# Receive
def on_file(stream):
    if stream.meta.get("mime") == "video/mp4":
        stream.reject("blocked")
        return
    for chunk in stream:
        print(len(chunk))

client.channel("files").on_stream(on_file)
```

```rust [Rust]
use std::collections::BTreeMap;

// Send
let mut meta = BTreeMap::new();
meta.insert("name".into(), "photo.png".into());
let out = hub.channel("files").open_stream(&peer_id, meta).await?;
out.write(png_bytes).await?;
out.close().await?;

// Receive
hub.channel("files").on_stream(|mut s| async move {
    while let Some(Ok(chunk)) = s.recv().await { println!("{} B", chunk.len()); }
}).await;
```

:::

> `close()` finishes sending queued chunks — if you need proof the receiver saved the file to disk, have the receiver send a small receipt message back on another channel.

## If the request fails

- **No peers**: Keep `/m` open, or confirm USB trust and bring the Android debug app to the foreground.
- **Android USB (`adb reverse`)**: Run `adb reverse --list`. Default Hub uses `tcp:19527` and will not steal a port owned by another Hub — stop the other Hub and let it retry.
- **iOS Wi-Fi (`Bonjour`)**: Set `enableLan = true` and add `NSLocalNetworkUsageDescription` + `NSBonjourServices` (`_connekt._tcp`) to `Info.plist`. See [iOS Guide](/sdks/ios#local-network-and-info-plist).
- **`NO_HANDLER`**: Register a handler on the exact case-sensitive channel name (or click **Enable demo replies** on `/`).
- **`APP_ID_MISMATCH` / wrong target**: Match `app_id` on both ends ([Multiple Hubs](/control-api#separate-products)), and always target `peer_id` (not `device_id`).

## Next steps

- Deep-dive SDK guides: [Android](/sdks/android) · [iOS](/sdks/ios) · [TypeScript & Web](/sdks/typescript) · [Python](/sdks/python) · [Rust](/sdks/rust)
- [API Reference](/api) · [Architecture & Failover](/guide/architecture) · [Production No-Op Builds](/guide/no-op)
