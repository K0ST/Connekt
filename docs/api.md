# API Reference

Use a **message** to send an update, a **request** to get a reply, or a **stream** to transfer a file. Both sides must use the same channel name. See [Getting Started](/guide/getting-started) for a working example.

## Packages (`v0.3.0`)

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

- **Node.js and Python** — Choose from `hub.clients` or wait for a match with [`waitForClient()`](/sdks/typescript#choose-a-client) or [`wait_for_client()`](/sdks/python#talk-to-a-client). Call `client.channel("echo").request("ping")` on that Client, or use its `client.id` to address it by ID.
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
| Closing a stream | The sender finished submitting data. To confirm a file was saved, have the receiver send a message after saving it. |

## Shared types & errors

- Use `Target.PC` for the Hub and `Target.ALL` for a broadcast. Swift uses `Target.pc` and `Target.all`.
- Read a `Payload` as `.text` or `.bytes`. JavaScript and Python also offer `.json()`. Rust uses `bytes::Bytes`.
- Call `cancel()` on a subscription to stop listening. In Rust, use `clear_message_handlers`, `remove_request_handler`, or `remove_stream_handler` on the Hub.

| Error | What to check |
| :--- | :--- |
| `PEER_OFFLINE` | Refresh the Client list and choose an online app or tab. |
| `NO_HANDLER` | Register a receiver on the same channel before sending. |
| `HANDLER_ERROR` | Check the receiving app's logs. |
| `TIMEOUT` | Check whether the action already ran before retrying. |
| `INVALID_REQUEST` | Check the recipient, message size and arguments. |
| `STREAM_REJECTED` / `STREAM_CANCELLED` | Check the reason before starting a new transfer. |
| `UNAUTHORIZED` / `FORBIDDEN` / `APP_ID_MISMATCH` | Check the [Hub URL, credentials and app ID](/control-api). |

## Cross-platform reference matrix

In the examples, `ch` is a channel, `id` is a Client address (`peer_id`), `meta` describes the file, and `t` is a Rust `Duration`. Use your own functions for `handle` and `receive`.

### Desktop Hub SDKs

| Operation | Node.js / Electron main | Python | Rust |
| :--- | :--- | :--- | :--- |
| Create | `const hub = await ConnektHub.create()` | `with ConnektHub.create() as hub:` | `let hub = ConnektHub::create().await?;` |
| List Clients | `hub.clients` | `hub.clients` | `hub.list_peers().await` |
| Channel | `hub.channel("x")` | `hub.channel("x")` | `hub.channel("x")` |
| Send to a Client or group | `await ch.sendTo(id, "hi")` | `ch.send_to(id, "hi")` | `ch.send_to(id, "hi").await?` |
| Broadcast | `await ch.broadcast("hi")` | `ch.broadcast("hi")` | `ch.broadcast("hi").await?` |
| Request a reply | `await ch.requestTo(id, "ping")` | `ch.request_to(id, "ping")` | `ch.request_to(id, "ping", t).await?` |
| On message | `ch.onMessage(handle)` | `ch.on_message(handle)` | `ch.on_message(handle).await` |
| Echo a request | `ch.onRequest(r => r.payload)` | `ch.on_request(lambda r: r.payload)` | `ch.on_request(\|r\| async move { Ok(r.payload) }).await` |
| Open stream | `ch.openStream(id, meta)` | `ch.open_stream(id, meta)` | `ch.open_stream(id, meta).await?` |
| On stream | `ch.onStream(receive)` | `ch.on_stream(receive)` | `ch.on_stream(receive).await` |
| Stop or close | `await hub.close()` | Exit the `with` block | `hub.close().await` |

### Client SDKs {#phones-and-browsers}

The Swift connection below uses USB on iPhone. [On macOS, start with the Hub URL](/sdks/ios#macos). The same channel calls work on both platforms.

| Operation | Android (Kotlin) | iOS / macOS (Swift) | Browser (TypeScript) |
| :--- | :--- | :--- | :--- |
| Connect | Automatic | `ConnektClient.start()` | `const client = await ConnektClient.connect({ url })` |
| Channel | `ConnektClient.channel("x")` | `ConnektClient.channel("x")` | `client.channel("x")` |
| Send to Hub | `ch.send("hi")` | `try await ch.send("hi")` | `await ch.send("hi")` |
| Try sending immediately | `ch.postTo(id, "hi")` | `ch.postTo(id, "hi")` | `ch.postTo(id, "hi")` |
| Send to a Client or group | `ch.sendTo(id, "hi")` | `try await ch.sendTo(id, "hi")` | `await ch.sendTo(id, "hi")` |
| Broadcast | `ch.broadcast("hi")` | `try await ch.broadcast("hi")` | `await ch.broadcast("hi")` |
| Ask the Hub | `ch.request("ping")` | `try await ch.request("ping")` | `await ch.request("ping")` |
| Ask another Client | `ch.requestTo(id, "ping")` | `try await ch.requestTo(id, "ping")` | `await ch.requestTo(id, "ping")` |
| On message | `ch.onMessage { handle(it) }` | `ch.onMessage(handle)` | `ch.onMessage(handle)` |
| Echo a request | `ch.onRequest { it.payload }` | `ch.onRequest { $0.payload }` | `ch.onRequest(r => r.payload)` |
| Open stream | `ch.openStream(id, meta)` | `try await ch.openStream(to: id, meta: meta)` | `ch.openStream(id, meta)` |
| On stream | `ch.onStream { receive(it) }` | `ch.onStream(receive)` | `ch.onStream(receive)` |
| Disconnect | `ConnektClient.stop()` | `ConnektClient.stop()` | `client.disconnect()` |
