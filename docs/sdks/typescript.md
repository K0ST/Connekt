# TypeScript & Web SDK (`@connekt/client`)

Zero-dependency TypeScript/JavaScript SDK covering **three runtimes** from one npm package (`Node 22.6+`, Electron, and modern browsers):

| Subpath Export | Role | Use Case |
| :--- | :--- | :--- |
| `@connekt/client` | PC Control Client | Connect to a running `connekt-hub` via HTTP + Control WS |
| `@connekt/client/sidecar` | Managed Sidecar | Spawn & supervise `connekt-hub` from Node / Electron / tests |
| `@connekt/client/peer` | Browser / H5 Peer | Turn any web page or H5 app into a first-class Connekt peer |
| `@connekt/client/protocol` | Wire Codec | Encode/decode unsequenced CK v1 & sequenced `FLAG_HAS_SEQ` (`0x02`) + `ACK` (`0x06`) binary frames |

## Installation

```bash
npm install @connekt/client
```

## PC Host: Managed Sidecar (Node / Electron)

```ts
import { spawnDaemon, Target } from "@connekt/client/sidecar";

const daemon = await spawnDaemon({ binaryPath: "./connekt-hub" });
const { client } = daemon;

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
    processChunk(chunk.bytes);
  }
});

// RPC, multicast send, and binary streaming
const peers = await client.refreshPeers();
const targets = peers.slice(0, 2).map((p) => p.peer_id);

const resp = await client.channel("echo").request(targets[0], "hello");
console.log(resp.text);

await client.channel("notice").send(targets, "group-sync");
await client.channel("notice").send(Target.ALL, "reload");

const out = client.channel("files").openStream(targets, { mime: "image/png" });
await out.write(pngBytes); // auto-chunked into 64 KiB binary WS frames
out.close();

msgSub.cancel();
streamSub.cancel();
await daemon.stop();
```

## PC Host: Connect to an Existing Hub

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

You can bundle `@connekt/client/peer` via npm, **or** load it zero-install directly from a running Hub at `/sdk/connekt-peer.js`:

```ts
import { Connekt, Target } from "@connekt/client/peer";

// Register listeners safely before connecting
Connekt.channel("theme_sync").onMessage((msg) => applyTheme(msg.text));

await Connekt.connect({
  // Optional diagnostic callback for malformed binary frames / JSON headers
  onProtocolError: (err) => console.error("Protocol error:", err.code, err.message),
}); // auto-resolves ?hub=... or same-origin /ws

const reply = await Connekt.channel("echo").request("hello from browser");
const stream = Connekt.channel("files").openStream(Target.PC, { mime: file.type });
await stream.writeFromBlob(file);
stream.close();
```

Each browser tab or `ConnektPeer` instance gets its own `peerId` and keeps it across reconnects. Tabs on the same site share a device ID through `localStorage`. Pass `persistIdentity: false` to skip reading and saving the device ID and Hub URL. You can register listeners before calling `Connekt.connect()`.

## Backpressure, Atomicity & Callback Safety

- `tryWrite()` checks whether the entire batch fits. A return value of `false` means this call sent no chunks. If sending fails, the SDK aborts the stream and throws `ConnektError` with code `STREAM_CANCELLED`. The receiver may have a partial copy. Start a new stream to retry.
- Reconnecting a browser peer ends its open streams and pending requests. Registered listeners stay active. Both the browser and Control clients discard late replies from handlers started on a previous connection.
- **Bounded inbound streams**: Both Control and Peer `InboundStream` enforce a `16 MiB` / `4096`-chunk receive cap, failing slow consumers explicitly with `ConnektError("STREAM_CANCELLED")`, reclaiming buffered memory, and notifying upstream.
- **Callback exception isolation**: `client.connect(timeoutMs?)` resolves as soon as the initial `peer_list` arrives (before invoking user listeners), and each listener callback (`onPeersChanged`, `onMessage`, `onStream`, etc.) is isolated so a throwing listener never stalls `connect()` or skips sibling listeners.
