# Connekt Android SDK (`dev.mobra.connekt`)

Pure Kotlin Android SDK (zero NDK dependencies, `minSdk = 21`) with ADB USB reverse + optional LAN WebSocket hot-standby failover.

## Modules

- **`connekt-sdk`** (`dev.mobra.connekt:connekt-sdk`): Full Android communication SDK with automatic `ContentProvider` initialization over ADB and reliable USB ↔ LAN session failover.
- **`connekt-sdk-no-op`** (`dev.mobra.connekt:connekt-sdk-no-op`): Zero-overhead release stub mirroring 100% of the public API surface (1:1 parity verified by a shared compile-time contract suite) with zero `<uses-permission>`, zero `<provider>`, and zero runtime cost.

## Installation (Maven Central)

```kotlin
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:0.1.0")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:0.1.0")
}
```

## Quick Start

```kotlin
import dev.mobra.connekt.Connekt

// 1. Message (fire-and-forget or reliable send)
Connekt.channel("telemetry").post("""{"fps":60}""")

// 2. Request / Response
val response = Connekt.channel("echo").request("ping")

// 3. Binary Stream
val out = Connekt.channel("files").openStream(meta = mapOf("mime" to "image/png"))
try {
    file.inputStream().use { out.writeFrom(it) }
    out.close()
} catch (t: Throwable) {
    out.abort("File transfer failed")
    throw t
}
```

## Configuration & Reliable Failover

```kotlin
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.LanAutoSwitch

Connekt.init(context) {
    enableAdb = true
    enableLan = true
    lanAutoSwitch = LanAutoSwitch.HOT_STANDBY
    sessionResumeTimeoutMs = 10_000L  // Offline grace window for seamless USB <-> LAN resume (default 10s)
    replayMaxBytes = 4 * 1024 * 1024  // Bounded unacked replay buffer (default 4 MiB)
    ackStallTimeoutMs = 800L          // Half-open link ACK stall detection (default 800ms)
}
```

## Reliability, Integrity & Security Guarantees

- **Standby LAN Isolation**: While a higher-priority USB (`ADB`) session is active, standby LAN connections are accepted only when they match the active Hub's `hub_id` and resume the current reliable session (`resumed = true`). Unrelated or mismatched LAN Hubs are rejected and closed without interrupting USB traffic or in-flight RPCs.
- **`wss://` TLS Hostname Verification (API 21+)**: Secure WebSocket LAN connections enforce strict RFC 6125 Subject Alternative Name (SAN) certificate hostname verification down to Android API 21 (rejecting CN-only certificates).
- **Wire Limit Pre-Validation & Buffer Safety**:
  - Caller-supplied `ByteArray` buffers are defensively copied at SDK boundaries (`Payload`, `send`, `post`, `request`, `requestAsync`, `OutboundStream.write`/`tryWrite`), so mutating or reusing buffers after a call never corrupts queued or replayed frames.
  - Payloads larger than **16 MiB** or encoded JSON route headers larger than **65,535 bytes** fail synchronously with `ConnektException(ErrorCode.INVALID_REQUEST)` (or return `false` for `post`) without consuming sequence numbers, polluting replay buffers, or dropping active USB/LAN links.
- **Stream Integrity & Isolation**:
  - `OutboundStream.tryWrite` atomically reserves outbound bulk queue capacity for all chunks before enqueuing (all-or-nothing, up to 32 × 64 KiB = 2 MiB at default chunk size). Use suspending `write` / `writeFrom` for larger payloads.
  - Mid-stream disconnect, remote error, or local `InboundStream.cancel()` / `reject()` fails `readTo` / `chunks` with `ConnektException` (`ErrorCode.STREAM_CANCELLED` for local cancel/reject) — truncated transfers never return as a clean EOF, while normal 0-byte empty streams still complete cleanly.
  - Slow inbound stream buffers are bounded (128 chunks / 8 MiB max) and non-blocking on the dispatch loop: an overflowing stream is cancelled with `STREAM_CANCELLED` without blocking RPCs, events, or sibling streams. Out-of-order reliable receive buffering is bounded to **16 MiB**.
  - Closing a stalled WebSocket connection tears down the underlying socket immediately without blocking on write locks.
- **Clean Public API Surface**: Low-level wire/transport primitives (`Frame`, `FrameType`, `ProtocolConstants`, `FrameConnection`, `AdbTransportClient`, `LanWsTransportClient`, `DiscoveredHub`) are `internal`; consumer code builds against the stable `dev.mobra.connekt.*` public API mirrored 1:1 in `connekt-sdk-no-op`.

For the standalone multi-app Jetpack Compose demo (`appA` & `appB`), see [`examples/android-demo/`](../../examples/android-demo/).
