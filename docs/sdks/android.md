# Android SDK (Kotlin)

Pure Kotlin Android SDK (`dev.mobra.connekt:connekt-sdk`) with zero NDK dependencies, automatic `adb reverse` startup via `ContentProvider`, and optional LAN WebSocket hot-standby failover.

## Requirements & local installation

- **App runtime**: `minSdk = 21` (Android 5.0+), USB debugging enabled on the device, and the debug app running in the **foreground** (Android may freeze background processes even while they stay in memory).
- **Building the SDK from source**: **JDK 17** and Android **`compileSdk = 35`**.

::: info Version notice
The routing methods below (`sendTo`, `postTo`, `requestTo`, `broadcast`, `appId`) come from the current **`main` source checkout**. Published `v0.1.0` packages predate them.
:::

Add `includeBuild` to your app's `settings.gradle.kts` (adjust the relative path to `clients/android`), or start from [examples/android-demo](https://github.com/K0ST/Connekt/blob/main/examples/android-demo/settings.gradle.kts):

```kotlin
includeBuild("../Connekt/clients/android") {
    dependencySubstitution {
        substitute(module("dev.mobra.connekt:connekt-sdk")).using(project(":connekt-sdk"))
        substitute(module("dev.mobra.connekt:connekt-sdk-no-op")).using(project(":connekt-sdk-no-op"))
    }
}
```

In `app/build.gradle.kts`, link the full SDK in debug builds and the no-op stub in release builds (see [Production No-Op Builds](/guide/no-op)):

```kotlin
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:local")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:local")
}
```

## Connect & observe state

The debug SDK starts automatically over ADB reverse (default port `19527`) with **USB only** (`enableLan = false`).

Observe `Connekt.state` and `Connekt.peers` (`StateFlow`s) in Compose or ViewModels so your UI knows when the phone is connected and which peers currently have active links (`transports.isNotEmpty()`):

```kotlin
import dev.mobra.connekt.Connekt

val state by Connekt.state.collectAsState()
val peers by Connekt.peers.collectAsState()
val readyPeers = peers.filter { it.peerId != Connekt.peerId && it.transports.isNotEmpty() }
```

To customize the display name, set an `appId`, or opt into LAN Wi-Fi failover on a trusted network, call `Connekt.init(this)` in `Application.onCreate()` before registering listeners:

```kotlin
import android.app.Application
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.LanAutoSwitch

class MyApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Connekt.init(this) {
            appName = "My Android App"
            enableLan = true // default is false (USB only)
            lanAutoSwitch = LanAutoSwitch.HOT_STANDBY
        }
    }
}
```

You can also connect to a specific LAN WebSocket URL at runtime (for example, after scanning a QR code):

```kotlin
Connekt.transports.connectLan("ws://192.168.1.10:9527/ws")
```

### Multiple Hubs & `appId`

Calling `Connekt.init` explicitly replaces the auto-initialized singleton. After an explicit `Connekt.init`, calling `Connekt.init` again with a **different `appId`** throws `IllegalStateException`. To connect to another product Hub simultaneously or switch groups, create an independent `ConnektClient` and manage its lifecycle directly:

```kotlin
import dev.mobra.connekt.ConnektClient
import dev.mobra.connekt.ConnektConfig

val otherClient = ConnektClient.create(
    context = applicationContext,
    config = ConnektConfig(appId = "product-b"),
)
otherClient.start()
// ... use otherClient.channel("echo") ...
otherClient.stop()
```

See [Multiple Hubs & App IDs](/control-api#separate-products) for the full cross-platform walkthrough.

## Send messages

`send` and `post` target the computer. Put the recipient `peerId` or list first in `sendTo` or `postTo`, and use `broadcast` for everyone. Every method accepts `String`, `ByteArray`, or `Payload`. Always deduplicate, filter out `Connekt.peerId`, and skip calling `sendTo(ids, ...)` when the list is empty (an empty list throws `INVALID_REQUEST`).

```kotlin
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.Payload

val chat = Connekt.channel("chat")
val subscription = chat.onMessage { msg ->
    println("From ${msg.src}: ${msg.text}")
}

suspend fun sendExamples() {
    chat.send("hello computer")
    val queued = chat.post("sampling started") // local enqueue only; not delivery confirmation

    val ids = Connekt.peers.value
        .filter { it.peerId != Connekt.peerId && it.transports.isNotEmpty() }
        .map { it.peerId }
        .distinct()

    if (ids.isNotEmpty()) {
        chat.sendTo(ids.first(), "hello peer")
        chat.postTo(ids.first(), byteArrayOf(1, 2))
        chat.sendTo(ids.take(2), Payload.of("hello group"))
    }
    chat.broadcast("hello everyone")
}
```

Cancel listeners with `subscription.cancel()` when they are no longer needed.

## Requests (RPC)

Before sending a request from Android to the PC (`echo.request("ping")`), make sure the computer has a handler for `echo`:

1. Start the Hub (`make server`), open the Web Debugger at `http://127.0.0.1:9527/`, and click **Enable demo replies** (off by default), **or** register an `echo` handler in your Node.js, Python, or Rust PC client.
2. Note that `http://127.0.0.1:9527/m` is another **peer** (it echoes requests sent to its own `peer_id` via `requestTo`), not the PC Hub itself.
3. If the PC has no `echo` handler registered, `request("ping")` fails with `ConnektException(ErrorCode.NO_HANDLER)`.

```kotlin
import dev.mobra.connekt.Connekt
import dev.mobra.connekt.Payload

val echo = Connekt.channel("echo")
val handler = echo.onRequest { req -> Payload.of(req.text) }

suspend fun ping(peerId: String) {
    // Expects "ping" when PC demo replies or an echo handler is active.
    val computer = echo.request("ping")
    val otherPeer = echo.requestTo(peerId, "ping", timeoutMs = 3_000)
    val info = Connekt.channel("device_info").requestTo(peerId) // empty request payload
    println(listOf(computer.text, otherPeer.text, info.text))
}

fun pingWithCallbacks(peerId: String) {
    val success: (Payload) -> Unit = { println(it.text) }
    val failure: (Throwable) -> Unit = { println(it.message) }
    echo.requestAsync("ping", onSuccess = success, onError = failure)
    echo.requestToAsync(peerId, "ping", onSuccess = success, onError = failure)
}
```

## Method behavior by connection state

`post` returning `true` only means the local SDK accepted the frame into its queue — never treat it as proof the other side received it. During a short disconnect on a reliable session (inside `sessionResumeTimeoutMs`, default `10s`), the session remains active so `post` can still return `true`.

| Method | Connected & queue ready | Queue full / busy | Short disconnect (in reliable grace window) | Uninitialized or session expired | Invalid argument / oversize (>16 MiB payload, >65,535 B header, empty list) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `post` / `postTo` | Returns `true` | Returns `false` | Can still return `true` (buffered for replay) | Returns `false` | Returns `false` |
| `send` / `sendTo` / `broadcast` | Suspends until enqueued | Suspends until space or throws | Can enqueue into replay buffer while grace active | Throws `PEER_OFFLINE` | Throws `INVALID_REQUEST` synchronously |
| `request` / `requestTo` | Suspends until reply | Suspends / subject to `timeoutMs` | Queues if grace active; still fails with `TIMEOUT` at `timeoutMs` | Throws `PEER_OFFLINE` | Throws `INVALID_REQUEST` synchronously |
| `requestAsync` / `requestToAsync` | Calls `onSuccess` | Subject to `timeoutMs` → `onError` | Queues if grace active; `onError(TIMEOUT)` at `timeoutMs` | Calls `onError(PEER_OFFLINE)` | Calls `onError(INVALID_REQUEST)` |
| `openStream` | Returns `OutboundStream` | Suspends / throws if stream limit hit | Can open during grace if buffer allows | Throws `PEER_OFFLINE` | Throws `INVALID_REQUEST` synchronously |

## Transfer files (binary streams)

`openStream(to, meta)` accepts a single `peerId`, a collection of IDs, or `Target.ALL` (omitting `to` sends to the computer).

`"files"` in the example below is a custom channel name — register a matching `"files"` stream handler on the receiving side (for the built-in PC Web Debugger, open the **Apps → File Drop** scene and use channel `"file_drop"`). Calling `out.close()` rejects new writes and sends EOF after previously accepted writes drain; it does **not** confirm the receiver saved the file. Have the receiver reply with a receipt on a separate channel after flushing and verifying the file.

```kotlin
import dev.mobra.connekt.Connekt
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

suspend fun uploadSample(cacheDir: File) = withContext(Dispatchers.IO) {
    val file = File(cacheDir, "sample.txt").apply { writeText("hello from Android") }
    val out = Connekt.channel("files").openStream(
        meta = mapOf("name" to file.name, "size" to file.length().toString()),
    )
    try {
        file.inputStream().use { out.writeFrom(it) }
        out.close() // only after all writes finish without error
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

Read an incoming stream once using either `readTo` or `chunks.collect`; a second reader receives `INVALID_REQUEST`.

### Stream & transport guarantees

- **Atomic `tryWrite` & buffer copies**: `OutboundStream.tryWrite(...)` reserves all chunks atomically and returns `false` with zero bytes enqueued when the bulk queue is full or a single write exceeds `32 × 64 KiB = 2 MiB` (use suspending `write` / `writeFrom` for larger files). Mutable `ByteArray` arguments are copied at the SDK boundary.
- **Disconnect & cancellation safety**: Disconnects, remote aborts, and local `cancel()` / `reject()` calls fail `readTo(...)` and `stream.chunks` with `ConnektException` even if the receive buffer is full (never silently returning truncated data as EOF). Slow inbound streams are bounded (`8 MiB` / `128` chunks) and fail with `STREAM_CANCELLED` without blocking RPCs or sibling streams.
- **TLS & standby Hub protection**: `wss://` LAN/Relay connections enforce RFC 6125 SAN hostname verification down to API 21. While an active USB link is healthy, a standby LAN connection receiving a non-resumed `HELLO_ACK` or mismatched `hub_id` from a different Hub is rejected without displacing USB.

## Advanced: custom transports

To supply your own reliable, ordered byte stream, implement `StreamTransportClient`. Closing the stream must unblock reads and writes promptly, including on handshake timeout. Registration replaces any transport of the same `kind`; registering a raw `TransportClient` that does not implement `StreamTransportClient` throws `IllegalArgumentException`.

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
