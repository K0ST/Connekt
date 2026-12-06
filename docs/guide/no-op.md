# Production No-Op Builds

Connekt is built so you never need `#if DEBUG` flags scattered across your app code to keep debug tooling out of production binaries.

Both mobile SDKs ship an official **No-Op companion artifact** with the **exact same public API surface** — zero permissions, zero background threads, zero `ContentProvider`, and zero network code.

## Android (`connekt-sdk-no-op`)

Include the [local Android SDK](../sdks/android.md) in `settings.gradle.kts`. Choose the implementation in your app build file.

```kotlin
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:local")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:local")
}
```

The same configuration compiles in both builds. With the stub, `post` and `postTo` return `false`, sends and broadcasts do nothing, and requests and stream opens report `PEER_OFFLINE`.

```kotlin
Connekt.init(
    context = this,
    config = ConnektConfig(
        enableLan = true,
        lanAutoSwitch = LanAutoSwitch.HOT_STANDBY,
        sessionResumeTimeoutMs = 10_000L,
        replayMaxBytes = 4 * 1024 * 1024,
        ackStallTimeoutMs = 800L,
    ),
)
```

### What CI Verifies Automatically on Every Release
- Zero `<uses-permission>` entries in `connekt-sdk-no-op`'s merged `AndroidManifest.xml`.
- Zero `ConnektInitProvider` (`ContentProvider`) entries.
- Zero `kotlinx-coroutines-android` dependency.
- 100% compile-time API & `ConnektConfig` parity across all app-facing public types (low-level wire/transport implementation types such as `Frame`, `FrameConnection`, `AdbTransportClient`, `LanWsTransportClient`, and `DiscoveredHub` are `internal` to `connekt-sdk`, keeping the public surface matched 1:1 with `connekt-sdk-no-op` — verified via shared `PublicApiParityContractTest` in both `:connekt-sdk` and `:connekt-sdk-no-op` plus compiling `examples/android-demo`'s `appARelease` build against `connekt-sdk-no-op`).

## iOS (`ConnektNoOp`)

Both products are exported from the root [Package.swift](https://github.com/K0ST/Connekt/blob/main/Package.swift):

- **`Connekt`** — Full USB (`usbmuxd`) + optional LAN SDK, bundled with Apple's required `PrivacyInfo.xcprivacy`.
- **`ConnektNoOp`** — Pure stub target mirroring every public type, `ConnektConfig` property, method, and callback signature with zero `Network.framework` sockets or background queues.

### Conditional Linking in Swift / Xcode

If you use conditional target dependencies or build configurations, link `Connekt` in Debug and `ConnektNoOp` in Release (or import cleanly via a thin app-level module alias):

```swift
#if DEBUG
import Connekt
#else
import ConnektNoOp
#endif

// Identical call sites and configuration everywhere in your app:
Connekt.start { config in
    config.enableLan = true
    config.lanAutoSwitch = .hotStandby
    config.sessionResumeTimeoutMs = 10_000
    config.replayMaxBytes = 4 * 1024 * 1024
    config.ackStallTimeoutMs = 800
}
Connekt.channel("telemetry").post("ready")
```

::: tip SwiftPM Contract Testing
`ConnektNoOpTests` runs in CI on every commit to guarantee `ConnektNoOp` stays 100% signature- and config-compatible with `Connekt`.
:::
