# iOS & macOS Client SDK (SwiftPM)

Your Swift app is a Client, even on a Mac. It connects to a Hub created by a desktop app. Use USB or Wi-Fi on iOS 15+ and a WebSocket address on macOS 13+.

## Install

In Xcode, choose **File → Add Package Dependencies…**, enter `https://github.com/K0ST/Connekt.git` and add the `ConnektClient` product to your debug target. For Swift Package Manager, add these entries to `Package.swift`.

```swift
dependencies: [
    .package(url: "https://github.com/K0ST/Connekt.git", from: "0.3.0")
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

Unlock your iPhone, plug it in and trust the computer if prompted. USB needs no Local Network permission.

```swift
import ConnektClient

ConnektClient.start()
```

### macOS

Call `connectToHub` with the `hub.url` printed by the Hub on this Mac. The port can change each time the Hub starts. For another computer, use the address it shares over Wi-Fi and [allow local network access](#local-network-and-info-plist).

```swift
import ConnektClient

func connectToHub(_ url: String) {
    ConnektClient.start { config in
        config.enableUsb = false
        config.enableLan = true
        config.enableLanDiscovery = false
        config.lanServerUrl = url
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

## Messages

Use `ConnektClient.stateStream` to observe the connection and `ConnektClient.peersStream` to follow changes to the device list. To choose a recipient now, filter the current list.

```swift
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

For a quick update, `chat.post("ready")` returns immediately. A return value of `true` means the SDK accepted the message. Use a request when you need a reply.

## File streams

Register the [file receiver on the Hub](/sdks/typescript#receive-files). Call `try await upload(fileURL)` to send a local file on the same `files` channel. For the [File Drop demo](/guide/demos#build-run), use `file_drop` instead.

```swift
import Foundation

func upload(_ fileURL: URL) async throws {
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

To receive a file, register a handler before sending from the computer. Choose a writable destination. The SDK replaces it only after the transfer finishes.

```swift
func receiveFile(at destination: URL) -> Subscription {
    ConnektClient.channel("files").onStream { stream in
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

Connect both devices to the same trusted network and enable Wi-Fi on the Hub. In Node.js use `ConnektHub.create({ wifi: true })`. On iPhone, replace the USB-only startup call with the following.

```swift
ConnektClient.start { config in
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

Allow Local Network access when prompted. Before unplugging, check that the connected state in `ConnektClient.state` lists both USB and Wi-Fi in `allTransports`. See [connection recovery](/guide/architecture).

## Stop

When your app is done using Connekt, stop it with `ConnektClient.stop()`.
