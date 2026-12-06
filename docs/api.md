# API Reference

Use a **message** to send an update, a **request** to get a reply, or a **stream** to transfer a file. Both sides must use the same channel name. See [Getting Started](/guide/getting-started) for a working example.

## Packages (`v0.2.0`)

| Guide | Package | Registry |
| :--- | :--- | :--- |
| [Android](/sdks/android) | `dev.mobra.connekt:connekt-sdk` · `connekt-sdk-no-op` | Maven Central |
| [iOS / macOS](/sdks/ios) | `Connekt` · `ConnektNoOp` | SwiftPM |
| [TypeScript & Web](/sdks/typescript) | `@connekt/client` for PC · `@connekt/client/peer` for browsers | npm |
| [Python 3.9+](/sdks/python) | `connekt` | PyPI |
| [Rust](/sdks/rust) | `connekt-core` | crates.io |
| [Standalone Hub](/control-api) | `connekt-hub` · `connekt-hub-headless` | GitHub Releases |

## IDs & targeting

A **peer** is one connected app or browser tab. Choose an online peer from the list and copy its `peer_id` exactly. An empty `transports` list means the peer is reconnecting.

| ID | When to use it |
| :--- | :--- |
| `peer_id` (`peerId`) | Send to a specific app or tab. |
| `device_id` | Group apps or tabs for display. Always send to a `peer_id`. |
| `app_id` | Keep [different products on separate Hubs](/control-api#separate-products). |

### Delivery rules (PC, Phone A, Phone B connected)

| Call | Sender | Recipients |
| :--- | :--- | :--- |
| `send(data)` / `post(data)` / `request(data)` | Phone A | PC |
| `sendTo(peerB, data)` | Phone A or PC | Phone B |
| `sendTo([peerA, peerB], data)` | PC | Both phones |
| `broadcast(data)` | Phone A | PC and Phone B |
| `broadcast(data)` | PC | Both phones |
| `requestTo(peerB, data)` | Phone A or PC | Phone B replies to the sender |

Browser peers use the same calls as phones. A broadcast reaches all other online participants. Use a nonempty list of peer IDs for a group message. Including `"*"` broadcasts to everyone else.

## What success & failure mean

**A successful send does not confirm that the recipient handled the message.** Use a request for actions that need confirmation, and have the recipient reply after completing the action.

| Operation | What success means |
| :--- | :--- |
| `post` / `postTo` | The local SDK accepted the message. A return value of `false` means it did not. |
| `send` / `sendTo` / `broadcast` on a phone or in a browser | The SDK queued the message locally. The destination may already be offline. |
| `sendTo` / `broadcast` from a PC SDK | The return value counts the peers the Hub queued the message for. A single offline target can raise `PEER_OFFLINE`. A group send can succeed with a count of `0`. |
| `request` / `requestTo` | One recipient replied. Check the reply for the result. |
| Closing a stream | The sender finished submitting data. To confirm a file was saved, have the receiver send a message after saving it. |

## Shared types & errors

- Use `Target.PC` for the computer and `Target.ALL` for a broadcast. Swift uses `Target.pc` and `Target.all`.
- Read a `Payload` as `.text` or `.bytes`. JavaScript and Python also offer `.json()`. Rust uses `bytes::Bytes`.
- Call `cancel()` on a subscription to stop listening. In Rust, use `clear_message_handlers`, `remove_request_handler`, or `remove_stream_handler` on the Hub.

| Error | What to check |
| :--- | :--- |
| `PEER_OFFLINE` | Refresh the peer list and choose an online app or tab. |
| `NO_HANDLER` | Register a receiver on the same channel before sending. |
| `HANDLER_ERROR` | Check the receiving app's logs. |
| `TIMEOUT` | Check whether the action already ran before retrying. |
| `INVALID_REQUEST` | Check the recipient, message size and arguments. |
| `STREAM_REJECTED` / `STREAM_CANCELLED` | Check the reason before starting a new transfer. |
| `UNAUTHORIZED` / `FORBIDDEN` / `APP_ID_MISMATCH` | Check the [Hub URL, credentials and app ID](/control-api). |

## Cross-platform reference matrix

In the examples, `ch` is a channel, `id` is a peer ID, `meta` describes the file, and `t` is a Rust `Duration`. Use your own functions for `handle` and `receive`.

### Phones and browsers

| Operation | Android (Kotlin) | iOS (Swift) | Browser (TypeScript) |
| :--- | :--- | :--- | :--- |
| Connect | Automatic | `Connekt.start()` | `await Connekt.connect()` |
| Channel | `Connekt.channel("x")` | `Connekt.channel("x")` | `Connekt.channel("x")` |
| Send to PC | `ch.send("hi")` | `try await ch.send("hi")` | `await ch.send("hi")` |
| Try sending immediately | `ch.postTo(id, "hi")` | `ch.postTo(id, "hi")` | `ch.postTo(id, "hi")` |
| Send to peer or list | `ch.sendTo(id, "hi")` | `try await ch.sendTo(id, "hi")` | `await ch.sendTo(id, "hi")` |
| Broadcast | `ch.broadcast("hi")` | `try await ch.broadcast("hi")` | `await ch.broadcast("hi")` |
| Request | `ch.requestTo(id, "ping")` | `try await ch.requestTo(id, "ping")` | `await ch.requestTo(id, "ping")` |
| On message | `ch.onMessage { handle(it) }` | `ch.onMessage(handle)` | `ch.onMessage(handle)` |
| Echo a request | `ch.onRequest { it.payload }` | `ch.onRequest { $0.payload }` | `ch.onRequest(r => r.payload)` |
| Open stream | `ch.openStream(id, meta)` | `try await ch.openStream(to: id, meta: meta)` | `ch.openStream(id, meta)` |
| On stream | `ch.onStream { receive(it) }` | `ch.onStream(receive)` | `ch.onStream(receive)` |
| Disconnect | `Connekt.stop()` | `Connekt.stop()` | `Connekt.disconnect()` |

### PC clients and embedded Rust Hub

| Operation | TypeScript | Python | Rust |
| :--- | :--- | :--- | :--- |
| Connect or start | `const c = await ConnektClient.connect()` | `with ConnektClient(url) as c:` | [Start an embedded Hub](/sdks/rust#install) |
| Channel | `c.channel("x")` | `c.channel("x")` | `hub.channel("x")` |
| Send to peer or list | `await ch.sendTo(id, "hi")` | `ch.send_to(id, "hi")` | `ch.send_to(id, "hi").await?` |
| Broadcast | `await ch.broadcast("hi")` | `ch.broadcast("hi")` | `ch.broadcast("hi").await?` |
| Request | `await ch.requestTo(id, "ping")` | `ch.request_to(id, "ping")` | `ch.request_to(id, "ping", t).await?` |
| On message | `ch.onMessage(handle)` | `ch.on_message(handle)` | `ch.on_message(handle).await` |
| Echo a request | `ch.onRequest(r => r.payload)` | `ch.on_request(lambda r: r.payload)` | `ch.on_request(\|r\| async move { Ok(r.payload) }).await` |
| Open stream | `ch.openStream(id, meta)` | `ch.open_stream(id, meta)` | `ch.open_stream(id, meta).await?` |
| On stream | `ch.onStream(receive)` | `ch.on_stream(receive)` | `ch.on_stream(receive).await` |
| Stop or close | `c.close()` | `c.close()` | `hub.shutdown_and_wait(t).await` |
