# iOS & macOS Client SDK (SwiftPM)

Your Swift app is a Client, even on a Mac. It connects to a Hub created by a desktop app over USB or encrypted Wi-Fi on iOS 15+ and over WebSocket on macOS 13+. All public types are `Sendable` for Swift 6 strict concurrency.

## Install

In Xcode, choose **File -> Add Package Dependencies...**, enter `https://github.com/K0ST/Connekt.git` and add the `ConnektClient` product to your debug target. For Swift Package Manager, add these entries to `Package.swift`.

```swift
dependencies: [
    .package(url: "https://github.com/K0ST/Connekt.git", from: "0.4.0")
],
targets: [
    .target(name: "MyApp", dependencies: [
        .product(name: "ConnektClient", package: "Connekt")
    ])
]
```

Use [ConnektClientNoOp](/guide/no-op) to disable Connekt in release builds.

## Connect

Run the [Node.js Hub](/sdks/typescript#create-a-hub) or [Python Hub](/sdks/python#start-and-stop-a-hub) example on your computer. Both answer requests on `echo`. Choose one setup below and call `ConnektClient.start` once when your app launches.

### iPhone over USB

Unlock your iPhone, plug it in and trust the computer if prompted. USB needs no Local Network permission. The iPhone uses Apple's wired connection (`usbmux`) and automatically pairs on its first USB connection for encrypted Wi-Fi reconnection. Android peers connected via accessory mode report `aoa` in peer info. [Android USB settings](../guide/android-usb.md)

```swift
import ConnektClient

ConnektClient.start()
```

For an independent client instance with its own handlers and configuration, use the inline initializer `ConnektClient { config in ... }` and call `client.start()`:

```swift
import ConnektClient

let client = ConnektClient { config in
    config.appId = "app-b"
}
client.start()
```

### macOS

Call `connectToHub` with the `hub.url` printed by the Hub on this Mac (the port can change each time the Hub starts), or a LAN URL from another computer configured with optional pairing (and [allow local network access](#local-network-and-info-plist)). Non-loopback plaintext `ws://` URLs require `PairingConfig(mode: .optional)` on both the Client and Hub; omitting it fails validation or is rejected with `PAIRING_REQUIRED`.

```swift
import ConnektClient

func connectToHub(_ url: String) {
    ConnektClient.start { config in
        config.transports = [.lan]
        config.lan = LanConfig(url: url)
        config.pairing = PairingConfig(mode: .optional)
        config.advanced.enableLanDiscovery = false
    }
}
```

## Get your first reply

When `ConnektClient.isConnected` is `true`, run this from a button action.

```swift
Task {
    do {
        let reply = try await ConnektClient.channel("echo").request("ping")
        print(reply.text)
    } catch {
        print("Request failed:", error)
    }
}
```

Look for `ping` in the Xcode console. For `NO_HANDLER`, check that the Hub registered a handler on `echo`.

## Requests (RPC)

Use `request` for the computer and `requestTo` for a specific app or browser tab.

```swift
func pingPeer(_ peerId: String) async throws -> String {
    let reply = try await ConnektClient.channel("echo")
        .requestTo(peerId, "ping", timeoutMs: 3_000)
    return reply.text
}
```

To **answer** requests in your app, register a handler once after startup. Keep the subscription and call `cancel()` when you stop listening.

```swift
let replies = ConnektClient.channel("echo").onRequest { $0.payload }
```

## Messages & connection telemetry

Use `ConnektClient.stateStream`, `ConnektClient.connectionStream` (or `onConnectionChanged`), and `ConnektClient.peersStream` to observe live connection state, per-path metrics (`ConnectionInfo.paths`), and online peers:

```swift
Task {
    for await info in ConnektClient.connectionStream {
        print("Status:", info.status, "active:", info.active ?? "none", "paths:", info.paths.count)
    }
}

let connSub = ConnektClient.onConnectionChanged { info in
    print("Active path:", info.active ?? "none", "reason:", info.reason)
}

let readyPeers = ConnektClient.peers.filter {
    $0.peerId != ConnektClient.peerId && !$0.transports.isEmpty
}

let chat = ConnektClient.channel("chat")
let messages = chat.onMessage { print($0.src, $0.text) }

func sendExamples(to peerId: String) async throws {
    try await chat.send("hello computer")
    try await chat.sendTo(peerId, "hello app")
    try await chat.broadcast("hello everyone")
}
```

For a quick non-async update, `chat.post("ready")` returns immediately (`true` means accepted). `Payload` supports `.text`, `.bytes`, `Payload.json(encodable)`, `payload.json(MyType.self)`, and `Payload.empty`.

## Send and receive files

Verified file transfers negotiate offers before transmitting bytes, aggregate healthy USB and Wi-Fi links automatically for files >= 2 MiB (including dynamic USB hot-plug join), resume interrupted transfers >= 256 KiB via checkpoints in `.connekt-file-state/`, and verify SHA-256 before atomic no-clobber publication. See [File transfers](../file-transfer.md).

Register the receiver before sending. This example accepts a poster from the Hub for project `10086`, limits each file to 20 MiB, and sends a file with a per-transfer rate cap:

```swift
import Foundation
import ConnektClient

func receivePosters() -> Subscription {
    ConnektClient.channel("assets").onFile { file in
        guard file.src == Target.pc, file.meta["projectId"] == "10086" else {
            await file.reject("Unexpected sender or project")
            return
        }
        let saved: URL = try await file.save(
            maxBytes: 20 * 1024 * 1024,
            onProgress: { progress in
                print(progress.stage, progress.bytes, "/", progress.totalBytes ?? -1)
            }
        )
        print("Saved", saved.lastPathComponent)
    }
}

func sendPoster(_ source: URL) async throws -> FileReceipt {
    let options = FileSendOptions(
        meta: ["projectId": "10086"],
        maxBytesPerSec: 10 * 1024 * 1024, // nil inherits advanced.maxTransferBytesPerSec; 0 = unlimited
        onProgress: { p in
            print("Progress:", p.stage, p.bytes, "paths:", p.byPath.keys.sorted())
        }
    )
    return try await ConnektClient.channel("assets").sendFile(source, options: options)
}
```

Keep the subscription returned by `receivePosters()` and call `cancel()` when you stop listening. Both `FileReceipt` and `FileResult` provide public initializers and conform to `Equatable` and `Sendable`, making them easy to store in SwiftUI/Swift 6 state and compare in tests.

Choose one action per offer. All three save methods accept optional `maxBytes` and `onProgress` and return the verified local `URL`:

| Action | Result |
| --- | --- |
| `try await file.save()` | Creates and saves in `Application Support/Connekt/Inbox`. Duplicate names become `poster (1).png`. |
| `try await file.saveTo(folderURL)` | Uses a writable directory with the same numbered collision naming (`poster (1).png`). |
| `try await file.saveAs(targetURL)` | Uses an exact local file URL. Fails if anything already exists there. |
| `await file.reject("Unexpected sender")` | Declines the offer before receiving content. |

`meta` is an optional `[String: String]` dictionary limited to 8,192 bytes of compact UTF-8 JSON (default `[:]`). Treat remote names and metadata as untrusted labels.

### Storage and permissions

- **App storage:** Use Application Support for files managed by your app. Saving there needs no Photos or document-picker access.
- **External files:** Use the [iOS document picker](https://developer.apple.com/documentation/uikit/providing-access-to-directories) or macOS open/save panels. In a [sandboxed Mac app](https://developer.apple.com/documentation/security/accessing-files-from-the-macos-app-sandbox), enable **User Selected File** access. For security-scoped URLs, pair `startAccessingSecurityScopedResource()` with `stopAccessingSecurityScopedResource()` after the entire transfer completes.
- **Atomic publication:** Save methods stage temporary/checkpoint files and publish atomically with `renameatx_np(..., RENAME_EXCL)` across APFS, HFS+ and exFAT without replacing existing files. If a file provider restricts temporary files alongside the destination, save privately first and export through the system picker.
- **Photos & WKWebView:** Copy chosen photo-picker items to a local file before sending. For Photos library writes, request PhotoKit authorization (`NSPhotoLibraryAddUsageDescription` or `NSPhotoLibraryUsageDescription`). A `WKWebView` page running `@connekt/client` uses browser storage (or `saveAsBlob()`) rather than the app's native Swift container. See [storage and WebViews](../guide/storage-and-webviews.md#ios-and-macos).

## File streams

Use `openStream` and `onStream` for raw byte streams such as [live video](../guide/video-stream.md) or custom framing:

```swift
import Foundation

func uploadStream(_ fileURL: URL) async throws {
    let out = try await ConnektClient.channel("files").openStream(
        meta: ["filename": fileURL.lastPathComponent]
    )
    do {
        try await out.writeFrom(fileURL: fileURL)
        out.close()
    } catch {
        out.abort(reason: "Upload failed")
        throw error
    }
}
```

```swift
func receiveStream(at destination: URL) -> Subscription {
    ConnektClient.channel("files").onStream { stream in
        do {
            let bytes = try await stream.readTo(fileURL: destination)
            print("Saved", bytes, "bytes")
        } catch {
            print("Stream transfer failed:", error)
        }
    }
}
```

## Local Network, wireless pairing & Info.plist {#local-network-and-info-plist}

[Local Network access](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy) lets the app reach a Hub on your LAN. A sandboxed Mac app also needs **Outgoing Connections (Client)** for WebSocket connections.

USB and LAN are both enabled by default and the first wired USB connection automatically pairs the app. To pair wirelessly without a USB cable, use `discoverHubs`, `pairWithCode` (QR URI or 6-digit code), or `requestPairing` (6-digit SAS approval):

```swift
import ConnektClient

func pairWirelessly(qrOrCode: String) async throws {
    // Option A: QR payload ("connekt://pair?...") or 6-digit short code
    let paired = try await ConnektClient.pairWithCode(qrOrCode)
    print("Paired with Hub:", paired.hubId)

    // Option B: Discover Hubs via Bonjour and request SAS approval
    let hubs = try await ConnektClient.discoverHubs(timeoutMs: 2_500)
    if let hub = hubs.first(where: \.supportsApproval) {
        let approved = try await ConnektClient.requestPairing(
            hub: hub,
            onVerificationCode: { sas in
                print("Confirm SAS code on desktop:", sas)
            }
        )
        print("Approved by Hub:", approved.hubId)
    }
}
```

Manage saved computers with `ConnektClient.transports.pairedHubIds()` and `ConnektClient.transports.forgetHub(hubId)`. [USB pairing](../guide/architecture.md#usb-pairing)

To allow unpaired LAN connections on a trusted network, set `PairingConfig(mode: .optional)` on both the Hub and Client:

```swift
ConnektClient.start { config in
    config.pairing = PairingConfig(mode: .optional)
}
```

Add these entries to your app's `Info.plist` for local Wi-Fi discovery (omit `NSBonjourServices` when using a fixed address with discovery disabled):

```xml
<key>NSLocalNetworkUsageDescription</key>
<string>Connect to your computer for debugging.</string>
<key>NSBonjourServices</key>
<array><string>_connekt._tcp</string></array>
<key>NSAppTransportSecurity</key>
<dict><key>NSAllowsLocalNetworking</key><true/></dict>
```

Allow Local Network access when prompted. Before unplugging, verify that `ConnektClient.connection.paths` (or `state`'s `allTransports`) lists both USB and Wi-Fi. See [connection recovery](/guide/architecture).

<a id="choose-a-connection"></a>
### Connection policy {#connection-policy}

Calling `ConnektClient.start()` again resumes the same client with its current app ID, settings, and handlers. When switching `appId` or connection policy on the shared client, re-register handlers on the returned client.

Order `transports` by preference to prefer LAN with USB backup when the Hub allows both and has no preference:

```swift
let client = ConnektClient.start { config in
    config.transports = [.lan, .usb]
    config.advanced.maxTransferBytesPerSec = 25 * 1024 * 1024
}
```

Read `client.connection` or iterate `client.connectionStream` for live `active`, `standby`, `blocked`, `reason`, and per-path `paths` metrics. See [connection policy](../guide/architecture.md#connection-policy).

## Custom transports

Attach an application-supplied reliable frame connection conforming to `ConnektFrameConnection` (`Sendable`) via `client.attachTransport(_:name:physicalGroup:)` (or `ConnektClient.attachTransport(...)`):

- **Required configuration:** `attachTransport` requires a started, unpaired session configured with **`config.pairing = PairingConfig(mode: .optional)`** AND **`config.transports == nil`** (no explicit built-in USB/LAN transport policy).
- Use a unique non-reserved `name` (1–64 ASCII `[A-Za-z0-9._-]`), and give connections sharing the same physical radio or link the same `physicalGroup` (default `"custom"`). Call `cancel()` on the returned `Subscription` to detach the transport.

## Stop

When your app is done using Connekt, stop it with `ConnektClient.stop()`.
