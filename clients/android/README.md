# Connekt Android SDK

Connect an Android 5.0+ app to your computer over USB or Wi-Fi.

## Install

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:0.2.0")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:0.2.0")
}
```

## Quick start

1. [Run the demo Hub](https://connekt.mobra.dev/guide/demos#build-run) on your computer. Open [the Web Debugger](http://127.0.0.1:9527/) and click **Enable demo replies**.
2. Enable USB debugging, connect the phone and accept the prompt. Launch your debug build. The SDK connects automatically.
3. When your app appears in the Web Debugger, call `pingComputer()` from a button. Look for `pc-echo:ping` in Logcat.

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

See the [Android guide](../../docs/sdks/android.md) for messaging, file transfers and Wi-Fi, or [release builds](../../docs/guide/no-op.md) to disable Connekt in production.
