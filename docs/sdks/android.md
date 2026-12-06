# Android SDK (Kotlin)

Pure Kotlin Android SDK (`dev.mobra.connekt:connekt-sdk`) with zero NDK dependencies, automatic `ADB reverse` initialization via `ContentProvider`, and optional LAN WebSocket hot-standby failover.

## Installation (Maven Central)

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:0.1.0")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:0.1.0")
}
```

## Lifecycle & Configuration

`ConnektInitProvider` automatically initializes `Connekt` over ADB (`tcp:19527`) at app startup with zero boilerplate. To customize app name or enable Wi-Fi hot-standby failover, call `Connekt.init(context)` in `Application.onCreate()`:

```kotlin
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.LanAutoSwitch

class MyApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Connekt.init(this) {
            appName = "My Android App"
            enableAdb = true
            enableLan = true
            lanAutoSwitch = LanAutoSwitch.HOT_STANDBY
            sessionResumeTimeoutMs = 10_000L
            replayMaxBytes = 4 * 1024 * 1024
            ackStallTimeoutMs = 800L
        }
    }
}
```

You can also attach a LAN WebSocket endpoint dynamically (for example, after scanning the Hub's QR code):

```kotlin
Connekt.transports.connectLan("ws://192.168.1.10:9527/ws")
```

### Custom transports

Implement `StreamTransportClient` for a reliable, ordered byte stream. The SDK calls `connect()` on each attempt and handles the handshake and message format. Closing the stream must unblock reads and writes promptly, including when the handshake times out.

```kotlin
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.protocol.TransportKind
import dev.mobra.connekt.transport.StreamConnection
import dev.mobra.connekt.transport.StreamTransportClient
import java.net.Socket

Connekt.transports.register(object : StreamTransportClient {
    override val kind = TransportKind.RELAY

    override suspend fun connect(): StreamConnection {
        val socket = Socket("127.0.0.1", 19527)
        return object : StreamConnection {
            override val input = socket.getInputStream()
            override val output = socket.getOutputStream()
            override fun close() = socket.close()
        }
    }
})
```

Registration replaces the link of the same kind. Implementing only `TransportClient` throws `IllegalArgumentException` and leaves the current link in place.

## Messaging, RPC & Binary Streams

```kotlin
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.Payload
import dev.mobra.connekt.Target

// 1. Messages (non-blocking post or suspending send)
Connekt.channel("telemetry").post("""{"fps":60}""")
Connekt.channel("sync").send("reload", to = Target.ALL)

val msgSub = Connekt.channel("commands").onMessage { msg ->
    println("From ${msg.src}: ${msg.text}")
}

// 2. Request / Response
val reply = Connekt.channel("echo").request("ping", timeoutMs = 5_000)

val reqSub = Connekt.channel("device_info").onRequest { req ->
    Payload.of("""{"model":"${android.os.Build.MODEL}"}""")
}

// 3. 0-RTT Binary Streams
val out = Connekt.channel("files").openStream(meta = mapOf("mime" to "image/png"))
try {
    file.inputStream().use { out.writeFrom(it) }
    out.close()
} catch (t: Throwable) {
    out.abort("File transfer failed")
    throw t
}

val streamSub = Connekt.channel("files").onStream { stream ->
    if (stream.meta["mime"] == "video/mp4") {
        stream.reject("video rejected")
        return@onStream
    }
    stream.chunks.collect { chunk ->
        handleBytes(chunk.bytes)
    }
}
```

### Reliability, Integrity & Security Guarantees

- **Atomic `tryWrite` & defensive buffer copies**: `OutboundStream.tryWrite(...)` reserves all chunks atomically (all-or-nothing) and returns `false` with zero bytes enqueued when the bulk queue is full or a single write exceeds `32 × 64 KiB = 2 MiB` (use suspending `write(...)` or `writeFrom(...)` for arbitrarily large payloads). Caller-provided mutable `ByteArray`s are copied at the SDK boundary so reusing buffers never corrupts queued or replayed frames.
- **Pre-queue payload & header validation**: Payloads exceeding `16 MiB` or JSON headers exceeding `65_535` bytes throw `ConnektException(ErrorCode.INVALID_REQUEST)` synchronously before queueing/replay, keeping USB and LAN links intact.
- **Disconnect, cancellation & slow-stream isolation**: Disconnects, remote aborts, and local `cancel()` / `reject()` calls always fail `readTo(...)` and `stream.chunks` with `ConnektException` even when the receive buffer is full (never silently returning truncated bytes as EOF; normal 0-byte clean EOF still returns `0`). A single slow/full inbound stream fails with `STREAM_CANCELLED` without blocking RPCs, events, or sibling streams on the session, and `WebSocketFrameConnection.close()` tears down stalled sockets immediately.
- **TLS & standby Hub protection**: `wss://` LAN/Relay connections enforce TLS certificate hostname verification (Android API 21+ compatible). While an active ADB USB link is healthy, a standby LAN connection receiving a non-resumed `HELLO_ACK` or mismatched `hub_id` from a different Hub is rejected without displacing USB.
- **Public surface & No-Op parity**: Low-level wire/transport implementation types (`Frame`, `FrameType`, `ProtocolConstants`, `FrameConnection`, `AdbTransportClient`, `LanWsTransportClient`, `DiscoveredHub`) are `internal` to `connekt-sdk` so the public API stays 1:1 matched with `connekt-sdk-no-op`. Use `Connekt.transports.connectLan(...)` / `disconnectLan()` for runtime transport management.

## Observing Connection State & Peers

`Connekt.state` and `Connekt.peers` are Kotlin `StateFlow`s ready to bind straight into Jetpack Compose or ViewModels:

```kotlin
val state by Connekt.state.collectAsState()
val peers by Connekt.peers.collectAsState()
```
