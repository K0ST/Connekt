# Connekt Android Client SDK

Connect an Android 5.0+ app to your computer over USB or Wi-Fi.

## Install

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra:connekt-client:0.3.0")
    releaseImplementation("dev.mobra:connekt-client-no-op:0.3.0")
}
```

## Quick start

1. Run the [Node.js](https://connekt.mobra.dev/sdks/typescript#create-a-hub) or [Python](https://connekt.mobra.dev/sdks/python#start-and-stop-a-hub) Hub example on your computer. Both reply on the `echo` channel.
2. Enable USB debugging, connect the phone and accept the prompt. Launch your debug build. The SDK connects automatically.
3. When `ConnektClient.isConnected` is `true`, call `pingComputer()` from a button. Look for `ping` in Logcat.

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

See the [Android guide](../../docs/sdks/android.md) for messaging, file transfers and Wi-Fi, or [release builds](../../docs/guide/no-op.md) to disable Connekt in production.
