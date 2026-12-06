# Android SDK (Kotlin)

Pure Kotlin SDK (`minSdk = 21`, zero NDK). Auto-starts over USB (`adb reverse`), with optional LAN Wi-Fi handover.

## Install

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:0.2.0")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:0.2.0")
}
```

- **App requirements**: Android 5.0+ (`minSdk 21`), USB debugging on, debug app in foreground.
- **Building from source**: JDK 17, `compileSdk 35` (see `examples/android-demo/settings.gradle.kts`).

## Connect & observe state

Debug builds auto-start over USB (`adb reverse` port `19527`, `enableLan = false`). Bind `Connekt.state` and `Connekt.peers` (`StateFlow`) directly in Compose or ViewModels:

```kotlin
val state by Connekt.state.collectAsState()
val readyPeers = Connekt.peers.collectAsState().value
    .filter { it.peerId != Connekt.peerId && it.transports.isNotEmpty() }
```

Call `Connekt.init(this)` in `Application.onCreate()` only when you want custom options (such as enabling Wi-Fi handover or setting an `appId`):

```kotlin
class MyApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Connekt.init(this) {
            appName = "My App"
            enableLan = true // default: false (USB only)
            lanAutoSwitch = LanAutoSwitch.HOT_STANDBY
        }
    }
}
```

Connect to a specific LAN URL at runtime (e.g. from a QR code):

```kotlin
Connekt.transports.connectLan("ws://192.168.1.10:9527/ws")
```

## Messages

`send` and `post` go to the PC; `sendTo` and `postTo` take a `peerId` or list first; `broadcast` sends to everyone else. All accept `String`, `ByteArray`, or `Payload`.

```kotlin
val chat = Connekt.channel("chat")
val sub = chat.onMessage { msg -> println("${msg.src}: ${msg.text}") }

suspend fun sendExamples() {
    chat.send("hello pc")
    val queued = chat.post("""{"fps":60}""") // local enqueue only

    val ids = Connekt.peers.value
        .filter { it.peerId != Connekt.peerId && it.transports.isNotEmpty() }
        .map { it.peerId }
        .distinct()

    if (ids.isNotEmpty()) {
        chat.sendTo(ids.first(), "hi peer")
        chat.sendTo(ids.take(2), "hi group")
    }
    chat.broadcast("reload")
}
```

## Requests (RPC)

Before calling `echo.request("ping")` toward the PC, open `http://127.0.0.1:9527/` and click **Enable demo replies** (or register `echo` in your PC SDK); otherwise the call throws `NO_HANDLER`.

```kotlin
val echo = Connekt.channel("echo")
val handler = echo.onRequest { req -> Payload.of(req.text) }

suspend fun ping(peerId: String) {
    val pcReply = echo.request("ping")                              // 5s default timeout
    val peerReply = echo.requestTo(peerId, "ping", timeoutMs = 3_000)
    println("${pcReply.text} / ${peerReply.text}")
}

// Callback variant outside coroutines:
fun pingAsync(peerId: String) {
    echo.requestAsync("ping", onSuccess = { println(it.text) }, onError = { println(it.message) })
}
```

### Method behavior by state

| Method | Queue full | Short disconnect (10s grace) | Expired / not started | Oversize (>16 MiB) or invalid target |
| :--- | :--- | :--- | :--- | :--- |
| `post` / `postTo` | `false` | Can still return `true` (buffered) | `false` | `false` |
| `send` / `sendTo` / `broadcast` | Suspends | Buffers while grace active | Throws `PEER_OFFLINE` | Throws `INVALID_REQUEST` |
| `request` / `requestTo` | Subject to `timeoutMs` | Queues; still times out at `timeoutMs` | Throws `PEER_OFFLINE` | Throws `INVALID_REQUEST` |
| `requestAsync` / `requestToAsync` | `onError(TIMEOUT)` | `onError(TIMEOUT)` at `timeoutMs` | `onError(PEER_OFFLINE)` | `onError(INVALID_REQUEST)` |

> An empty list passed to `sendTo(emptyList(), ...)` throws `INVALID_REQUEST`. Never treat `post() == true` as proof the other side received the message.

## File streams

Omit `to` to stream to the PC. Match the channel name on the receiver (the built-in Web Debugger uses `"file_drop"` when **Apps → File Drop** is open).

```kotlin
suspend fun upload(file: File) = withContext(Dispatchers.IO) {
    val out = Connekt.channel("files").openStream(meta = mapOf("name" to file.name))
    try {
        file.inputStream().use { out.writeFrom(it) }
        out.close() // drains accepted writes, then sends EOF
    } catch (e: Throwable) {
        out.abort("upload failed")
        throw e
    }
}

fun receiveFiles(dir: File) = Connekt.channel("files").onStream { stream ->
    if (stream.meta["mime"] == "video/mp4") { stream.reject("blocked"); return@onStream }
    val outFile = File.createTempFile("rx-", ".bin", dir)
    try {
        outFile.outputStream().use { stream.readTo(it) }
    } catch (e: Throwable) {
        outFile.delete(); throw e
    }
}
```

- Read an `InboundStream` once (`readTo` or `chunks.collect`; a second reader gets `INVALID_REQUEST`).
- `tryWrite` is all-or-nothing (max 2 MiB); use `write` / `writeFrom` for larger files.
- `wss://` enforces SAN hostname verification down to API 21; standby LAN links to a different `hub_id` never displace USB.

## Multiple Hubs & custom transports

- **Multiple `appId`s**: Once explicitly initialized, calling `Connekt.init` again with a different `appId` throws `IllegalStateException`. Create an independent client instead:
  ```kotlin
  val client = ConnektClient.create(applicationContext, ConnektConfig(appId = "product-b"))
  client.start()
  // ... client.stop()
  ```
- **Custom transport**: Implement `StreamTransportClient` and register via `Connekt.transports.register(client)` (replaces any existing transport of the same `TransportKind`).
