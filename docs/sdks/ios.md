# iOS & macOS SDK (SwiftPM)

Zero-dependency Swift SDK (`Connekt` & `ConnektNoOp`) with native `usbmuxd` USB support, optional LAN WebSocket + Bonjour discovery, and Apple's `PrivacyInfo.xcprivacy`.

- **iOS 15+**: Full support for iPhone/iPad USB (`usbmuxd`) and optional LAN Wi-Fi (`Network.framework`).
- **macOS 13+**: The Swift package compiles and runs LAN/unit tests on macOS. Note that `usbmuxd` USB tunneling applies to tethered iOS devices, and the current non-iOS `#else` branch in `SessionManager.swift` still reports `platform = "ios"` and `model = "macOS-SwiftTest"` in `HELLO` — treat macOS support as build/LAN-testable rather than identical to iPhone USB.

::: info Version notice
These examples use the current **`main` source checkout**. The `v0.1.0` tag predates `sendTo`, `postTo`, `requestTo`, `broadcast`, and `appId` isolation.
:::

## Installation

In Xcode, choose *File → Add Package Dependencies… → Add Local…* and select the repository root.

For SwiftPM, place the checkout next to your package and add it in `Package.swift`:

```swift
// Inside Package(...)
dependencies: [
    .package(name: "Connekt", path: "../Connekt")
],
targets: [
    .target(name: "MyApp", dependencies: [
        .product(name: "Connekt", package: "Connekt")
    ])
]
```

Exported products:
- **`Connekt`** — Full runtime SDK (Debug / internal builds)
- **`ConnektNoOp`** — Stub product for Release targets (see [Production No-Op Builds](/guide/no-op))

## Connect & observe state

Start with **USB only** (`enableLan = false`, the default). Listeners can be registered safely before calling `Connekt.start()`.

```swift
import Foundation
import Connekt

// USB-only by default (zero iOS Local Network permission prompt).
Connekt.start { config in
    config.appName = "My iOS App"
}
```

Observe connection transitions and online peers using `AsyncStream` (`Connekt.stateStream`, `Connekt.peersStream`) or callback subscriptions (`onStateChanged`, `onPeersChanged`). Cancel subscriptions and call `Connekt.stop()` when tearing down.

```swift
import Connekt

let stateTask = Task {
    for await state in Connekt.stateStream {
        print("Connection state:", state)
    }
}

let peersTask = Task {
    for await peers in Connekt.peersStream {
        let ready = peers.filter { $0.peerId != Connekt.peerId && !$0.transports.isEmpty }
        print("Ready peers:", ready.map(\.peerId))
    }
}

let stateSub = Connekt.onStateChanged { state in
    print("State callback:", state)
}

// Cleanup when stopping:
stateSub.cancel()
stateTask.cancel()
peersTask.cancel()
Connekt.stop()
```

## Local Network and Info.plist

iOS requires host app declarations before an app can talk on the local network or browse Bonjour services. Choose the setup that matches your transport mode:

| Mode | SDK config | Required `Info.plist` keys |
| :--- | :--- | :--- |
| **USB only (default)** | `Connekt.start()` (`enableLan = false`) | **None.** No Local Network dialog is shown. |
| **Manual LAN URL** | `config.enableLan = true`, `config.enableLanDiscovery = false`, `config.lanServerUrl = "ws://<pc-ip>:9527/ws"` | `NSLocalNetworkUsageDescription`. For plain `ws://` on LAN, also add `NSAppTransportSecurity` → `NSAllowsLocalNetworking = true` (do **not** copy `NSAllowsArbitraryLoads` from the Demo app). |
| **Bonjour auto-discovery** | `config.enableLan = true` (`enableLanDiscovery = true` by default) | `NSLocalNetworkUsageDescription` **and** `NSBonjourServices` containing `_connekt._tcp` (plus `NSAllowsLocalNetworking = true` for plain `ws://`). |

Minimal `Info.plist` entries for optional Wi-Fi + Bonjour discovery:

```xml
<key>NSLocalNetworkUsageDescription</key>
<string>Connect to the Connekt Hub on your local network for debugging and Wi-Fi handover.</string>
<key>NSBonjourServices</key>
<array>
    <string>_connekt._tcp</string>
</array>
<key>NSAppTransportSecurity</key>
<dict>
    <key>NSAllowsLocalNetworking</key>
    <true/>
</dict>
```

Enable optional LAN handover in Swift (failover defaults — `10s` session resume window, `4 MiB` replay buffer, `800ms` ACK stall timeout — apply automatically without repeating them):

```swift
Connekt.start { config in
    config.appName = "My iOS App"
    config.enableLan = true
    config.lanAutoSwitch = .hotStandby // or .onUsbDisconnect / .manualOnly
}
```

Verify all three Local Network permission cases on a fresh install:
- **Allow**: USB connects first and Wi-Fi joins in standby (or directly if unplugged).
- **Don't Allow**: USB continues working, while LAN discovery and WebSocket connections cannot reach the Hub.
- **Re-enable later**: Toggle permission back on in **Settings → Privacy & Security → Local Network**, then return to the app (or call `Connekt.transports.connectLan("ws://...")`).

With USB enabled, `.onUsbDisconnect` waits for an established USB connection to drop before dialing Wi-Fi, even when `lanServerUrl` is set. Automatic Wi-Fi reconnects stop when USB returns. Note that session resume (`sessionResumeTimeoutMs`, default `10s`) and request timeout (`defaultRequestTimeoutMs`, default `5s`) run independently — see [Architecture & Failover](/guide/architecture#connection-recovery-vs-request-timeout).

## Send and receive messages

Use `send` and `post` for the computer, `sendTo` and `postTo` with the recipient first for another peer or list, and `broadcast` for everyone. Each accepts `String`, `Data`, or `Payload`.

Deduplicate target lists and exclude `Connekt.peerId`. Note that `sendTo([], ...)` returns immediately without sending.

```swift
import Foundation
import Connekt

let sync = Connekt.channel("sync")
let msgSub = sync.onMessage { msg in
    print("From \(msg.src): \(msg.text)")
}

func sendExamples() async throws {
    try await sync.send("ready")
    let queued = Connekt.channel("telemetry").post("{\"fps\":60}") // local queue acceptance only
    print("Queued:", queued)

    let ids = Array(Set(
        Connekt.peers
            .filter { $0.peerId != Connekt.peerId && !$0.transports.isEmpty }
            .map(\.peerId)
    ))
    if let peerId = ids.first {
        try await sync.sendTo(peerId, "refresh")
        sync.postTo(peerId, Data([1, 2]))
    }
    if ids.count >= 2 {
        try await sync.sendTo([ids[0], ids[1]], Payload.of("reload"))
    }
    try await sync.broadcast("reload")
}
```

Call `msgSub.cancel()` when you no longer want to receive messages.

## Requests (RPC)

Before sending `request("ping")` from iOS to the PC, make sure the PC has an `echo` handler:

1. Start the Hub (`make server`), open `http://127.0.0.1:9527/`, and click **Enable demo replies** (off by default), **or** register an `echo` handler in your PC SDK.
2. Remember that `http://127.0.0.1:9527/m` is another peer (replying to `requestTo(webPeerId, "ping")`), not the PC Hub itself.
3. Without a PC handler, `request("ping")` throws `ConnektError(.noHandler)` (`NO_HANDLER`).

```swift
import Connekt

let reqSub = Connekt.channel("device_info").onRequest { _ in
    return Payload.of("{\"ok\":true}")
}

func pingExamples(otherPeerId: String) async throws {
    // Expects "ping" when PC demo replies or an echo handler is enabled.
    let fromPc = try await Connekt.channel("echo").request("ping", timeoutMs: 5_000)
    print("PC replied:", fromPc.text)

    // Empty payload request to another peer (uses defaultRequestTimeoutMs = 5s).
    let info = try await Connekt.channel("device_info").requestTo(otherPeerId)
    print("Peer info:", info.text)
}
```

## Binary streams (file transfer)

`"files"` below is a custom channel — register a matching `"files"` handler on the receiver (the built-in Web Debugger uses `"file_drop"` when the **File Drop** scene is open in `/`).

`out.close()` rejects new writes immediately and sends EOF once previously accepted writes drain; it does **not** guarantee the receiver finished saving the file. Send an explicit receipt back on another channel after flushing and validating the file.

```swift
import Foundation
import Connekt

func uploadSampleFile() async throws {
    let fileURL = FileManager.default.temporaryDirectory.appendingPathComponent("sample.txt")
    try Data("hello from iOS".utf8).write(to: fileURL)

    let out = try await Connekt.channel("files").openStream(
        to: Target.pc,
        meta: ["filename": fileURL.lastPathComponent, "mime": "text/plain"]
    )
    do {
        try await out.writeFrom(fileURL: fileURL)
        out.close()
    } catch {
        out.abort(reason: "Upload failed")
        throw error
    }
}

let streamSub = Connekt.channel("files").onStream { stream in
    if stream.meta["mime"] == "video/mp4" {
        stream.reject(reason: "unsupported")
        return
    }
    do {
        for try await chunk in stream.chunks {
            print("Received \(chunk.size) bytes")
        }
    } catch {
        print("Transfer interrupted: \(error)")
    }
}
```

### Reliability & backpressure guarantees

- Writes on one stream run in order. `close()` stops new writes and waits for accepted writes before sending EOF. `tryWrite` returns `false` without sending any chunks if another write is active or the queue cannot fit the write. Use `try await out.writeFrom(fileURL:)` for large files.
- `readTo(fileURL:)` writes to a temporary file in the destination directory and atomically replaces the destination only after clean EOF.
- **Pre-queue validation**: Payloads > `16 MiB` or JSON headers > `65_535` bytes fail immediately with `ConnektError(.invalidRequest)` before entering the replay buffer.
- **Bounded inbound streams & cancellation**: `InboundStream` caps queued data at `8 MiB` / `256` chunks and fails slow consumers with `ConnektError(.streamCancelled)`. Local `cancel()` or `reject()` fails active `readTo` / `chunks` consumers instead of returning truncated data as EOF.
- **Standby Hub isolation**: While an active USB link is healthy, a standby LAN connection receiving a non-resumed `HELLO_ACK` or mismatched `hub_id` from a different Hub is rejected without displacing USB.

## Multiple Hubs & switching `appId`

To connect to multiple Hubs concurrently (or isolate sessions from the `Connekt` singleton), instantiate `ConnektClient(config:)` directly and control its lifecycle with `start()` and `stop()`:

```swift
import Connekt

var config = ConnektConfig()
config.appId = "product-b"
let client = ConnektClient(config: config)
let sub = client.channel("echo").onRequest { $0.payload }
client.start()
// ...
sub.cancel()
client.stop()
```

If you call `Connekt.start` on the singleton with a **different `appId`** than the one currently running, Connekt retires and stops the previous singleton client and creates a new one. Channel handles, listeners, and state/peer observers registered on the old group do **not** transfer — re-register them after switching `appId`. See [Multiple Hubs & App IDs](/control-api#separate-products).
