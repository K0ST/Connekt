# Production No-Op Builds

Strip all Connekt permissions, background threads, `ContentProvider`, and sockets from mobile Release builds by linking the No-Op artifact instead of the full SDK.

## Runtime behavior differences

Public types and signatures match, **but Swift `send`/`broadcast` throw `.peerOffline` while Android returns `Unit`**:

| Call | Android (`connekt-sdk-no-op`) | iOS (`ConnektNoOp`) |
| :--- | :--- | :--- |
| `post` / `postTo` | `false` | `false` |
| `send` / `sendTo` / `broadcast` | `Unit` (silent no-op) | Throws `ConnektError(.peerOffline)` |
| `request` / `requestTo` / `openStream` | Throws `ConnektException(PEER_OFFLINE)` (`onError` for async) | Throws `ConnektError(.peerOffline)` |
| `onMessage` / `onRequest` / `onStream` | Inactive `Subscription` | Inactive `Subscription` |

In Swift code compiled for Release, catch errors (or use `try?` / `post`) — never `try!`.

## Android (`connekt-sdk-no-op`)

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:0.2.0")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:0.2.0")
}
```

Your Kotlin call sites compile identically in Debug and Release with zero `#if` guards.

**Verify**: Run `./gradlew :app:assembleRelease`, inspect the merged manifest to confirm no `ConnektInitProvider` or Connekt `<uses-permission>`, and launch the Release APK.

## iOS / macOS (`ConnektNoOp`)

`#if DEBUG import Connekt #else import ConnektNoOp #endif` alone does **not** prevent linking `Connekt` if your Release target still links the `Connekt` product.

Link `Connekt` **only** in your Debug target and `ConnektNoOp` **only** in your Release target:

```swift
// Package.swift (or separate Debug / Release Xcode targets)
targets: [
    .target(name: "MyAppDebug", dependencies: [.product(name: "Connekt", package: "Connekt")]),
    .target(name: "MyAppRelease", dependencies: [.product(name: "ConnektNoOp", package: "Connekt")]),
]
```

**Verify**: Build a Release archive, confirm `Connekt` is absent from linked libraries (only `ConnektNoOp`), omit Local Network / Bonjour `Info.plist` keys if unused elsewhere, and test all call sites in Release.

## Automated checks

- `make check` runs `:connekt-sdk-no-op` unit tests, lint, release compile, `PublicApiParityContractTest`, Android Demo `assembleAppARelease`, and (on macOS) `ConnektNoOpTests`.
- `tools/release/release-local.sh` inspects the Android no-op `.aar`/`.pom` (zero permissions, provider, or `kotlinx-coroutines-android`) and builds an external Swift consumer on macOS.
