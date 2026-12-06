# `@connekt/client` (TypeScript / Node / Electron / Browser)

Zero-dependency TypeScript/JavaScript SDK to control a running Connekt Hub, spawn a managed Hub sidecar, or join a Hub as a browser peer.

| Subpath | Environment | Purpose |
| :--- | :--- | :--- |
| `@connekt/client` | Node.js 22.6+ / Electron / Browser | PC Control client (HTTP + Control WS) |
| `@connekt/client/sidecar` | Node.js 22.6+ / Electron | Spawn & supervise `connekt-hub` |
| `@connekt/client/peer` | Modern Browsers / Node.js 22.6+ | Connect as a peer (also served at `/sdk/connekt-peer.js`) |
| `@connekt/client/protocol` | Node.js 22.6+ / Browsers | CK v1 binary wire codec |

## Installation (current source checkout)

Published npm `0.1.0` predates `sendTo`, `requestTo`, `broadcast`, and `appId`. Building from source requires **Node.js 22.13+**; the built package runs on **Node.js 22.6+** and modern browsers:

```bash
cd /path/to/Connekt && make build-js
cd /path/to/your-app && npm install /path/to/Connekt/clients/js
```

## Minimal quick start

### Connect to an already-running Hub (`make server` on `:9527`)

```js
import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect();
try {
  const peer = (await client.refreshPeers()).find(
    (p) => p.platform === "web" && p.transports.length > 0,
  );
  if (!peer) throw new Error("Open http://127.0.0.1:9527/m first.");
  const reply = await client.channel("echo").requestTo(peer.peer_id, "ping");
  console.log(reply.text); // ping
} finally {
  client.close();
}
```

### Self-contained Sidecar + local Peer round trip (no phone required)

Set `CONNEKT_HUB` to your built `connekt-hub` binary (note: `spawnDaemon` binds `127.0.0.1:0` by default, separate from `make server`):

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

## Full documentation

See the [TypeScript & Web SDK Guide](../../docs/sdks/typescript.md) for browser peer usage, `appId` multi-Hub rules, file streaming with confirmation receipts, backpressure, and reconnect guarantees, and [Unified API Contract](../../docs/api.md) for cross-platform methods.
