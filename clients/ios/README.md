# Connekt Client for Swift

Connect an iOS 15+ or macOS 13+ app to a Connekt Hub over USB (`usbmux`) and encrypted paired Wi-Fi. Built with Swift 5.9+ and Swift 6 strict concurrency (`Sendable`).

## Install

### Xcode

Choose **File → Add Package Dependencies…**, enter `https://github.com/K0ST/Connekt.git`, select version `0.4.0`, and add the `ConnektClient` product to your app.

### Swift Package Manager

```swift
dependencies: [
    .package(url: "https://github.com/K0ST/Connekt.git", from: "0.4.0"),
]
```

Both the repository root and `clients/ios` contain a Swift package manifest for the same sources. Add the optional `ConnektClientNoOp` product to release configurations to disable communication while keeping identical API calls. See [No-op release builds](https://connekt.mobra.dev/guide/no-op).

## Quick start

Start a [Hub with an echo handler](https://connekt.mobra.dev/sdks/python#start-and-stop-a-hub). On iPhone, connect over USB, trust the computer if prompted, and call `ConnektClient.start()` at launch. On macOS 13+, connect over WebSocket ([macOS setup](https://connekt.mobra.dev/sdks/ios#macos)).

```swift
import ConnektClient

func ping() async throws -> String {
    let reply = try await ConnektClient.channel("echo").request("ping")
    return reply.text
}
```

## Connection policy, pairing and live status

- **Automatic USB-to-Wi-Fi pairing**: Connect the iPhone over USB (`usbmux`) once. The SDK stores the Hub's certificate fingerprint and a per-app credential in the Keychain, enabling automatic encrypted Wi-Fi reconnection on the same local network with no pairing dialog (iOS may still ask for Local Network access).
- **Wireless pairing (no cable required)**: Discover Hubs via Bonjour with `try await ConnektClient.discoverHubs()`, then pair with a 6-digit code or QR URI using `try await ConnektClient.pairWithCode(codeOrQr)`, or request Hub approval with `try await ConnektClient.requestPairing(hub: hub, onVerificationCode: { sas in ... })`.
- **Manage paired Hubs**: List saved computers with `client.transports.pairedHubIds()` and revoke credentials locally with `client.transports.forgetHub(hubId)` (active USB links remain open). See [USB and wireless pairing](https://connekt.mobra.dev/guide/architecture#usb-pairing).

Configure transport priority on the shared client or an independent instance, and observe live path metrics with `connectionStream` or `onConnectionChanged`:

```swift
import ConnektClient

// Configure and start the shared client (USB is preferred by default):
let client = ConnektClient.start { config in
    config.transports = [.lan, .usb]
}

// Or create an independent client with its own stable routing identity:
let custom = ConnektClient { config in
    config.transports = [.lan, .usb]
    config.pairing = PairingConfig(mode: .optional)
}
custom.start()

// Observe active/standby paths and live per-path health:
Task {
    for await info in client.connectionStream {
        print("\(info.status) active=\(info.active ?? "none") paths=\(info.paths.count)")
    }
}
```

- Use `[.usb]` to require a Hub-verified cable or `[.lan]` for network access only. Both Hub and Client must allow the active transport; Hub preference takes precedence, then Client preference, then USB.
- Set `config.pairing = PairingConfig(mode: .optional)` (and optionally `config.lan = LanConfig(url: ...)`) to connect to an unpaired LAN Hub. Paired Hubs still use pinned TLS; `ws://` URLs are unencrypted.
- Invalid configurations (such as empty or duplicate `transports`, `pairing` or `lan.url` without `.lan`, or a non-loopback `ws://` URL in `.required` mode) prevent startup and set `client.connection.reason` to `INVALID_CONNECTION_POLICY`.
- Read `client.connection` synchronously at any time, or subscribe via `client.onConnectionChanged { info in ... }` and `client.connectionStream` (`status`, `active`, `standby`, `blocked`, `reason`, and `paths`). See [Multipath and failover](https://connekt.mobra.dev/guide/architecture#multipath-and-failover) and the [iOS & macOS guide](https://connekt.mobra.dev/sdks/ios) for Local Network `Info.plist` keys.

## Verified file transfers and multipath

Send and receive verified files with SHA-256 receipts, automatic USB + Wi-Fi multipath aggregation, checkpoint resume, and per-transfer throttling. Keep the `onFile` subscription alive while listening and call `inbox.cancel()` when done.

```swift
import Foundation
import ConnektClient

let assets = ConnektClient.channel("assets")
let inbox = assets.onFile { file in
    guard file.src == Target.pc, file.meta["projectId"] == "10086" else {
        await file.reject("Unexpected sender or project")
        return
    }
    let saved: URL = try await file.save(maxBytes: 20 * 1024 * 1024)
    print(saved.lastPathComponent)
}

func uploadFile(at sourceURL: URL) async throws -> FileReceipt {
    try await assets.sendFile(
        sourceURL,
        options: FileSendOptions(
            meta: ["projectId": "10086"],
            maxBytesPerSec: 10 * 1024 * 1024 // 0 = unlimited; nil inherits AdvancedConfig
        )
    )
}
```

- **Destinations**: `save(maxBytes:)` writes into `Application Support/Connekt/Inbox`; `saveTo(folderURL, maxBytes:)` writes into a writable folder (both append a numbered suffix like `photo (1).png` on conflicts). `saveAs(targetURL, maxBytes:)` requires an exact, unused file URL.
- **Metadata**: `FileSendOptions.meta` carries string keys and values up to 8,192 bytes of compact UTF-8 JSON. Treat incoming metadata as untrusted and choose local paths independently.
- **Group sends & multipath**: Use `sendFileTo([peerA, peerB], sourceURL, options:)` or `broadcastFile(sourceURL, options:)` for multi-peer transfers. Large transfers automatically stripe across active USB and paired Wi-Fi links (including dynamic cable join) and resume from verified checkpoints after interruption. Inspect per-path throughput and ranges via `FileProgress.byPath`, `FileProgress.segments`, and `FileProgress.resumedBytes`.

See [Swift file transfers](https://connekt.mobra.dev/sdks/ios#send-and-receive-files), [Multipath and resume](https://connekt.mobra.dev/file-transfer#multipath-and-resume), and [Progress and segments](https://connekt.mobra.dev/file-transfer#progress-and-segments).

### Storage, permissions and WebViews

- **App storage** needs no Photos or document-picker permission. Request PhotoKit access separately if exporting to Photos. USB works without Local Network permission.
- **External files** require system-granted access; keep any security-scoped URL access active through the entire transfer. Saving requires a writable parent folder for atomic staging. If a picker grants access to only a single document, save privately first and export via the system picker.
- **WKWebView** pages use Web Client storage and cannot read the native inbox directly. Receive native files in Swift and expose specific approved files to trusted pages.

See [Storage, permissions and WebViews](https://connekt.mobra.dev/guide/storage-and-webviews).

## Custom transports

Implement `ConnektFrameConnection` (`Sendable`) when your driver owns a reliable two-way connection. Deliver one complete Connekt frame per `onFrame` call, preserve write order, invoke each write completion once, and make `close()` unblock pending reads and writes.

`attachTransport` requires a started, unpaired session configured with `config.pairing = PairingConfig(mode: .optional)` and default `config.transports` (`nil`, with no explicit USB/LAN policy). Custom transports cannot claim a wired USB identity.

```swift
import ConnektClient

let client = ConnektClient { config in
    config.pairing = PairingConfig(mode: .optional)
}
client.start()

// `radio` is an open driver implementing ConnektFrameConnection:
let link = try client.attachTransport(radio, name: "bluetooth", physicalGroup: "radio-A")
let reply = try await client.channel("echo").request("hello")

// Detach when no longer needed:
link.cancel()
```

Drivers that share the same physical radio or bandwidth bottleneck should use the same `physicalGroup` label so multipath scheduling accounts for shared capacity. Re-attach a newly opened connection whenever your driver reconnects.
