# `@connekt/client`

Zero-dependency TypeScript/JavaScript SDK for Node.js 22.6+, Electron, and modern browsers.

```bash
npm install @connekt/client
```

| Subpath | Environment | Purpose |
| :--- | :--- | :--- |
| `@connekt/client` | Node 22.6+ / Electron / Browser | PC Control client (HTTP + Control WS) |
| `@connekt/client/sidecar` | Node 22.6+ / Electron | Spawn & supervise `connekt-hub` |
| `@connekt/client/peer` | Browsers / Node 22.6+ | Connect as a peer (`/sdk/connekt-peer.js`) |
| `@connekt/client/protocol` | Node 22.6+ / Browsers | CK v1 wire codec |

## Quick start

```js
import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect();
try {
  const peer = (await client.refreshPeers()).find((p) => p.transports.length > 0);
  if (!peer) throw new Error("Open http://127.0.0.1:9527/m first.");

  await client.channel("notice").broadcast("reload");
  const reply = await client.channel("echo").requestTo(peer.peer_id, "ping");
  console.log(reply.text); // ping
} finally {
  client.close();
}
```

## Documentation

See the [TypeScript & Web Guide](../../docs/sdks/typescript.md) for Sidecar (`spawnDaemon`), browser peer (`@connekt/client/peer`), file streams, and `appId` rules.
