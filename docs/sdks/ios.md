# iOS & macOS SDK (SwiftPM)

Zero-dependency Swift SDK (`Connekt` & `ConnektNoOp`) supporting **iOS 15+** and **macOS 13+** over native `usbmuxd` USB and optional LAN WebSocket + Bonjour discovery. Ships with Apple's required `PrivacyInfo.xcprivacy`.

## Installation

These examples use the current checkout. The `v0.1.0` tag predates `sendTo`, `postTo`, `requestTo`, and `broadcast`. In Xcode, choose *File → Add Package Dependencies… → Add Local…* and select the repository root.

For SwiftPM, place the checkout next to your package and adjust the path and target name in `Package.swift`.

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

Products exported:
- **`Connekt`** — Full runtime SDK (Debug / internal builds)
- **`ConnektNoOp`** — Stub for targets that should never connect. Import `ConnektNoOp` in targets that link only this product.

## Lifecycle & LAN Failover

```swift
import Foundation
import Connekt

// Listeners can be registered safely BEFORE calling start()
let msgSub = Connekt.channel("commands").onMessage { msg in
    print("From \(msg.src): \(msg.text)")
}

// USB-only by default (never triggers iOS Local Network permission prompt)
// Connekt.start()

// Or opt into LAN Wi-Fi hot-standby failover with explicit session tuning:
Connekt.start { config in
    config.appName = "My iOS App"
    config.enableLan = true
    config.lanAutoSwitch = .hotStandby
    config.sessionResumeTimeoutMs = 10_000
    config.replayMaxBytes = 4 * 1024 * 1024
    config.ackStallTimeoutMs = 800
}
```

With USB enabled, `.onUsbDisconnect` waits for an established USB connection to drop before dialing Wi-Fi, even when `lanServerUrl` is set. Automatic Wi-Fi reconnects stop when USB returns. For an explicit connection, call `Connekt.transports.connectLan(_:)`. If you disconnect the only active link, pending requests and streams can resume within `sessionResumeTimeoutMs` and fail when that window expires.

## Messaging, RPC & Binary Streams

Once connected, use `send`, `post`, and `request` for the computer. For another destination, pass its ID first to `sendTo`, `postTo`, or `requestTo`. Each accepts a `String`, `Data`, or `Payload`. A request takes exactly one destination. It sends an empty payload when omitted and uses `config.defaultRequestTimeoutMs` (5 seconds by default) unless you supply `timeoutMs`.

```swift
import Foundation
import Connekt

// Send to the computer. A post returns false if it cannot be queued.
let sync = Connekt.channel("sync")
try await sync.send("ready")
let queued = Connekt.channel("telemetry").post("{\"fps\":60}")
let reply = try await Connekt.channel("echo").request("ping", timeoutMs: 5_000)
print(reply.text)

// Choose other connected peers, excluding this app and peers that are reconnecting.
let ids = Connekt.peers.filter {
    $0.peerId != Connekt.peerId && !$0.transports.isEmpty
}.map { $0.peerId }
if let peerId = ids.first {
    try await sync.sendTo(peerId, "refresh")
    sync.postTo(peerId, Data([1, 2]))
    let info = try await Connekt.channel("device_info").requestTo(peerId)
    print(info.text)
}
if ids.count >= 2 {
    try await sync.sendTo([ids[0], ids[1]], Payload.of("reload"))
}

// Broadcast explicitly. A dynamic destination can also be Target.all.
try await sync.broadcast("reload")

// Handle incoming requests from PC or other peers
let reqSub = Connekt.channel("device_info").onRequest { req in
    return Payload.of("{\"ok\":true}")
}

// Stream a file to the computer
let out = try await Connekt.channel("files").openStream(
    to: Target.pc,
    meta: ["filename": "capture.png", "mime": "image/png"]
)
let fileURL = URL(fileURLWithPath: "capture.png")
try await out.writeFrom(fileURL: fileURL)
out.close()

// Receive inbound stream with optional early reject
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

### Reliability, Integrity & Backpressure Guarantees

- Writes on one stream run in order. `close()` waits for accepted writes. `tryWrite` returns `false` without sending any chunks if another write is active or the data does not fit in the queue. For large files, use `try await out.writeFrom(fileURL: fileURL)`.
- `readTo(fileURL:)` needs a writable destination directory. It writes a temporary file there and replaces the destination only after the transfer succeeds.
- **Pre-queue payload & header validation**: Messages exceeding `16 MiB` payload or `65_535`-byte JSON header fail immediately with `ConnektError(.invalidRequest)` before entering the replay buffer, leaving active USB/LAN connections intact.
- **Bounded inbound streams & explicit cancellation**: `InboundStream` enforces a bounded receive queue (`8 MiB` / `256` chunks) that fails slow consumers explicitly with `ConnektError(.streamCancelled)` and notifies upstream. Calling `stream.cancel()` or `stream.reject()` fails active `readTo(fileURL:)` / `stream.chunks` consumers with `.streamCancelled` rather than returning truncated bytes as success (normal 0-byte clean EOF still returns `0`).
- **Standby Hub isolation**: While an active USB (`usbmux`) link is healthy, a standby LAN connection receiving a non-resumed `HELLO_ACK` or mismatched `hub_id` from a different Hub is rejected without displacing USB.

## Multi-Instance Mode

If you need isolated sessions instead of the `Connekt` singleton, instantiate `ConnektClient(config:)` directly. Call `Connekt.stop()` (or `client.stop()`) to cleanly tear down connections.
