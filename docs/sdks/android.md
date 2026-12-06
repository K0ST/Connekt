# Android SDK (Kotlin)

Connect an Android 5.0+ app to the Hub over USB. You can also enable Wi-Fi to stay connected when you unplug.

## Install

Add the SDK to your app module. Debug builds connect automatically. The [no-op SDK](/guide/no-op) keeps the same calls in release builds without starting a connection.

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:0.2.0")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:0.2.0")
}
```

## Get your first reply

1. [Run the demo Hub](/guide/demos#build-run) on your computer. Open [the Web Debugger](http://127.0.0.1:9527/) and click **Enable demo replies**. Leave the tab open.
2. Enable USB debugging on your phone, plug it in and accept the debugging prompt.
3. Launch your debug build. Once the app appears in the Web Debugger, call `pingComputer()` from a button or another UI action.

```kotlin
import dev.mobra.connekt.Connekt

fun pingComputer() {
    Connekt.channel("echo").requestAsync(
        "ping",
        onSuccess = { println(it.text) },
        onError = { println("Request failed: ${it.message}") }
    )
}
```

Look for `pc-echo:ping` in Logcat. If the app never appears, check that `adb devices` lists the phone as `device`. If you get `NO_HANDLER`, check **Enable demo replies**.

## Requests (RPC)

Use `request` for the computer and `requestTo` for a specific app or browser tab. In a coroutine, you can wait for the reply directly.

```kotlin
val echo = Connekt.channel("echo")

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
val replies = Connekt.channel("echo").onRequest { it.payload }
```

## Messages

Use `Connekt.state` to observe the connection and `Connekt.peers` to list other apps and browser tabs. Let the user choose a recipient from the connected entries.

```kotlin
val readyPeers = Connekt.peers.value.filter {
    it.peerId != Connekt.peerId && it.transports.isNotEmpty()
}

val chat = Connekt.channel("chat")
val messages = chat.onMessage { println("${it.src}: ${it.text}") }

suspend fun sendExamples(peerId: String) {
    chat.send("hello computer")
    chat.sendTo(peerId, "hello app")
    chat.broadcast("hello everyone")
}
```

For a quick update, `chat.post("ready")` returns immediately. A return value of `true` means the SDK accepted the message. Use a request when you need a reply.

## File streams

On the computer, open **Apps → File Drop** in the Web Debugger. Call `upload(file)` from a coroutine to send a file there.

```kotlin
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

suspend fun upload(file: File) = withContext(Dispatchers.IO) {
    val out = Connekt.channel("file_drop").openStream(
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
    Connekt.channel("file_drop").onStream { stream ->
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

To switch to Wi-Fi when you unplug, connect both devices to the same network. Add this to your existing `Application.onCreate()` after `super.onCreate()`.

```kotlin
Connekt.init(this) {
    enableLan = true
}
```

Wait until the Hub shows both USB and Wi-Fi for your app before unplugging. See [connection recovery](/guide/architecture) and [using multiple Hubs](/control-api#separate-products).
