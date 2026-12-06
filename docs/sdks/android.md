# Android SDK (Kotlin)

Pure Kotlin Android SDK (`dev.mobra.connekt:connekt-sdk`) with zero NDK dependencies, automatic `ADB reverse` initialization via `ContentProvider`, and optional LAN WebSocket hot-standby failover.

## Use the current source

The routing methods below are available in this checkout. The `v0.1.0` release predates these changes. To follow along, use the [Android demo](https://github.com/K0ST/Connekt/blob/main/examples/android-demo/settings.gradle.kts) or include the SDK in your own build.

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

## Lifecycle & Configuration

The debug SDK starts automatically over ADB on port 19527. To customize the app name or enable Wi-Fi, call `Connekt.init(context)` in `Application.onCreate()` before registering listeners. If you use an `appId`, set the same value on the Hub.

```kotlin
import android.app.Application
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

## Send messages and requests

`send`, `post`, and `request` address the computer. For another destination, put the peer ID or list first in `sendTo` or `postTo`. Use `broadcast` when everyone should receive the message. A dynamic destination can still be `Target.ALL`.

All message and request methods accept `String`, `ByteArray`, or `Payload`. Call suspending methods from a coroutine. A successful `post` or `postTo` means the message entered the local queue. A full queue or offline connection returns `false`.

```kotlin
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.Payload

val chat = Connekt.channel("chat")
val subscription = chat.onMessage { msg ->
    println("From ${msg.src}: ${msg.text}")
}

suspend fun sendExamples() {
    chat.send("hello computer")
    chat.post("sampling started")
    val ids = Connekt.peers.value
        .filter { it.peerId != Connekt.peerId && it.transports.isNotEmpty() }
        .map { it.peerId }
    if (ids.isNotEmpty()) {
        chat.sendTo(ids.first(), "hello phone")
        chat.postTo(ids.first(), byteArrayOf(1, 2))
        chat.sendTo(ids.take(2), Payload.of("hello group"))
    }
    chat.broadcast("hello everyone")
}
```

Cancel the subscription with `subscription.cancel()` when the listener is no longer needed. To request a reply, choose one peer or the computer. Omitting the payload sends an empty request. The configured timeout applies unless you pass `timeoutMs`.

```kotlin
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.Payload

val echo = Connekt.channel("echo")
val handler = echo.onRequest { req -> Payload.of(req.text) }

suspend fun ping(peerId: String) {
    val computer = echo.request("ping")
    val phone = echo.requestTo(peerId, "ping", timeoutMs = 3_000)
    val info = Connekt.channel("device_info").requestTo(peerId)
    println(listOf(computer.text, phone.text, info.text))
}

fun pingWithCallbacks(peerId: String) {
    val success: (Payload) -> Unit = { println(it.text) }
    val failure: (Throwable) -> Unit = { println(it.message) }
    echo.requestAsync("ping", onSuccess = success, onError = failure)
    echo.requestToAsync(peerId, "ping", onSuccess = success, onError = failure)
}
```

## Transfer files

`openStream(to, meta)` still accepts a peer ID, a collection of IDs, or `Target.ALL`. Omitting `to` sends to the computer. Read an incoming stream once, using either `readTo` or `chunks.collect`. A second reader gets `INVALID_REQUEST`.

```kotlin
import dev.mobra.connekt.Connekt
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

suspend fun upload(peerId: String, file: File) = withContext(Dispatchers.IO) {
    val out = Connekt.channel("files").openStream(peerId, mapOf("size" to file.length().toString()))
    try {
        file.inputStream().use { out.writeFrom(it) }
        out.close()
    } catch (error: Throwable) {
        out.abort("File transfer failed")
        throw error
    }
}

fun receiveFiles(directory: File) = Connekt.channel("files").onStream { stream ->
    if (stream.meta["mime"] == "video/mp4") {
        stream.reject("Video files are disabled")
        return@onStream
    }
    val file = File.createTempFile("received-", ".bin", directory)
    try {
        file.outputStream().use { stream.readTo(it) }
    } catch (error: Throwable) {
        file.delete()
        throw error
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
