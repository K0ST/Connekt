# Connekt Android SDK (`dev.mobra.connekt`)

Pure Kotlin Android SDK (zero NDK dependencies, `minSdk = 21`) with ADB USB reverse + optional LAN WebSocket hot-standby failover.

## Modules

- **`connekt-sdk`** (`dev.mobra.connekt:connekt-sdk`): Full Android communication SDK with automatic `ContentProvider` initialization over ADB and reliable USB ↔ LAN session failover.
- **`connekt-sdk-no-op`** (`dev.mobra.connekt:connekt-sdk-no-op`) exposes the same public calls in release builds without adding permissions, a provider, or a network connection. `post` and `postTo` return `false`. Sends and broadcasts do nothing. Requests and opening streams fail with `PEER_OFFLINE`.

## Use the current source

The routing methods below are available in this checkout. The `v0.1.0` release predates these changes. To follow along, use the [Android demo](../../examples/android-demo/settings.gradle.kts) or include the SDK in your own build.

Add the following to your app's `settings.gradle.kts`. Adjust the relative path to point to the repository's `clients/android` directory.

```kotlin
includeBuild("../Connekt/clients/android") {
    dependencySubstitution {
        substitute(module("dev.mobra.connekt:connekt-sdk")).using(project(":connekt-sdk"))
        substitute(module("dev.mobra.connekt:connekt-sdk-no-op")).using(project(":connekt-sdk-no-op"))
    }
}
```

In `app/build.gradle.kts`, select the full SDK for debug builds and the no-op SDK for release builds. The substitution above resolves both `local` dependencies from source.

```kotlin
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:local")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:local")
}
```

## Quick Start

Start the [Hub](../../README.md) on your computer and connect an Android device with USB debugging enabled. Debug builds start the SDK automatically. If you set an `appId`, use the same value on both ends.

```kotlin
import dev.mobra.connekt.Connekt
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File

// Returns false if the message could not be queued.
fun reportFps(fps: Int) = Connekt.channel("telemetry").post("""{"fps":$fps}""")

// Call from a coroutine with a matching PC request handler.
suspend fun ping() = Connekt.channel("echo").request("ping").text

// File reads can block. Keep them off the main thread.
suspend fun upload(file: File) = withContext(Dispatchers.IO) {
    val out = Connekt.channel("files").openStream(meta = mapOf("mime" to "image/png"))
    try {
        file.inputStream().use { out.writeFrom(it) }
        out.close()
    } catch (t: Throwable) {
        out.abort("File transfer failed")
        throw t
    }
}
```

Only call `out.close()` after a successful upload. Wrapping the outbound stream itself in `use` would signal success even if a file read failed.

## Choose the destination

Each channel accepts a `String`, `ByteArray`, or `Payload`. Methods ending in `To` take the destination first. Calls without a destination go to the computer.

| Destination | Wait for a write | Queue immediately | Wait for a reply |
| --- | --- | --- | --- |
| Computer | `send(data)` | `post(data)` | `request(data)` |
| One peer | `sendTo(id, data)` | `postTo(id, data)` | `requestTo(id, data)` |
| Selected peers | `sendTo(ids, data)` | `postTo(ids, data)` | — |
| Everyone | `broadcast(data)` | `postTo(Target.ALL, data)` | — |

A request can omit its payload and use the configured timeout, as in `request()` or `requestTo(id)`. For callbacks use `requestAsync` for the computer and `requestToAsync` for one peer. You can still pass `Target.ALL` to `sendTo` when the target comes from a user selection. File transfers keep `openStream(to, meta)`.

See the [Android guide](../../docs/sdks/android.md) for peer selection, callbacks, and stream examples.

## Configuration & Reliable Failover

For a custom setup, call `Connekt.init` in `Application.onCreate` before registering listeners. Set `lanAutoSwitch = LanAutoSwitch.OFF` to disable automatic Wi-Fi connections. Explicit URLs still work.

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
  - Read an incoming stream once with `readTo(output)` or `chunks.collect { ... }`. A second reader gets `INVALID_REQUEST` and cannot consume data from the first.
  - Concurrent `write` and `writeFrom` calls on one stream keep their file chunks together. `close()` stops new writes immediately and sends EOF after accepted writes finish. `tryWrite` returns `false` while another write is active.
  - `OutboundStream.tryWrite` atomically reserves outbound bulk queue capacity for all chunks before enqueuing (all-or-nothing, up to 32 × 64 KiB = 2 MiB at default chunk size). Use suspending `write` / `writeFrom` for larger payloads.
  - Mid-stream disconnect, remote error, or local `InboundStream.cancel()` / `reject()` fails `readTo` / `chunks` with `ConnektException` (`ErrorCode.STREAM_CANCELLED` for local cancel/reject) — truncated transfers never return as a clean EOF, while normal 0-byte empty streams still complete cleanly.
  - Slow inbound stream buffers are bounded (128 chunks / 8 MiB max) and non-blocking on the dispatch loop: an overflowing stream is cancelled with `STREAM_CANCELLED` without blocking RPCs, events, or sibling streams. Out-of-order reliable receive buffering is bounded to **16 MiB**.
  - Closing a stalled WebSocket connection tears down the underlying socket immediately without blocking on write locks.
- **Clean Public API Surface**: Low-level wire/transport primitives (`Frame`, `FrameType`, `ProtocolConstants`, `FrameConnection`, `AdbTransportClient`, `LanWsTransportClient`, `DiscoveredHub`) are `internal`; consumer code builds against the stable `dev.mobra.connekt.*` public API mirrored 1:1 in `connekt-sdk-no-op`.

For the standalone multi-app Jetpack Compose demo (`appA` & `appB`), see [`examples/android-demo/`](../../examples/android-demo/).
