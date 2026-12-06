# iOS & macOS SDK (SwiftPM)

Connect an iPhone running iOS 15+ over USB or Wi-Fi. On macOS 13+, use the Hub's network address.

## Install

In Xcode, choose **File → Add Package Dependencies…**, enter `https://github.com/K0ST/Connekt.git` and add the `Connekt` product to your debug target. For Swift Package Manager, add these entries to `Package.swift`.

```swift
dependencies: [
    .package(url: "https://github.com/K0ST/Connekt.git", from: "0.2.0")
],
targets: [
    .target(name: "MyApp", dependencies: [
        .product(name: "Connekt", package: "Connekt")
    ])
]
```

Use [ConnektNoOp](/guide/no-op) to disable Connekt in release builds.

## Connect

Start [your desktop tool](/guide/getting-started) or [the demo Hub](/guide/demos#build-run). Choose one setup below and call `Connekt.start` once when your app launches.

### iPhone over USB

Unlock your iPhone, plug it in and trust the computer if prompted. USB needs no Local Network permission.

```swift
import Connekt

Connekt.start()
```

### macOS

For a Hub running on the same Mac, use the local address below. For another computer, replace `127.0.0.1` with its local IP address and [allow local network access](#local-network-and-info-plist).

```swift
import Connekt

Connekt.start { config in
    config.enableUsb = false
    config.enableLan = true
    config.enableLanDiscovery = false
    config.lanServerUrl = "ws://127.0.0.1:9527/ws"
}
```

## Get your first reply

For this example, use the [demo Hub](/guide/demos#build-run). Open [the Web Debugger](http://127.0.0.1:9527/) on the computer and click **Enable demo replies**. Keep the tab open. When your app appears, run this from a button action.

```swift
Task {
    do {
        let reply = try await Connekt.channel("echo").request("ping")
        print(reply.text)
    } catch {
        print("Request failed:", error)
    }
}
```

Look for `pc-echo:ping` in the Xcode console. If you get `NO_HANDLER`, check **Enable demo replies**.

## Requests (RPC)

Use `request` for the computer and `requestTo` for a specific app or browser tab.

```swift
func pingPeer(_ peerId: String) async throws -> String {
    let reply = try await Connekt.channel("echo")
        .requestTo(peerId, "ping", timeoutMs: 3_000)
    return reply.text
}
```

To **answer** requests in your app, register a handler once after startup. Keep the subscription and call `cancel()` when you stop listening.

```swift
let replies = Connekt.channel("echo").onRequest { $0.payload }
```

## Messages

Use `Connekt.stateStream` to observe the connection and `Connekt.peersStream` to follow changes to the device list. To choose a recipient now, filter the current list.

```swift
let readyPeers = Connekt.peers.filter {
    $0.peerId != Connekt.peerId && !$0.transports.isEmpty
}

let chat = Connekt.channel("chat")
let messages = chat.onMessage { print($0.src, $0.text) }

func sendExamples(to peerId: String) async throws {
    try await chat.send("hello computer")
    try await chat.sendTo(peerId, "hello app")
    try await chat.broadcast("hello everyone")
}
```

For a quick update, `chat.post("ready")` returns immediately. A return value of `true` means the SDK accepted the message. Use a request when you need a reply.

## File streams

On the computer, open **Apps → File Drop** in the Web Debugger. Call `try await upload(fileURL)` to send a local file there.

```swift
import Foundation

func upload(_ fileURL: URL) async throws {
    let out = try await Connekt.channel("file_drop").openStream(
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

To receive a file, register a handler before sending from the computer. Choose a writable destination. The SDK replaces it only after the transfer finishes.

```swift
func receiveFile(at destination: URL) -> Subscription {
    Connekt.channel("file_drop").onStream { stream in
        do {
            let bytes = try await stream.readTo(fileURL: destination)
            print("Saved", bytes, "bytes")
        } catch {
            print("File transfer failed:", error)
        }
    }
}
```

## Local Network and Info.plist

To keep an iPhone connected when you unplug, use this startup code in place of the USB-only call. Put both devices on the same Wi-Fi network.

```swift
Connekt.start { config in
    config.enableLan = true
}
```

Add these entries to your app's `Info.plist` for local Wi-Fi discovery. For a fixed address with discovery disabled, omit `NSBonjourServices`.

```xml
<key>NSLocalNetworkUsageDescription</key>
<string>Connect to your computer for debugging.</string>
<key>NSBonjourServices</key>
<array><string>_connekt._tcp</string></array>
<key>NSAppTransportSecurity</key>
<dict><key>NSAllowsLocalNetworking</key><true/></dict>
```

Allow Local Network access when prompted. Wait until the Hub shows both USB and Wi-Fi before unplugging. See [connection recovery](/guide/architecture).

## Stop

When your app is done using Connekt, stop it with `Connekt.stop()`.
