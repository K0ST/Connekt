# iOS & macOS SDK (SwiftPM)

Zero-dependency Swift SDK (`Connekt` & `ConnektNoOp`) supporting **iOS 15+** and **macOS 13+** over native `usbmuxd` USB and optional LAN WebSocket + Bonjour discovery. Ships with Apple's required `PrivacyInfo.xcprivacy`.

## Installation

Add Connekt via Swift Package Manager in Xcode (*File → Add Package Dependencies…*) or in `Package.swift`:

```swift
dependencies: [
    .package(url: "https://github.com/K0ST/Connekt.git", from: "0.1.0")
]
```

Products exported:
- **`Connekt`** — Full runtime SDK (Debug / internal builds)
- **`ConnektNoOp`** — Zero-overhead stub (Release builds)

## Lifecycle & LAN Failover

```swift
import Connekt

// Listeners can be registered safely BEFORE calling start()
let msgSub = Connekt.channel("commands").onMessage { msg in
    print("From \(msg.src): \(msg.text)")
}

// USB-only by default (never triggers iOS Local Network permission prompt)
Connekt.start()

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

```swift
// 1. Fire-and-forget Message (defaults to Target.pc)
Connekt.channel("telemetry").post("{\"fps\":60}")

// Multicast to specific peers or broadcast to all ("*")
try await Connekt.channel("sync").send("reload", to: Target.all)

// 2. Request / Response (bidirectional)
let reply = try await Connekt.channel("echo").request("ping", timeoutMs: 5_000)
print(reply.text)

// Handle incoming requests from PC or other peers
let reqSub = Connekt.channel("device_info").onRequest { req in
    return Payload.of("{\"ok\":true}")
}

// 3. 0-RTT Binary Streams
let out = try await Connekt.channel("files").openStream(
    to: Target.pc,
    meta: ["filename": "capture.png", "mime": "image/png"]
)
try await out.writeFrom(fileURL: fileURL)
out.close()

// Receive inbound stream with optional early reject
let streamSub = Connekt.channel("files").onStream { stream in
    if stream.meta["mime"] == "video/mp4" {
        stream.reject("unsupported")
        return
    }
    for try await chunk in stream.chunks {
        handleBytes(chunk.bytes)
    }
}
```

### Reliability, Integrity & Backpressure Guarantees

- **Atomic `tryWrite`**: `OutboundStream.tryWrite(_:)` reserves all chunks atomically (all-or-nothing) and never writes partial data. If the bulk queue is full or a single write exceeds the default bulk queue capacity (`32 × 64 KiB = 2 MiB`), `tryWrite` returns `false` with zero chunks enqueued — use `try await write(_:)` or `writeFrom(fileURL:)` for arbitrarily large payloads.
- **Pre-queue payload & header validation**: Messages exceeding `16 MiB` payload or `65_535`-byte JSON header fail immediately with `ConnektError(.invalidRequest)` before entering the replay buffer, leaving active USB/LAN connections intact.
- **Bounded inbound streams & explicit cancellation**: `InboundStream` enforces a bounded receive queue (`8 MiB` / `256` chunks) that fails slow consumers explicitly with `ConnektError(.streamCancelled)` and notifies upstream. Calling `stream.cancel()` or `stream.reject()` fails active `readTo(fileURL:)` / `stream.chunks` consumers with `.streamCancelled` rather than returning truncated bytes as success (normal 0-byte clean EOF still returns `0`).
- **Standby Hub isolation**: While an active USB (`usbmux`) link is healthy, a standby LAN connection receiving a non-resumed `HELLO_ACK` or mismatched `hub_id` from a different Hub is rejected without displacing USB.

## Multi-Instance Mode

If you need isolated sessions instead of the `Connekt` singleton, instantiate `ConnektClient(config:)` directly. Call `Connekt.stop()` (or `client.stop()`) to cleanly tear down connections.
