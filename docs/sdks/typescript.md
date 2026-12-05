# TypeScript & Web SDK (`@connekt/client`)

Zero-dependency TypeScript/JavaScript SDK covering **three runtimes** from one npm package (`Node 22.6+`, Electron, and modern browsers):

| Subpath Export | Role | Use Case |
| :--- | :--- | :--- |
| `@connekt/client` | PC Control Client | Connect to a running `connekt-hub` via HTTP + Control WS |
| `@connekt/client/sidecar` | Managed Sidecar | Spawn & supervise `connekt-hub` from Node / Electron / tests |
| `@connekt/client/peer` | Browser / H5 Peer | Turn any web page or H5 app into a first-class Connekt peer |
| `@connekt/client/protocol` | Wire Codec | Encode/decode CK v1 binary frames directly |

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

const client = await ConnektClient.connect({ baseUrl: "http://127.0.0.1:9527" });
console.log("Online peers:", client.peers);
client.close();
```

## Browser / H5 Peer (`@connekt/client/peer`)

You can bundle `@connekt/client/peer` via npm, **or** load it zero-install directly from a running Hub at `/sdk/connekt-peer.js`:

```ts
import { Connekt, Target } from "@connekt/client/peer";

// Register listeners safely before connecting
Connekt.channel("theme_sync").onMessage((msg) => applyTheme(msg.text));

await Connekt.connect(); // auto-resolves ?hub=... or same-origin /ws

const reply = await Connekt.channel("echo").request("hello from browser");
const stream = Connekt.channel("files").openStream(Target.PC, { mime: file.type });
await stream.writeFromBlob(file);
stream.close();
```
