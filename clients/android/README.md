# Connekt Android SDK (`dev.mobra.connekt`)

Pure Kotlin Android SDK (`minSdk = 21`, zero NDK) with automatic USB (`adb reverse`) startup and optional LAN Wi-Fi handover.

## Install

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:0.2.0")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:0.2.0")
}
```

## Quick start

Debug builds auto-initialize over USB (`enableLan = false` by default).

```kotlin
import dev.mobra.connekt.Connekt

// Message & broadcast
Connekt.channel("telemetry").post("""{"fps":60}""")
Connekt.channel("sync").broadcast("reload")

// Request / response (enable PC replies at http://127.0.0.1:9527/ or register a PC handler)
val reply = Connekt.channel("echo").request("ping")

// Binary stream
val out = Connekt.channel("files").openStream(meta = mapOf("mime" to "image/png"))
out.write(pngBytes)
out.close()
```

## Documentation

- [Android SDK Guide](../../docs/sdks/android.md) — state observation, Wi-Fi handover, method behavior matrix, streams, and multi-Hub `ConnektClient.create`.
- [Production No-Op Builds](../../docs/guide/no-op.md) — stripping Connekt from release APKs.
- [`examples/android-demo/`](../../examples/android-demo/) — multi-app Jetpack Compose demo.
