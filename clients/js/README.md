# `@connekt/client` (TypeScript / Node / Electron / Browser)

Zero-dependency TypeScript client for `connekt-hub` with the same orthogonal API model as the Android, iOS, and Python SDKs:

```bash
npm install @connekt/client
```

- **Root `ConnektClient`**: `connect(timeoutMs?)`, `close`, `health`, `peers`, `refreshPeers`, `onPeersChanged`, `subscribeFilter`, `channel(name)`, `onAnyMessage`
- **Package subpaths**:
  - `@connekt/client` — PC Control HTTP + WebSocket client (`ConnektClient`, `ConnektClient.connect({ baseUrl, token })`)
  - `@connekt/client/sidecar` — Managed `connekt-hub` process launcher (`spawnDaemon({ binaryPath, token, startupTimeoutMs })`)
  - `@connekt/client/peer` — Browser / H5 WebSocket Peer SDK (`Connekt`, `ConnektPeer`, `ConnektPeerOptions.onProtocolError`)
  - `@connekt/client/protocol` — `CK v1` binary frame codec (`encodeFrame`, `decodeFrame`, unsequenced + sequenced `FLAG_HAS_SEQ` `0x02` + `ACK` `0x06`)
- **Channel `ConnektChannel`**:
  - `send(to, data)` — single `peer_id`, multicast array `string[]`, or `Target.ALL` (`"*"`)
  - `request(to, data?, timeoutMs?)` — strict 1-to-1 RPC returning `Payload`
  - `openStream(to, meta?)` — 0-RTT binary WebSocket stream (`write`, `tryWrite`, `close`, `abort`) supporting single peer, subset array, or `Target.ALL`
  - `onMessage(listener)` / `onRequest(handler)` / `onStream(handler)` — all return `Subscription` (`cancel()`)
- **Unified types**: `Payload` (`.text`, `.bytes`, `.json()`), `OutboundStream`, `InboundStream` (`AsyncIterable<Payload>`, `meta`, `reject(reason)`, `cancel(reason)`), `Target.ALL`, `Subscription.cancel()`

## Quick Start (Node / Electron Sidecar)

```ts
import { spawnDaemon, Target } from "@connekt/client/sidecar";

const daemon = await spawnDaemon({
  binaryPath: "./connekt-hub",
  // Optional: sets `--auth-token` and authenticates Control HTTP + WS automatically
  token: process.env.CONNEKT_TOKEN,
});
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

const client = new ConnektClient({
  baseUrl: "http://127.0.0.1:9527",
  token: process.env.CONNEKT_TOKEN, // optional Bearer / ?token= auth
});
await client.connect(3_000); // optional per-call readiness timeout (ms)
```

## Quick Start (Browser / H5 Peer)

```ts
import { Connekt, Target } from "@connekt/client/peer";

await Connekt.connect({
  url: "ws://127.0.0.1:9527/ws",
  appName: "Web Companion",
  onProtocolError: (err) => console.warn("Malformed frame:", err.message),
});

await Connekt.channel("chat").send("hello from browser", Target.PC);
```

Each browser tab or `ConnektPeer` instance gets its own `peerId` and keeps it across reconnects. Tabs on the same site share a device ID through `localStorage`. Pass `persistIdentity: false` to skip reading and saving the device ID and Hub URL. You can register listeners before calling `Connekt.connect()`.

## Reliability & Safety Guarantees

- **Strict stream ID parity**: Client-initiated streams always allocate non-zero odd IDs (`1, 3, 5, ...`), disjoint from Hub-allocated even IDs.
- `tryWrite()` checks whether the entire batch fits. A return value of `false` means this call sent no chunks. If sending fails, the SDK aborts the stream and throws `ConnektError` with code `STREAM_CANCELLED`. The receiver may have a partial copy. Start a new stream to retry.
- Reconnecting a browser peer ends its open streams and pending requests. Registered listeners stay active. Both the browser and Control clients discard late replies from handlers started on a previous connection.
- **Bounded inbound stream buffers**: Both Control and Peer `InboundStream` cap buffered unread data at `16 MiB` / `4096` chunks, failing stalled streams with `ConnektError("STREAM_CANCELLED")` and notifying the upstream sender cleanly.
- **Listener fault isolation**: `connect()` resolves before invoking `onPeersChanged` listeners, and every callback (`onPeersChanged`, `onStateChanged`, `onMessage`, `onAnyMessage`, `onStream`) is isolated so a throwing listener never hangs `connect()` or skips sibling listeners.
- **Protocol codec (`@connekt/client/protocol`)**: Encodes and decodes standard `CK v1` frames as well as sequenced `FLAG_HAS_SEQ` (`0x02`) and `ACK` (`0x06`) frames.
