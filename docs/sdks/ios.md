# iOS & macOS SDK (SwiftPM)

Zero-dependency Swift SDK (`Connekt` & `ConnektNoOp`) with native `usbmuxd` USB, optional LAN Wi-Fi + Bonjour, and `PrivacyInfo.xcprivacy`.

- **iOS 15+**: Full USB (`usbmuxd`) and optional LAN Wi-Fi.
- **macOS 13+**: Compiles and runs LAN/unit tests (note: `usbmuxd` device listener is for tethered iOS devices; macOS currently reports `platform = "ios"` and `model = "macOS-SwiftTest"` in `HELLO`).

## Install

Add via Xcode (*File → Add Package Dependencies…*) or `Package.swift`:

```swift
dependencies: [
    .package(url: "https://github.com/K0ST/Connekt.git", from: "0.2.0")
],
targets: [
    .target(name: "MyApp", dependencies: [
        .product(name: "Connekt", package: "Connekt")
    ])
]
```

Use `ConnektNoOp` in your Release target — see [Production No-Op Builds](/guide/no-op).

## Connect & observe state

Call `Connekt.start()` once at startup. USB-only is the default (`enableLan = false`) so no Local Network prompt appears.

```swift
import Connekt

Connekt.start { config in
    config.appName = "My iOS App"
}

// Observe state & ready peers
let stateTask = Task {
    for await state in Connekt.stateStream { print("State:", state) }
}
let peersTask = Task {
    for await peers in Connekt.peersStream {
        let ready = peers.filter { $0.peerId != Connekt.peerId && !$0.transports.isEmpty }
        print("Ready:", ready.map(\.peerId))
    }
}

// Teardown
stateTask.cancel()
peersTask.cancel()
Connekt.stop()
```

Callback subscriptions (`Connekt.onStateChanged`, `Connekt.onPeersChanged`) are also available and return a cancellable `Subscription`.

## Local Network and Info.plist

Configure `Info.plist` based on whether you enable Wi-Fi:

| Mode | Config | Required `Info.plist` keys |
| :--- | :--- | :--- |
| **USB only (default)** | `Connekt.start()` (`enableLan = false`) | None. |
| **Manual LAN URL** | `enableLan = true`, `enableLanDiscovery = false`, `lanServerUrl = "ws://<ip>:9527/ws"` | `NSLocalNetworkUsageDescription` (+ `NSAllowsLocalNetworking = true` for plain `ws://`; never copy `NSAllowsArbitraryLoads`). |
| **Bonjour auto-discovery** | `enableLan = true` (`enableLanDiscovery = true` default) | `NSLocalNetworkUsageDescription` + `NSBonjourServices` (`_connekt._tcp`) (+ `NSAllowsLocalNetworking` for `ws://`). |

```xml
<key>NSLocalNetworkUsageDescription</key>
<string>Connect to the Connekt Hub on your local network for debugging and Wi-Fi handover.</string>
<key>NSBonjourServices</key>
<array><string>_connekt._tcp</string></array>
<key>NSAppTransportSecurity</key>
<dict><key>NSAllowsLocalNetworking</key><true/></dict>
```

Enable Wi-Fi handover in Swift (defaults — 10s grace, 4 MiB replay, 800ms stall — apply automatically):

```swift
Connekt.start { config in
    config.enableLan = true
    config.lanAutoSwitch = .hotStandby // or .onUsbDisconnect / .manualOnly
}
```

Test fresh installs for **Allow**, **Don't Allow** (USB still works), and re-enabling in **Settings → Privacy & Security → Local Network**.

## Messages

`send` / `post` target the PC; `sendTo` / `postTo` take a `peerId` or `[String]` first; `broadcast` sends to everyone else. (`sendTo([], ...)` returns without sending.)

```swift
let sync = Connekt.channel("sync")
let sub = sync.onMessage { msg in print("\(msg.src): \(msg.text)") }

try await sync.send("ready")
_ = Connekt.channel("telemetry").post("{\"fps\":60}")

let ids = Connekt.peers
    .filter { $0.peerId != Connekt.peerId && !$0.transports.isEmpty }
    .map(\.peerId)
if let first = ids.first { try await sync.sendTo(first, "refresh") }
try await sync.broadcast("reload")
```

## Requests (RPC)

Before sending `request("ping")` to the PC, click **Enable demo replies** at `http://127.0.0.1:9527/` (or register `echo` in your PC SDK) to avoid `NO_HANDLER`.

```swift
let reqSub = Connekt.channel("device_info").onRequest { _ in Payload.of("{\"ok\":true}") }

let reply = try await Connekt.channel("echo").request("ping", timeoutMs: 5_000)
let info = try await Connekt.channel("device_info").requestTo(peerId)
```

## File streams

Match channel names on sender and receiver (the Web Debugger uses `"file_drop"` when **Apps → File Drop** is open).

```swift
let out = try await Connekt.channel("files").openStream(
    to: Target.pc,
    meta: ["filename": fileURL.lastPathComponent, "mime": "text/plain"]
)
do {
    try await out.writeFrom(fileURL: fileURL)
    out.close() // rejects new writes and sends EOF after accepted writes drain
} catch {
    out.abort(reason: "upload failed")
    throw error
}

let streamSub = Connekt.channel("files").onStream { stream in
    if stream.meta["mime"] == "video/mp4" { stream.reject(reason: "blocked"); return }
    try? await stream.readTo(fileURL: destURL)
}
```

- `readTo(fileURL:)` writes to a temp file and replaces the target only on clean EOF.
- `tryWrite` returns `false` without sending if busy or full; use `writeFrom(fileURL:)` for large files.
- Inbound queues are capped at `8 MiB` / `256` chunks (`STREAM_CANCELLED` on overflow or cancel).

## Multiple Hubs & switching `appId`

Create separate `ConnektClient(config:)` instances for parallel Hubs:

```swift
var config = ConnektConfig()
config.appId = "product-b"
let client = ConnektClient(config: config)
client.start()
// ... client.stop()
```

Calling `Connekt.start` on the singleton with a **different `appId`** stops and retires the previous singleton client — re-register all channel handlers and observers afterward.
