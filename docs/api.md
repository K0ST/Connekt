# API Reference

Use a **message** to send an update, a **request** to get a reply, a **stream** to send live bytes such as [video](./guide/video-stream.md), or a **[file transfer](./file-transfer.md)** when each recipient must accept, verify the SHA-256 digest and confirm the save. Both sides must use the same channel name. See [Getting Started](/guide/getting-started) for a working example and [Storage and WebViews](./guide/storage-and-webviews.md) for platform permissions.

## Packages (`v0.4.0`)

### Hub SDKs

The desktop app creates the Hub and chooses which Clients to contact.

| Guide | Package | Registry |
| :--- | :--- | :--- |
| [Node.js or Electron main process](/sdks/typescript) | `@connekt/hub` | npm |
| [Python 3.9+](/sdks/python) | `connekt-hub` | PyPI |
| [Rust](/sdks/rust) | `connekt-hub` | crates.io |

### Client SDKs

Each app or page connects to a running Hub. In Electron, pass the main process's `hub.url` to the renderer.

| Guide | Package | Registry |
| :--- | :--- | :--- |
| [Web or Electron renderer](/sdks/web) | `@connekt/client` | npm |
| [Android](/sdks/android) | `dev.mobra:connekt-client` | Maven Central |
| [iOS / macOS](/sdks/ios) | `ConnektClient` | SwiftPM |

For debug-only integrations, see [how to use `connekt-client-no-op` or `ConnektClientNoOp` in release builds](/guide/no-op).

## IDs & targeting

From a Client, `channel.request("ping")` asks the Hub for a reply. From the Hub, choose the Client you want to reach.

- **Node.js and Python** — Choose from `hub.clients` or wait for a match with [`waitForClient()`](/sdks/typescript#choose-a-client) or [`wait_for_client()`](/sdks/python#talk-to-a-client). Call `client.channel("echo").request("ping")` on that Client, or use `client.id` to address it by ID.
- **Rust** — Choose a `peer_id` from [`hub.list_peers().await`](/sdks/rust#send-to-a-client). An empty `transports` list means the Client is currently unreachable.

| ID | When to use it |
| :--- | :--- |
| `peer_id` (`peerId`) | Send to a specific app or tab. |
| `device_id` | Group apps or tabs for display. Always send to a `peer_id`. |
| `app_id` | Keep [different products on separate Hubs](/control-api#separate-products). |

### Delivery rules {#delivery-rules-pc-phone-a-phone-b-connected}

In this example, two Clients (A and B) share a Hub. Each Client can be a phone app, a desktop app or a browser tab.

| Call | Sender | Recipients |
| :--- | :--- | :--- |
| `send(data)` / `post(data)` / `request(data)` | Client A | Hub |
| `sendTo(peerB, data)` | Client A or Hub | Client B |
| `sendTo([peerA, peerB], data)` | Hub | Both Clients |
| `broadcast(data)` | Client A | Hub and Client B |
| `broadcast(data)` | Hub | Both Clients |
| `requestTo(peerB, data)` | Client A or Hub | Client B replies to the sender |

A broadcast reaches all other online participants. Use a nonempty list of peer IDs for a group message. Including `"*"` broadcasts to everyone else.

## What success & failure mean

**A successful send does not confirm that the recipient handled the message.** Use a request for actions that need confirmation, and have the recipient reply after completing the action.

| Operation | What success means |
| :--- | :--- |
| `post` / `postTo` | The local SDK accepted the message. A return value of `false` means it did not. |
| `send` / `sendTo` / `broadcast` from a Client | The SDK queued the message locally. The destination may already be offline. |
| `sendTo` / `broadcast` from a Hub SDK | The return value counts the Clients the Hub queued the message for. A single offline target can raise `PEER_OFFLINE`. A group send can succeed with a count of `0`. |
| `request` / `requestTo` | One recipient replied. Check the reply for the result. |
| Closing a stream | The sender finished submitting data. Use a verified file transfer or an explicit application reply when you need save confirmation. |
| Sending a file | A `FileReceipt` confirms the receiver checked the size and SHA-256 digest and committed the file. For a group, inspect each `FileResult.status`. If a save is `unconfirmed`, verify on the recipient before retrying. |

## Shared types & errors

- **Targets:** `Target.PC` / `Target.ALL` (JS, Python, Android), `Target.pc` / `Target.all` (Swift), `PEER_PC` / `PEER_BROADCAST` (Rust).
- **Payloads:** Read a `Payload` via `.text` or `.bytes`. JS/TS (`Payload.json(value)` / `payload.json()`, `Payload.EMPTY`), Python (`Payload.json(value)` / `payload.json()`, `Payload.EMPTY`), Swift (`Payload.json(value)` / `payload.json(Type.self)`, `Payload.empty`), and Android (`payload.jsonObject()` / `payload.jsonArray()`, `Payload.EMPTY`) provide built-in helpers. Rust uses `bytes::Bytes`.
- **Subscriptions:** Call `cancel()` on a `Subscription` to stop listening (in Python, `Subscription` also works as a `with` context manager). In Rust, call `clear_message_handlers`, `remove_request_handler`, `remove_stream_handler`, or `remove_file_handler` on `ConnektHub` or `ChannelHandle`.
- **File progress:** `FileProgress` carries `peerId`/`peer_id`, `stage` (`queued` -> `sending` -> `confirming` -> `saved`, with `sending` used for active transfer in both send and receive directions), `bytes`, optional `totalBytes`/`total_bytes`, `resumedBytes`/`resumed_bytes`, `byPath`/`by_path` (`PathTransferStats`), `segments` (`FileSegment` objects `{ start, end, transport, state }`), and `cancel()`.

### Error codes

| Code | Scope | Meaning & what to do |
| :--- | :--- | :--- |
| `PEER_OFFLINE` | All SDKs | Target app/tab is offline or not connected. Refresh peer list and retry when online. |
| `TIMEOUT` | All SDKs | Operation or inactivity deadline expired. Check whether the action ran before retrying. |
| `NO_HANDLER` | All SDKs | No request or stream handler is registered on that channel at the destination. |
| `HANDLER_ERROR` | All SDKs | The remote handler threw or returned an error. Inspect the receiving app's logs. |
| `INVALID_REQUEST` | All SDKs | Bad arguments, invalid target/file name/ID, metadata > 8 KiB, or incompatible config (e.g. custom transport with explicit `transports` policy). |
| `INTERNAL_ERROR` | All SDKs | Unexpected SDK or Hub internal failure. |
| `HUB_CLOSED` | Node.js, Python, Rust (`ConnektError::Closed`) | Hub shut down or disconnected while an operation (such as `waitForClient`) was in progress. |
| `STREAM_REJECTED` | All SDKs (JS file API also normalizes to `REJECTED`) | Receiver explicitly rejected the stream or file offer before transfer. |
| `STREAM_CANCELLED` | All SDKs (JS file API also normalizes to `CANCELLED`) | Sender or receiver cancelled the stream or file transfer mid-flight. |
| `QUEUE_FULL` | File transfers | Global file queue (64 waiting targets) is full, or another receiver holds an active lease on the same resume checkpoint. Retry later. |
| `CONFIRMATION_UNKNOWN` | File transfers | Final commit reply was lost after bytes were sent (`status: "unconfirmed"`). Check the recipient before resending. |
| `PERMISSION_DENIED` | File transfers | OS or browser denied read/write permission to the chosen file or directory. |
| `INSUFFICIENT_STORAGE` | File transfers | Disk space full or browser storage quota exceeded. Free space and retry. |
| `DESTINATION_UNAVAILABLE` | File transfers | Target directory missing, exact destination path already exists, or file handle/checkpoint lock unavailable. |
| `STORAGE_UNSUPPORTED` | File transfers | Destination or browser context cannot publish atomically or lacks OPFS/File System Access (use `saveAsBlob()` on Web). |
| `FILE_ERROR` | File transfers | Source file changed mid-transfer, SHA-256 mismatch, or general file I/O failure. |
| `UNAUTHORIZED` / `FORBIDDEN` | Control API | Missing/invalid Bearer token (`401`), remote control disabled, loopback-only route, or disallowed browser `Origin` (`403`). |
| `APP_ID_MISMATCH` | Control API / Wire | Client `appId` does not match the Hub's `appId` (`409` on HTTP Control API). |
| `PAIRING_REQUIRED` / `TLS_REQUIRED` | Handshake (`connection_error`) | Non-loopback LAN or previously paired peer connected without a valid paired TLS credential, or sent a `pairing_token` over plaintext `ws://`. |
| `NO_COMMON_TRANSPORT` / `TRANSPORT_NOT_ALLOWED` / `USB_NOT_VERIFIED` / `POLICY_MISMATCH` / `INVALID_CONNECTION_POLICY` | Handshake (`connection_error`) | Hub and Client connection policies disagree, USB cable verification failed, or policy changed across reconnect/relay. |

## Cross-platform reference matrix

In the tables below, `ch` is a channel, `id` is a Client `peer_id`, `meta` is a string map, `t` is a Rust `Duration`, and `handle` / `receive` are your callbacks.

### Desktop Hub SDKs

| Operation | Node.js / Electron main (`@connekt/hub`) | Python (`connekt-hub`) | Rust (`connekt-hub`) |
| :--- | :--- | :--- | :--- |
| Create (defaults) | `await ConnektHub.create()` | `with ConnektHub.create() as hub:` | `ConnektHub::create().await?` |
| Configure policy / pairing / USB | `ConnektHub.create({ appId, transports, pairing, androidUsb })` | `ConnektHub.create(app_id=..., transports=..., pairing=..., android_usb=...)` | `ConnektHub::configure().with_app_id(...).with_transports(...).with_pairing(...).with_android_usb(...).start().await?` |
| Local / LAN / Paired URLs | `hub.url`, `hub.lanUrls`, `hub.pairedLanUrls` | `hub.url`, `hub.lan_urls`, `hub.paired_lan_urls` | `hub.lan_ws_urls().await`, `hub.paired_lan_urls()` |
| List / wait for Clients | `hub.clients`, `await hub.waitForClient(...)` | `hub.clients`, `hub.wait_for_client(...)` | `hub.list_peers().await`, `hub.get_peer(id).await` |
| Inspect connection paths | `client.connection.paths` | `client.connection.paths` | `peer.connection.paths` |
| Wireless pairing (code / approval) | `await hub.createPairingCode(...)`, `hub.onPairingRequest(...)` | `hub.create_pairing_code(...)`, `hub.on_pairing_request(...)` | `hub.create_pairing_code(...)`, `hub.on_pairing_request(...)` |
| Manage paired clients | `await hub.listPairedClients()`, `await hub.forgetClient(id)` | `hub.list_paired_clients()`, `hub.forget_client(id)` | `hub.paired_peers()`, `hub.forget_peer(id)` |
| Android USB AOA selection | `await hub.listAndroidUsbDevices()`, `await hub.connectAndroidUsb(devId)` | `hub.list_android_usb_devices()`, `hub.connect_android_usb(dev_id)` | `hub.android_usb_devices().await?`, `hub.connect_android_usb(dev_id).await?` |
| Custom transport | — | — | `ConnektHub::builder().with_transport(custom)` (`Transport::physical_group()`) |
| Channel | `hub.channel("x")` or `client.channel("x")` | `hub.channel("x")` or `client.channel("x")` | `hub.channel("x")` |
| Send / broadcast | `await ch.sendTo(id, "hi")`, `await ch.broadcast("hi")` | `ch.send_to(id, "hi")`, `ch.broadcast("hi")` | `ch.send_to(id, "hi").await?`, `ch.broadcast("hi").await?` |
| Request a reply | `await ch.requestTo(id, "ping")` | `ch.request_to(id, "ping")` | `ch.request_to(id, "ping", t).await?` |
| On message / request | `ch.onMessage(handle)`, `ch.onRequest(r => r.payload)` | `ch.on_message(handle)`, `ch.on_request(lambda r: r.payload)` | `ch.on_message(handle).await`, `ch.on_request(\|r\| async move { Ok(r.payload) }).await` |
| Remove handlers | `sub.cancel()` | `sub.cancel()` or `with sub:` | `ch.clear_message_handlers().await`, `ch.remove_request_handler().await`, `ch.remove_stream_handler().await`, `ch.remove_file_handler().await` |
| Open / receive raw stream | `ch.openStream(id, meta)`, `ch.onStream(receive)` | `ch.open_stream(id, meta)`, `ch.on_stream(receive)` | `ch.open_stream(id, meta).await?`, `ch.on_stream(receive).await` |
| Send verified file | `await ch.sendFileTo(id, path, { maxBytesPerSec })` / `client.channel("x").sendFile(path)` | `ch.send_file_to(id, path, max_bytes_per_sec=...)` / `client.channel("x").send_file(path)` | `ch.send_file_to_with(id, path, opts).await?` / `ch.broadcast_file(path).await?` |
| Receive verified file | `ch.onFile(f => f.saveTo(dir, opts))` | `ch.on_file(lambda f: f.save_to(dir, ...))` | `ch.on_file(\|f\| async move { f.save_to(dir).await }).await?` / `f.save_as(path).await` |
| Stop or close | `await hub.close()` | Exit `with` block or `hub.close()` | `hub.close().await` |

### Client SDKs {#phones-and-browsers}

The Swift connection below uses USB on iPhone. [On macOS, start with the Hub URL](/sdks/ios#macos). The same channel calls work on both platforms.

| Operation | Android (Kotlin) | iOS / macOS (Swift) | Browser (TypeScript / JS) |
| :--- | :--- | :--- | :--- |
| Connect / configure | Auto-init or `ConnektClient.init(ctx) { ... }` | `ConnektClient.start()` or `ConnektClient { ... }` | `await ConnektClient.connect({ lan: { url } })` |
| Connection policy & metrics | `transports = listOf(...)`, `ConnektClient.connection.paths`, `onConnectionChanged` | `config.transports = [...]`, `client.connection.paths`, `connectionStream` / `onConnectionChanged` | `client.connection`, `client.onConnectionChanged(...)` |
| Wireless pairing | `discoverHubs()`, `pairWithCode(...)`, `requestPairing(...)` | `discoverHubs()`, `pairWithCode(...)`, `requestPairing(...)` | — (uses Hub URL + optional LAN or loopback) |
| Saved Hubs | `transports.pairedHubIds()`, `transports.forgetHub(id)` | `transports.pairedHubIds()`, `transports.forgetHub(id)` | — |
| Android USB AOA | `usb { mode = UsbMode.AUTO; accessory = UsbAccessoryIdentity(...) }` | — | — |
| Custom transport | `StreamTransportClient` (`physicalGroup`) via `extraTransports` | `client.attachTransport(conn, name:, physicalGroup:)` | `advanced.transportAdapter` |
| Channel | `ConnektClient.channel("x")` | `ConnektClient.channel("x")` | `client.channel("x")` |
| Send / post / broadcast | `ch.send("hi")`, `ch.postTo(id, "hi")`, `ch.sendTo(id, "hi")`, `ch.broadcast("hi")` | `try await ch.send("hi")`, `ch.postTo(id, "hi")`, `try await ch.sendTo(id, "hi")`, `try await ch.broadcast("hi")` | `await ch.send("hi")`, `ch.postTo(id, "hi")`, `await ch.sendTo(id, "hi")`, `await ch.broadcast("hi")` |
| Ask Hub / another Client | `ch.request("ping")`, `ch.requestTo(id, "ping")` | `try await ch.request("ping")`, `try await ch.requestTo(id, "ping")` | `await ch.request("ping")`, `await ch.requestTo(id, "ping")` |
| On message / request | `ch.onMessage { handle(it) }`, `ch.onRequest { it.payload }` | `ch.onMessage(handle)`, `ch.onRequest { $0.payload }` | `ch.onMessage(handle)`, `ch.onRequest(r => r.payload)` |
| Open / receive raw stream | `ch.openStream(id, meta)`, `ch.onStream { receive(it) }` | `try await ch.openStream(to: id, meta: meta)`, `ch.onStream(receive)` | `ch.openStream(id, meta)`, `ch.onStream(receive)` |
| Send verified file | `ch.sendFile(fileOrUri, FileSendOptions(maxBytesPerSec = ...))` / `sendFileTo` / `broadcastFile` | `try await ch.sendFile(url, options: .init(maxBytesPerSec: ...))` / `sendFileTo` / `broadcastFile` | `await ch.sendFile(fileOrBlob, { maxBytesPerSec })` / `sendFileTo` / `broadcastFile` |
| Receive verified file | `ch.onFile { it.save() }` (`saveTo`, `saveAs`, `saveAtomically`, `saveToAtomically`, `saveAsAtomically`) | `ch.onFile { _ = try await $0.save() }` (`saveTo`, `saveAs`) | `ch.onFile(f => f.save())` (`saveTo`, `saveAs`, `saveAsBlob`) |
| Disconnect | `ConnektClient.stop()` | `ConnektClient.stop()` | `client.disconnect()` |
