# TypeScript & Web SDK (`@connekt/client`)

Use one package for Node.js 22.6+, Electron, and modern browsers. It has no runtime dependencies.

| Subpath Export | Role | Use Case |
| :--- | :--- | :--- |
| `@connekt/client` | PC Control Client | Connect to a running `connekt-hub` via HTTP + Control WS |
| `@connekt/client/sidecar` | Managed Sidecar | Spawn & supervise `connekt-hub` from Node / Electron / tests |
| `@connekt/client/peer` | Browser / H5 Peer | Turn any web page or H5 app into a first-class Connekt peer |
| `@connekt/client/protocol` | Wire Codec | Encode/decode unsequenced CK v1 & sequenced `FLAG_HAS_SEQ` (`0x02`) + `ACK` (`0x06`) binary frames |

## Install from this checkout

The npm release `0.1.0` predates these channel methods. Build the local SDK with Node.js 22.13+ and install it in your app. Replace the paths with your own. If you already have a matching Hub, skip the Cargo command and set `CONNEKT_HUB` to its executable path.

```bash
cd /path/to/Connekt
make build-js
cargo build --manifest-path server/Cargo.toml -p connekt-hub
export CONNEKT_HUB="$PWD/server/target/debug/connekt-hub"

cd /path/to/your-app
npm install /path/to/Connekt/clients/js
```

## Send messages and request replies

Both PC and browser channels take the destination first. Use a peer ID from `peer.peer_id`, or an array of IDs for a group.

| Destination | Send a message | Request a reply |
| --- | --- | --- |
| One peer | `channel.sendTo(id, data)` | `channel.requestTo(id, data, timeoutMs)` |
| A group | `channel.sendTo(ids, data)` | Choose one peer |
| Everyone | `channel.broadcast(data)` | Choose one peer |
| PC from a browser peer | `channel.send(data)` | `channel.request(data, timeoutMs)` |

Request data defaults to an empty payload. The timeout is optional and measured in milliseconds. Use `Target.ALL` when a dynamically selected destination includes everyone. PC sends return the delivery count. Browser sends resolve once the transport accepts the message. A browser broadcast reaches the PC and the other peers.

Browser peers also offer `channel.postTo(to, data)` and `channel.post(data)`. They return `false` immediately if the connection is busy or offline. The `send`, `post`, and `request` shortcuts always target the PC. Passing a destination as an extra argument fails with `INVALID_REQUEST`.

## Try a round trip without a device

Save as `check.mjs` and run `node check.mjs` in the same shell. This starts an isolated Hub and a local peer.

```js
import { spawnDaemon } from "@connekt/client/sidecar";
import { ConnektPeer } from "@connekt/client/peer";

const daemon = await spawnDaemon({
  binaryPath: process.env.CONNEKT_HUB,
  noAdb: true, noUsbmux: true, noUdpDiscovery: true, noBonjour: true,
});
const peer = new ConnektPeer({ autoReconnect: false, persistIdentity: false });
try {
  peer.channel("echo").onRequest(req => req.payload);
  await peer.connect(daemon.ready.device_ws_url);
  const reply = await daemon.client.channel("echo").requestTo(peer.peerId, "hello");
  console.log(reply.text); // hello
} finally {
  peer.disconnect();
  await daemon.stop();
}
```

## Start a Hub and send to connected devices

Connect a peer that handles `echo` requests and `files` streams. For a named Hub, use the same `appId` on the Hub, the control client, and each peer.

```ts
import { spawnDaemon } from "@connekt/client/sidecar";

const daemon = await spawnDaemon({ binaryPath: process.env.CONNEKT_HUB });
const { client } = daemon;

try {
  // Subscribe to messages & streams
  const msgSub = client.channel("network").onMessage((msg) => {
    console.log("Packet:", msg.src, msg.text);
  });

  const streamSub = client.channel("files").onStream(async (stream) => {
    if (stream.meta.mime === "video/mp4") {
      stream.reject("video/mp4 rejected");
      return;
    }
    for await (const chunk of stream) {
      console.log("Received bytes", chunk.bytes.length);
    }
  });

  // RPC, multicast send, and binary streaming
  // Connect a device before sending commands. Stop waiting after 30 seconds.
  const deadline = Date.now() + 30_000;
  while (!client.peers.some(p => p.transports.length)) {
    if (Date.now() >= deadline) throw new Error("No connected peer");
    await new Promise(resolve => setTimeout(resolve, 250));
  }
  const peers = client.peers.filter(p => p.transports.length);
  const targets = peers.slice(0, 2).map((p) => p.peer_id);

  const resp = await client.channel("echo").requestTo(targets[0], "hello", 3000);
  console.log(resp.text);

  await client.channel("notice").sendTo(targets, "group-sync");
  await client.channel("notice").broadcast("reload");

  const out = client.channel("files").openStream(targets, { mime: "text/plain" });
  await out.write("Hello from Node.js");
  out.close();

  msgSub.cancel();
  streamSub.cancel();
} finally {
  await daemon.stop();
}
```

## Connect to a running Hub

```ts
import { ConnektClient } from "@connekt/client";

const client = new ConnektClient({
  baseUrl: "http://127.0.0.1:9527",
  token: process.env.CONNEKT_AUTH_TOKEN, // optional: sends Bearer header on REST & ?token= on Control WS
});
await client.connect(5_000); // optional per-call connect timeout in ms (defaults to defaultTimeoutMs)
console.log("Online peers:", client.peers);
client.close();
```

`ConnektClient.connect({ baseUrl, token })` is also available as a one-line static helper, and `spawnDaemon({ token })` forwards `--auth-token` automatically when provided.

## Browser / H5 Peer (`@connekt/client/peer`)

You can bundle `@connekt/client/peer` with your app or import it directly from a matching Hub at `/sdk/connekt-peer.js`.

```ts
import { Connekt, Target } from "@connekt/client/peer";

// Register listeners safely before connecting
Connekt.channel("theme_sync").onMessage(msg => console.log("Theme", msg.text));
Connekt.channel("echo").onRequest(req => req.payload);

await Connekt.connect({
  // Optional diagnostic callback for malformed binary frames / JSON headers
  onProtocolError: (err) => console.error("Protocol error:", err.code, err.message),
}); // auto-resolves ?hub=... or same-origin /ws

const chat = Connekt.channel("chat");
await chat.send("hello PC");
const other = Connekt.peers.find(p => p.peer_id !== Connekt.peerId && p.transports.length);
if (other) await chat.sendTo(other.peer_id, "hello peer");

// The PC must register a "files" stream handler before this transfer.
const file = new Blob(["hello from browser"], { type: "text/plain" });
const stream = Connekt.channel("files").openStream(Target.PC, { mime: file.type });
await stream.writeFromBlob(file);
stream.close();
```

Each browser tab or `ConnektPeer` instance gets its own `peerId` and keeps it across reconnects. Tabs on the same site share a device ID through `localStorage`. Pass `persistIdentity: false` to skip reading and saving the device ID and Hub URL. You can register listeners before calling `Connekt.connect()`.

## Backpressure, Atomicity & Callback Safety

- Overlapping writes to one stream run in order. `close()` finishes accepted writes before sending the end of the stream.
- `tryWrite()` checks that no other write is active and the entire batch fits. A return value of `false` means this call sent no chunks. If sending fails, the SDK aborts the stream and throws `ConnektError` with code `STREAM_CANCELLED`. The receiver may have a partial copy. Start a new stream to retry.
- Reconnecting a browser peer ends its open streams and pending requests. Registered listeners stay active. Both the browser and Control clients discard late replies from handlers started on a previous connection.
- **Bounded inbound streams**: Both Control and Peer `InboundStream` enforce a `16 MiB` / `4096`-chunk receive cap, failing slow consumers explicitly with `ConnektError("STREAM_CANCELLED")`, reclaiming buffered memory, and notifying upstream.
- Register `onPeersChanged` before connecting to receive the initial list. The callback can run before the statement after `await client.connect()`. Listener errors and rejected promises are logged without skipping other listeners.
