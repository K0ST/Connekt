# Connekt Android SDK (`dev.mobra.connekt`)

Pure Kotlin Android SDK (`minSdk = 21`, zero NDK dependencies; source builds require JDK 17 and `compileSdk = 35`) with automatic ADB USB reverse startup and optional LAN WebSocket hot-standby failover.

## Modules

- **`connekt-sdk`** (`dev.mobra.connekt:connekt-sdk`): Full Android communication SDK with automatic `ContentProvider` initialization over ADB (`enableLan = false` by default).
- **`connekt-sdk-no-op`** (`dev.mobra.connekt:connekt-sdk-no-op`): Release stub with matching public types and zero permissions, `ContentProvider`, or network code (`post`/`postTo` return `false`; `send`/`sendTo`/`broadcast` return `Unit`; `request`/`openStream` fail with `PEER_OFFLINE`). See [Production No-Op Builds](../../docs/guide/no-op.md).

## Installation

These examples use the current **`main` source checkout** (`v0.1.0` predates `sendTo`, `postTo`, `requestTo`, `broadcast`, and `appId`). Include `clients/android` via `includeBuild` in your app's `settings.gradle.kts` (see [Android SDK Guide](../../docs/sdks/android.md) and [`examples/android-demo/settings.gradle.kts`](../../examples/android-demo/settings.gradle.kts)), then add:

```kotlin
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:local")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:local")
}
```

## Minimal quick start

Start the [Hub](../../README.md) (`make server`), connect an Android phone with USB debugging enabled, keep the app in the foreground, and enable PC replies (open `http://127.0.0.1:9527/` and click **Enable demo replies**, or register an `echo` handler on the PC):

```kotlin
import dev.mobra.connekt.Connekt

// Local enqueue only (returns false if full, expired, or invalid; can return true during short grace disconnects).
fun reportFps(fps: Int): Boolean =
    Connekt.channel("telemetry").post("""{"fps":$fps}""")

// Call from a coroutine with a matching PC `echo` request handler.
suspend fun pingComputer(): String =
    Connekt.channel("echo").request("ping").text
```

## Channel methods

| Destination | Wait for write | Queue immediately | Wait for reply |
| :--- | :--- | :--- | :--- |
| Computer | `send(data)` | `post(data)` | `request(data)` |
| One peer (`peerId`) | `sendTo(id, data)` | `postTo(id, data)` | `requestTo(id, data)` |
| Selected peers | `sendTo(ids, data)` | `postTo(ids, data)` | — |
| Everyone | `broadcast(data)` | `postTo(Target.ALL, data)` | — |

## Full documentation

- [Android SDK Guide](../../docs/sdks/android.md) — full `settings.gradle.kts` setup, observing `Connekt.state` / `Connekt.peers`, method behavior matrix, file streams, multi-Hub `ConnektClient.create`, and custom transports.
- [Production No-Op Builds](../../docs/guide/no-op.md) — Release build configuration and verification.
- [`examples/android-demo/`](../../examples/android-demo/) — multi-app Jetpack Compose demo (`appA` & `appB`).
