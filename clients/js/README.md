# `@connekt/client` (TypeScript / Node / Electron / Browser)

Use this package to control a running Hub, start a Hub from Node.js, or connect a browser as a device. The package has no runtime dependencies.

## Install the current checkout

These examples use the channel API from this checkout. The npm release `0.1.0` predates it. Use Node.js 22.13+ to build the SDK. Replace the two example directories with your local paths.

```bash
cd /path/to/Connekt
make build-js
cargo build --manifest-path server/Cargo.toml -p connekt-hub
export CONNEKT_HUB="$PWD/server/target/debug/connekt-hub"

cd /path/to/your-app
npm install /path/to/Connekt/clients/js
```

If you already have a matching Hub, skip the Cargo build and set `CONNEKT_HUB` to its executable path. The built SDK runs on Node.js 22.6+ and in modern browsers.

## Choose a destination

PC and browser channels both take the destination first.

| Operation | Channel method |
| --- | --- |
| Send to one peer or a list of peer IDs | `sendTo(to, data)` |
| Send to everyone | `broadcast(data)` |
| Ask one peer for a reply | `requestTo(to, data?, timeoutMs?)` |
| Open a binary stream | `openStream(to, meta?)` |
| Register a receiver | `onMessage(listener)`, `onRequest(handler)`, `onStream(handler)` |

Use `Target.ALL` when the destination is chosen at runtime. Requests require one ID and default to an empty payload. Replies expose `.text`, `.bytes`, and `.json()`. Call `cancel()` on a subscription to remove it.

On the PC, `sendTo` and `broadcast` return a delivery count. On a browser peer they resolve when sent to the transport. Browser peers also offer `postTo(to, data)`, which returns immediately with a boolean. The browser shortcuts `send(data)`, `post(data)`, and `request(data?, timeoutMs?)` always address the PC. Passing a destination to a shortcut raises `INVALID_REQUEST`.

## Quick Start (Node / Electron Sidecar)

Save the following code as `check.mjs` and run `node check.mjs` in the same shell. Both ends run locally without a phone.

```js
import { spawnDaemon } from "@connekt/client/sidecar";
import { ConnektPeer } from "@connekt/client/peer";

const daemon = await spawnDaemon({
  binaryPath: process.env.CONNEKT_HUB,
  noAdb: true, noUsbmux: true, noBonjour: true, noUdpDiscovery: true,
});
const peer = new ConnektPeer({ autoReconnect: false, persistIdentity: false });
try {
  peer.channel("echo").onRequest((req) => req.payload);
  await peer.connect(daemon.ready.device_ws_url);
  const reply = await daemon.client.channel("echo").requestTo(peer.peerId, "hello");
  console.log(reply.text); // hello
} finally {
  peer.disconnect();
  await daemon.stop();
}
```

When connecting to a named Hub, pass the same `appId` to `spawnDaemon`, `ConnektPeer`, and any separate `ConnektClient`. For a Hub that requires a control token, pass `token` to the control client. Keep the token in the controlling process.

## Quick Start (Connect to Running Daemon / Browser)

```ts
import { ConnektClient } from "@connekt/client";

const client = new ConnektClient({
  baseUrl: "http://127.0.0.1:9527",
});
await client.connect(3_000);
try {
  const ids = client.peers.filter(p => p.transports.length).map(p => p.peer_id);
  const chat = client.channel("chat");
  if (ids.length) await chat.sendTo(ids.slice(0, 2), "hello");
  await chat.broadcast("hello everyone");
} finally {
  client.close();
}
```

## Quick Start (Browser / H5 Peer)

```ts
import { Connekt } from "@connekt/client/peer";

await Connekt.connect({
  url: "ws://127.0.0.1:9527/ws",
  appName: "Web Companion",
  onProtocolError: (err) => console.warn("Malformed frame:", err.message),
});

const chat = Connekt.channel("chat");
await chat.send("hello from browser");
const other = Connekt.peers.find(p => p.peer_id !== Connekt.peerId && p.transports.length);
if (other) chat.postTo(other.peer_id, "hello from another peer");
```

Each browser tab or `ConnektPeer` instance gets its own `peerId` and keeps it across reconnects. Tabs on the same site share a device ID through `localStorage`. Pass `persistIdentity: false` to skip reading and saving the device ID and Hub URL. You can register listeners before calling `Connekt.connect()`.

## Streaming files

Keep the receiving handler active until it finishes reading. The sender should await each write to limit how much data it holds in memory.

```ts
// On the peer
peer.channel("files").onStream(async (stream) => {
  for await (const chunk of stream) console.log(chunk.size);
});

// On the control client
const out = client.channel("files").openStream(peer.peerId, { mime: "text/plain" });
await out.write("hello");
out.close();
```

## Reliability & Safety Guarantees

- Overlapping writes to one stream run in order. `close()` sends EOF after accepted writes finish. `abort()` cancels a blocked write. An inbound stream supports one active reader.
- Control HTTP calls use `defaultTimeoutMs` (5 seconds by default). A request uses its own timeout plus 500 ms for delivery. The browser peer's `handshakeTimeoutMs` covers both opening the socket and receiving the Hub response. Set `autoReconnect: false` to disable retries, or call `disconnect()` to stop them.

- **Strict stream ID parity**: Client-initiated streams always allocate non-zero odd IDs (`1, 3, 5, ...`), disjoint from Hub-allocated even IDs.
- `tryWrite()` checks whether the entire batch fits. A return value of `false` means this call sent no chunks. If sending fails, the SDK aborts the stream and throws `ConnektError` with code `STREAM_CANCELLED`. The receiver may have a partial copy. Start a new stream to retry.
- Reconnecting a browser peer ends its open streams and pending requests. Registered listeners stay active. Both the browser and Control clients discard late replies from handlers started on a previous connection.
- **Bounded inbound stream buffers**: Both Control and Peer `InboundStream` cap buffered unread data at `16 MiB` / `4096` chunks, failing stalled streams with `ConnektError("STREAM_CANCELLED")` and notifying the upstream sender cleanly.
- Register `onPeersChanged` before connecting to receive the initial list. Its callback can run before the next statement after `await client.connect()`. You can also read `client.peers` after connecting.
- Message and state listeners run independently. The SDK logs thrown errors and rejected promises without waiting for async listeners to finish.
- Browser peer `sendTo`, `broadcast`, and `send` calls wait for the transport in order. Await each call to limit queued data. Use `postTo` or `post` to return immediately when the transport is busy.
- **Protocol codec (`@connekt/client/protocol`)**: Encodes and decodes standard `CK v1` frames as well as sequenced `FLAG_HAS_SEQ` (`0x02`) and `ACK` (`0x06`) frames.
