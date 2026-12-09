# Production No-Op Builds

If you use Connekt only for debugging, link the no-op SDK in release builds. You keep the exact same API calls in your app while compiling out all networking, background threads, permissions, and native binaries.

## Android (`connekt-client-no-op`)

Choose the full SDK for debug builds and the no-op artifact for release builds in your app module:

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra:connekt-client:0.4.0")
    releaseImplementation("dev.mobra:connekt-client-no-op:0.4.0")
}
```

`connekt-client-no-op` excludes:

- All runtime networking, USB (ADB/AOA), LAN discovery, and background coroutines.
- `ConnektInitProvider`, the USB accessory activity/filter, and manifest permissions added by `connekt-client`.
- The native JNI `libconnekt_rename.so` library shipped inside `connekt-client` for atomic `renameat2` file publication—release APKs/AABs linked against `connekt-client-no-op` contain zero native `.so` binaries from Connekt.

Build the release APK with `./gradlew :app:assembleRelease` and verify that the merged manifest contains no `ConnektInitProvider` or permissions from Connekt.

## iOS / macOS (`ConnektClientNoOp`)

In Xcode, link the **ConnektClient** product only to your debug target and **ConnektClientNoOp** only to your release target. Changing the `#if DEBUG` import alone leaves the full SDK linked.

In source files shared by both targets, import the matching module:

```swift
#if DEBUG
import ConnektClient
#else
import ConnektClientNoOp
#endif
```

Check your release target's dependencies and remove Local Network and Bonjour entries (`NSLocalNetworkUsageDescription`, `NSBonjourServices`) from its `Info.plist` if no other feature uses them.

## Runtime behavior differences

Both no-op SDKs mirror the full v0.4.0 public API surface (including verified file transfers, multipath types, connection inspection, and wireless pairing):

| Call | Android (`connekt-client-no-op`) | Swift (`ConnektClientNoOp`) |
| --- | --- | --- |
| `post` / `postTo` | Returns `false` | Returns `false` |
| `send` / `sendTo` / `broadcast` | Returns without sending | Throws `.peerOffline` |
| `request` / `requestTo` / `openStream` | Throws `PEER_OFFLINE` (or calls `onError` for `*Async`) | Throws `.peerOffline` |
| `sendFile` / `sendFileTo(single)` | Throws `PEER_OFFLINE` | Throws `.peerOffline` |
| `sendFileTo(collection)` / `broadcastFile` | Returns per-peer `List<FileResult>` with `STATUS_FAILED` and `PEER_OFFLINE` (matching real SDK offline behavior) | Throws `.peerOffline` |
| `discoverHubs` | Returns `emptyList()` | Returns `[]` |
| `pairWithCode` / `requestPairing` | Throws `PEER_OFFLINE` | Throws `.peerOffline` |
| `transports.requestUsbAccessoryPermission` | Returns `false` | N/A |
| `connectionStream` / `stateStream` / `peersStream` | `state` / `peers` `StateFlow` stay disconnected / empty | Yields initial disconnected snapshot (`ConnectionInfo` / `.disconnected` / `[]`) and finishes |
| `onConnectionChanged` | Returns no-op `Subscription` | Immediately delivers the initial disconnected `ConnectionInfo` snapshot, then returns no-op `Subscription` |
| Register message / request / stream / file listener | No callbacks | No callbacks |

Run your release build and exercise the screens that call Connekt. In Swift, handle thrown `.peerOffline` errors from `send`, `broadcast`, `sendFile`, and pairing calls so an offline no-op build cannot crash the app.
