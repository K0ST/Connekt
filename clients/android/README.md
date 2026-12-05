# Connekt Android SDK (`dev.mobra.connekt`)

Pure Kotlin Android SDK (zero NDK dependencies) with ADB USB reverse + optional LAN WebSocket hot-standby failover.

## Modules

- **`connekt-sdk`** (`dev.mobra.connekt:connekt-sdk`): Full Android communication SDK with automatic `ContentProvider` initialization over ADB.
- **`connekt-sdk-no-op`** (`dev.mobra.connekt:connekt-sdk-no-op`): Zero-overhead release stub mirroring the exact public API with zero permissions and zero runtime cost.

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

// 1. Message
Connekt.channel("telemetry").post("""{"fps":60}""")

// 2. Request / Response
val response = Connekt.channel("echo").request("ping")

// 3. Binary Stream
Connekt.channel("files")
    .openStream(meta = mapOf("mime" to "image/png"))
    .use { stream ->
        stream.writeFrom(file.inputStream())
    }
```

For the standalone multi-app Jetpack Compose demo (`appA` & `appB`), see [`examples/android-demo/`](../../examples/android-demo/).
