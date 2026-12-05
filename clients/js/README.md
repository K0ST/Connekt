# `@connekt/client` (TypeScript / Node / Electron / Browser)

Zero-dependency TypeScript client for `connekt-hub` with the same orthogonal API model as the Android, iOS, and Python SDKs:

```bash
npm install @connekt/client
```

- **Root `ConnektClient`**: `connect`, `close`, `health`, `peers`, `refreshPeers`, `onPeersChanged`, `subscribeFilter`, `channel(name)`, `onAnyMessage`
- **Channel `ConnektChannel`**:
  - `send(to, data)` — single `peer_id`, multicast array `string[]`, or `Target.ALL` (`"*"`)
  - `request(to, data?, timeoutMs?)` — strict 1-to-1 RPC returning `Payload`
  - `openStream(to, meta?)` — 0-RTT binary WebSocket stream (`write`, `tryWrite`, `close`, `abort`) supporting single peer, subset array, or `Target.ALL`
  - `onMessage(listener)` / `onRequest(handler)` / `onStream(handler)` — all return `Subscription` (`cancel()`)
- **Unified types**: `Payload` (`.text`, `.bytes`, `.json()`), `OutboundStream`, `InboundStream` (`AsyncIterable<Payload>`, `meta`, `reject(reason)`, `cancel(reason)`), `Target.ALL`, `Subscription.cancel()`

## Quick Start (Node / Electron Sidecar)

```ts
import { spawnDaemon, Target } from "@connekt/client/sidecar";

const daemon = await spawnDaemon({ binaryPath: "./connekt-hub" });
const { client } = daemon;

// 1. Subscribe to incoming DATA & streams
const msgSub = client.channel("network").onMessage((msg) => {
  console.log("HTTP packet:", msg.src, msg.text);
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

// 2. RPC, multicast send, and zero-copy binary streaming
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

## Quick Start (Connect to Running Daemon / Browser)

```ts
import { ConnektClient } from "@connekt/client";

const client = new ConnektClient({ baseUrl: "http://127.0.0.1:9527" });
await client.connect();
```
