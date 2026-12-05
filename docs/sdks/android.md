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
        }
    }
}
```

You can also attach a LAN WebSocket endpoint dynamically (for example, after scanning the Hub's QR code):

```kotlin
Connekt.transports.connectLan("ws://192.168.1.10:9527/ws")
```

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
Connekt.channel("files")
    .openStream(to = Target.PC, meta = mapOf("mime" to "image/png"))
    .use { stream ->
        stream.writeFrom(file.inputStream())
    }

val streamSub = Connekt.channel("files").onStream { stream ->
    if (stream.meta["mime"] == "video/mp4") {
        stream.reject("video rejected")
        return@onStream
    }
    stream.collect { chunk ->
        handleBytes(chunk.bytes)
    }
}
```

## Observing Connection State & Peers

`Connekt.state` and `Connekt.peers` are Kotlin `StateFlow`s ready to bind straight into Jetpack Compose or ViewModels:

```kotlin
val state by Connekt.state.collectAsState()
val peers by Connekt.peers.collectAsState()
```
