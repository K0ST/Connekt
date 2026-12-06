# TypeScript & Web SDK (`@connekt/client`)

Zero-dependency SDK for Node.js 22.6+, Electron, and modern browsers.

```bash
npm install @connekt/client
```

| Subpath | Environment | Purpose |
| :--- | :--- | :--- |
| `@connekt/client` | Node 22.6+ / Electron / Browser | PC Control Client (HTTP + Control WS) |
| `@connekt/client/sidecar` | Node 22.6+ / Electron | Spawn and manage `connekt-hub` |
| `@connekt/client/peer` | Browsers / Node 22.6+ | Join a Hub as a peer (also served at `/sdk/connekt-peer.js`) |
| `@connekt/client/protocol` | Node 22.6+ / Browsers | CK v1 binary wire codec |

*(Building the package from source requires Node.js 22.13+.)*

## Connect to a Hub vs. spawn a Sidecar

- **Already running `connekt-hub` (`:9527`)**: Use `ConnektClient.connect()` — talks to the Hub where your `/m` tabs and USB/Wi-Fi phones are connected.
- **Own the Hub lifecycle (`spawnDaemon`)**: Starts a separate `connekt-hub` child process bound to **`127.0.0.1:0`** by default. Existing `/m` tabs on `:9527` do not migrate, and Wi-Fi phones need `listen: "0.0.0.0:<port>"`.

## 1. Control Client (`@connekt/client`)

```ts
import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect({
  baseUrl: "http://127.0.0.1:9527",
  token: process.env.CONNEKT_AUTH_TOKEN, // optional
  // appId: "demo",                      // for --app-id Hubs
});

try {
  const online = (await client.refreshPeers()).filter((p) => p.transports.length > 0);
  if (!online.length) throw new Error("No online peers");
  const id = online[0].peer_id;

  // Message, RPC, and binary stream
  await client.channel("notice").broadcast("reload");
  const reply = await client.channel("echo").requestTo(id, "ping", 3000);
  console.log(reply.text);

  const out = client.channel("files").openStream(id, { name: "note.txt", mime: "text/plain" });
  await out.write("hello");
  out.close();
} finally {
  client.close();
}
```

## 2. Managed Sidecar (`@connekt/client/sidecar`)

Self-contained Node.js example with a local peer, file stream, and receipt before shutting down the sidecar:

```js
import { spawnDaemon } from "@connekt/client/sidecar";
import { ConnektPeer } from "@connekt/client/peer";

const daemon = await spawnDaemon({ noAdb: true, noUsbmux: true, noUdpDiscovery: true, noBonjour: true });
const peer = new ConnektPeer({ autoReconnect: false, persistIdentity: false });

try {
  peer.channel("echo").onRequest((req) => req.payload);
  const done = new Promise((resolve) => {
    peer.channel("files").onStream(async (stream) => {
      let total = 0;
      for await (const chunk of stream) total += chunk.bytes.length;
      resolve(total);
    });
  });

  await peer.connect(daemon.ready.device_ws_url);
  console.log((await daemon.client.channel("echo").requestTo(peer.peerId, "hi")).text);

  const out = daemon.client.channel("files").openStream(peer.peerId, { mime: "text/plain" });
  await out.write("Hello from Node");
  out.close();
  console.log("Bytes received:", await done);
} finally {
  peer.disconnect();
  await daemon.stop();
}
```

> Channel names are custom; the built-in Web Debugger uses `"file_drop"` when **Apps → File Drop** is open.

## 3. Browser / H5 Peer (`@connekt/client/peer`)

```ts
import { Connekt, Target } from "@connekt/client/peer";

Connekt.channel("echo").onRequest((req) => req.payload);
await Connekt.connect(); // resolves ?hub=... or same-origin /ws

await Connekt.channel("chat").send("hello PC");
const other = Connekt.peers.find((p) => p.peer_id !== Connekt.peerId && p.transports.length > 0);
if (other) await Connekt.channel("chat").sendTo(other.peer_id, "hello peer");

const stream = Connekt.channel("files").openStream(Target.PC, { mime: "text/plain" });
await stream.writeFromBlob(new Blob(["hello"]));
stream.close();
```

### Browser identity & key rules

- **Unique `peerId`, shared `device_id`**: Every tab gets its own `peerId`. Tabs share a stored `device_id` via `localStorage` only when **same origin**, **same `appId`**, and `persistIdentity !== false`.
- **Multiple `appId`s**: Once a `ConnektPeer` connects with an `appId`, it cannot switch groups even after `disconnect()` (`APP_ID_MISMATCH`). Create a separate `new ConnektPeer({ appId })` per group.
- **Streams & reconnects**: `close()` drains accepted writes before EOF; `tryWrite()` returns `false` with zero bytes sent if busy; reconnecting a browser peer ends open streams and pending requests while keeping listeners active. Inbound streams cap at `16 MiB` / `4096` chunks.
