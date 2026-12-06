# Production No-Op Builds

If you use Connekt only for debugging, link the no-op SDK in release builds. You can keep the same calls in your app without connecting to a Hub.

## Android (`connekt-sdk-no-op`)

Choose the SDK for each build type in your app module.

```kotlin
// app/build.gradle.kts
dependencies {
    debugImplementation("dev.mobra.connekt:connekt-sdk:0.2.0")
    releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:0.2.0")
}
```

Build the release APK with `./gradlew :app:assembleRelease`. Check that the merged manifest contains no `ConnektInitProvider` or permissions added by Connekt.

## iOS / macOS (`ConnektNoOp`)

In Xcode, link the **Connekt** product only to your debug target and **ConnektNoOp** only to your release target. Changing the import alone leaves the full SDK linked.

In source files shared by both targets, import the matching module.

```swift
#if DEBUG
import Connekt
#else
import ConnektNoOp
#endif
```

Check the release target's dependencies and remove the Local Network and Bonjour entries from its `Info.plist` if no other feature uses them.

## Runtime behavior differences

| Call | Android | Swift |
| --- | --- | --- |
| `post` / `postTo` | Returns `false` | Returns `false` |
| `send` / `sendTo` / `broadcast` | Returns without sending | Throws `.peerOffline` |
| Request or open a stream | Reports `PEER_OFFLINE` | Throws `.peerOffline` |
| Register a listener | No callbacks | No callbacks |

Run the release build and try the screens that use Connekt. In Swift, handle errors from `send` and `broadcast` so an unavailable connection cannot crash the app.
