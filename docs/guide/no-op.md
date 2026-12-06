# Production No-Op Builds

Keep debug tooling, network sockets, and extra permissions out of production mobile binaries by linking Connekt's official No-Op artifacts in Release builds:

- **Android**: `dev.mobra.connekt:connekt-sdk-no-op`
- **iOS / macOS**: `ConnektNoOp`

Both expose the same public types, `ConnektConfig` properties, and method signatures as the full SDKs, with zero permissions, zero `ContentProvider`, zero background threads, and zero network sockets.

## Runtime behavior differences

The public API signatures match, **but runtime call results differ between Android and Swift** for `send` / `sendTo` / `broadcast`:

| Operation | Android (`connekt-sdk-no-op`) | iOS / macOS (`ConnektNoOp`) |
| :--- | :--- | :--- |
| `post` / `postTo` | Returns `false` | Returns `false` |
| `send` / `sendTo` / `broadcast` | Returns `Unit` (silent no-op) | **Throws `ConnektError(.peerOffline, "ConnektNoOp")`** |
| `request` / `requestTo` | Throws `ConnektException(PEER_OFFLINE)` | Throws `ConnektError(.peerOffline, "ConnektNoOp")` |
| `requestAsync` / `requestToAsync` | Calls `onError(ConnektException(PEER_OFFLINE))` | — |
| `openStream` | Throws `ConnektException(PEER_OFFLINE)` | Throws `ConnektError(.peerOffline, "ConnektNoOp")` |
| `onMessage` / `onRequest` / `onStream` | Returns inactive `Subscription` | Returns inactive `Subscription` |

::: warning Handle thrown errors in Swift Release builds
Because `ConnektNoOp` throws `.peerOffline` from `send`, `sendTo`, `broadcast`, `request`, `requestTo`, and `openStream`, never use `try!` on Connekt calls in code compiled for Release. Always catch errors (or use `try?` / `post`) and test your Release configuration directly.
:::

## Android (`connekt-sdk-no-op`)

Include the local Android SDK in `settings.gradle.kts` as shown in the [Android SDK guide](/sdks/android#requirements-local-installation), then bind the full SDK to `debugImplementation` and the no-op stub to `releaseImplementation` in `app/build.gradle.kts`:

```kotlin
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:local")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:local")
}
```

Both build variants compile the exact same Kotlin code without `#if` guards:

```kotlin
Connekt.init(this) {
    appName = "My Android App"
    enableLan = true
}
val queued = Connekt.channel("telemetry").post("ready") // false in Release
```

### Verify your Android Release build
1. Assemble your release build (for example, `./gradlew :app:assembleRelease`) and inspect the merged manifest (`build/intermediates/merged_manifests/release/AndroidManifest.xml` or Android Studio APK Analyzer).
2. Confirm `dev.mobra.connekt.internal.ConnektInitProvider` is absent and no Connekt-added `<uses-permission>` entries remain.
3. Run the release build on a device and exercise code paths that call `Connekt.init`, `post`, `send`, and `request` to confirm none crash.

## iOS / macOS (`ConnektNoOp`)

Writing `#if DEBUG / import Connekt / #else / import ConnektNoOp / #endif` in Swift source is **not enough by itself**: if your Xcode target links the `Connekt` product unconditionally in *Build Phases → Link Binary With Libraries*, the full SDK is still linked into your Release binary.

Ensure your Release build links **only** `ConnektNoOp` (and not `Connekt`):

### Option A: Separate SwiftPM targets (verified pattern)
Mirror the isolated consumer layout in [`tools/release/release-local.sh`](https://github.com/K0ST/Connekt/blob/main/tools/release/release-local.sh): keep Debug and Release targets with separate product dependencies:

```swift
// Package.swift
targets: [
    .target(
        name: "MyAppDebug",
        dependencies: [.product(name: "Connekt", package: "Connekt")]
    ),
    .target(
        name: "MyAppRelease",
        dependencies: [.product(name: "ConnektNoOp", package: "Connekt")]
    ),
]
```

### Option B: Separate Xcode targets / schemes
1. Create a Debug/Internal app target that links `Connekt`, and a Release/App Store target that links **only** `ConnektNoOp` (and omits `NSLocalNetworkUsageDescription` / `NSBonjourServices` if only Connekt needed them).
2. In shared source files, gate the import on a build flag defined only in the Debug target (e.g. `CONNEKT_ENABLED` or `DEBUG`):

```swift
#if DEBUG
import Connekt
#else
import ConnektNoOp
#endif

func setupConnekt() {
    Connekt.start { config in
        config.enableLan = true
    }
    _ = Connekt.channel("telemetry").post("ready") // false in Release
}
```

### Verify your iOS Release archive
1. Build an Archive or Release build and inspect the linked frameworks/libraries in Xcode build logs (or `otool` / package dependency graph) to confirm `Connekt` is **not** linked — only `ConnektNoOp`.
2. Confirm your Release `Info.plist` does not contain unnecessary Local Network or Bonjour entries if your app does not otherwise use them.
3. Launch the Release build and exercise every Connekt call site to confirm caught `.peerOffline` errors do not crash the app.

## What automated checks cover

Automated checks cover specific verified targets and archive contents rather than guaranteeing future untested API additions automatically:

- **`make check`** (`tools/check/check-all.sh`): runs `:connekt-sdk-no-op:testDebugUnitTest`, `:connekt-sdk-no-op:lintDebug`, `:connekt-sdk-no-op:compileReleaseKotlin`, shared `PublicApiParityContractTest` across `:connekt-sdk` and `:connekt-sdk-no-op`, builds `examples/android-demo`'s `appARelease` APK against `connekt-sdk-no-op`, and on macOS runs `swift test` (including `ConnektNoOpTests`).
- **`tools/release/release-local.sh`** (and `--verify-only` via `make check-release`): inspects the packaged Android `connekt-sdk-no-op` `.aar` and `.pom` for zero `<uses-permission>`, zero `ConnektInitProvider`, and zero `kotlinx-coroutines-android`, and on macOS compiles and tests an external SwiftPM consumer with both `Connekt` and `ConnektNoOp` targets.

See [Release Checks](/guide/release-checks) for the full breakdown of automated vs. packaging vs. manual device verification.
