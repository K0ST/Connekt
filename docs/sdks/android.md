# Android Client SDK (Kotlin)

Your Android 5.0+ app is a Client. It connects over USB to a Hub created by your desktop app. You can also enable Wi-Fi to stay connected when you unplug.

## Install

Add the SDK to your app module. Debug builds connect automatically. The [no-op SDK](/guide/no-op) keeps the same calls in release builds without starting a connection.

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra:connekt-client:0.3.0")
    releaseImplementation("dev.mobra:connekt-client-no-op:0.3.0")
}
```

In Kotlin, import `dev.mobra.connekt.ConnektClient`. In Java, use `dev.mobra.connekt.Connekt` for static calls such as `Connekt.channel("echo")`. Both use the same default connection.

## Get your first reply

1. Run one Hub on your computer. The [Node.js](/sdks/typescript#create-a-hub), [Python](/sdks/python#start-and-stop-a-hub) and [Rust](/sdks/rust#connect-phones-over-usb) examples all answer requests on `echo`.
2. Enable USB debugging on your phone, plug it in and accept the debugging prompt.
3. Launch your debug build. When `ConnektClient.isConnected` is `true`, call `pingComputer()` from a button.

```kotlin
import dev.mobra.connekt.ConnektClient

fun pingComputer() {
    ConnektClient.channel("echo").requestAsync(
        "ping",
        onSuccess = { println(it.text) },
        onError = { println("Request failed: ${it.message}") }
    )
}
```

Look for `ping` in Logcat. If the app never connects, check that `adb devices` lists the phone as `device`. For `NO_HANDLER`, check that the Hub registered a handler on `echo`.

## Requests (RPC)

Use `request` for the computer and `requestTo` for a specific app or browser tab. In a coroutine, you can wait for the reply directly.

```kotlin
val echo = ConnektClient.channel("echo")

suspend fun pingComputerAndWait() = echo.request("ping").text

suspend fun pingPeer(peerId: String) =
    echo.requestTo(peerId, "ping", timeoutMs = 3_000).text

fun pingAsync(peerId: String) {
    echo.requestToAsync(
        peerId, "ping",
        onSuccess = { println(it.text) },
        onError = { println("Request failed: ${it.message}") }
    )
}
```

To **answer** requests in your Android app, register a handler once after startup. Keep the subscription and call `cancel()` when you stop listening.

```kotlin
val replies = ConnektClient.channel("echo").onRequest { it.payload }
```

## Messages

Use `ConnektClient.state` to observe the connection and `ConnektClient.peers` to list other apps and browser tabs. Let the user choose a recipient from the connected entries.

```kotlin
val readyPeers = ConnektClient.peers.value.filter {
    it.peerId != ConnektClient.peerId && it.transports.isNotEmpty()
}

val chat = ConnektClient.channel("chat")
val messages = chat.onMessage { println("${it.src}: ${it.text}") }

suspend fun sendExamples(peerId: String) {
    chat.send("hello computer")
    chat.sendTo(peerId, "hello app")
    chat.broadcast("hello everyone")
}
```

For a quick update, `chat.post("ready")` returns immediately. A return value of `true` means the SDK accepted the message. Use a request when you need a reply.

## File streams

Register the [file receiver on the Hub](/sdks/typescript#receive-files). Call `upload(file)` from a coroutine to send a file on the same `files` channel. For the [File Drop demo](/guide/demos#build-run), use `file_drop` instead.

```kotlin
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

suspend fun upload(file: File) = withContext(Dispatchers.IO) {
    val out = ConnektClient.channel("files").openStream(
        meta = mapOf("filename" to file.name)
    )
    try {
        file.inputStream().use { out.writeFrom(it) }
        out.close()
    } catch (e: Throwable) {
        out.abort("Upload failed")
        throw e
    }
}
```

To receive a file, call `receiveFile(target)` before sending from the computer. Choose a file in a writable app directory. Each completed transfer replaces that file.

```kotlin
fun receiveFile(target: File) =
    ConnektClient.channel("files").onStream { stream ->
        withContext(Dispatchers.IO) {
            val dir = target.absoluteFile.parentFile
            val part = File.createTempFile("rx-", ".part", dir)
            try {
                part.outputStream().use { stream.readTo(it) }
                check(part.renameTo(target)) {
                    "Could not save ${target.name}"
                }
            } finally {
                part.delete()
            }
        }
    }
```

## Optional Wi-Fi

Connect both devices to the same trusted network and enable Wi-Fi on the Hub. In Node.js use `ConnektHub.create({ wifi: true })`. On Android, add this to `Application.onCreate()` after `super.onCreate()`.

```kotlin
ConnektClient.init(this) {
    enableLan = true
}
```

Before unplugging, check that the connected state in `ConnektClient.state` lists both USB and Wi-Fi in `allTransports`. See [connection recovery](/guide/architecture) and [using multiple Hubs](/control-api#separate-products).
