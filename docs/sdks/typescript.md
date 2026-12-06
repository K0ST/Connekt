# TypeScript & Web SDK (`@connekt/client`)

One zero-dependency package supporting desktop control scripts, managed Hub sidecars, and browser peers.

| Subpath Export | Environment | Role |
| :--- | :--- | :--- |
| `@connekt/client` | Node.js 22.6+ / Electron / Browser | PC Control Client (HTTP REST + Control WS) |
| `@connekt/client/sidecar` | Node.js 22.6+ / Electron | Spawn and supervise a `connekt-hub` child process |
| `@connekt/client/peer` | Modern Browsers / Node.js 22.6+ | Join a Hub as a peer (also served at `/sdk/connekt-peer.js`) |
| `@connekt/client/protocol` | Node.js 22.6+ / Browsers | Wire codec for CK v1 unsequenced & `FLAG_HAS_SEQ` (`0x02`) + `ACK` (`0x06`) frames |

## Install from this checkout

- **Building from source** (`make build-js`): requires **Node.js 22.13+**.
- **Running the built package**: requires **Node.js 22.6+** (or modern browsers for `@connekt/client/peer`).

::: info Version notice
The published npm `0.1.0` package predates `sendTo`, `requestTo`, `broadcast`, and `appId` isolation. Build and install from the same checkout as your Hub.
:::

```bash
# 1. Build the JS SDK (Node.js 22.13+) and Hub binary from the Connekt repo
cd /path/to/Connekt
make build-js
cargo build --manifest-path server/Cargo.toml -p connekt-hub
export CONNEKT_HUB="$PWD/server/target/debug/connekt-hub"

# 2. Install into your app (runs on Node.js 22.6+)
cd /path/to/your-app
npm install /path/to/Connekt/clients/js
```

If you already have a matching `connekt-hub` binary, skip the Cargo build and set `CONNEKT_HUB` to its executable path.

## Choose which Hub to connect to

Decide before writing code whether you are talking to a Hub that is already running or starting a new child process:

| Mode | When to use it | Default address & reachability |
| :--- | :--- | :--- |
| **Connect to an already-running Hub (`ConnektClient`)** | You started `make server` and already have `/m` tabs or USB/Wi-Fi phones connected to it. | `http://127.0.0.1:9527` (shared with `/`, `/m`, and LAN device `/ws`). |
| **Spawn a managed Sidecar (`spawnDaemon`)** | Your Node/Electron app or test suite owns its own isolated Hub lifecycle. | Defaults to **`127.0.0.1:0`** (loopback ephemeral port). Existing `/m` tabs on `:9527` do **not** migrate, and phones on Wi-Fi cannot connect to `127.0.0.1` unless you pass `listen: "0.0.0.0:<port>"`. |

## Send messages and request replies

Both PC (`@connekt/client`) and browser (`@connekt/client/peer`) channels take the destination first. Always use `peer.peer_id` from peers with non-empty `transports`.

| Destination | Send a message | Request a reply |
| :--- | :--- | :--- |
| One peer | `channel.sendTo(id, data)` | `channel.requestTo(id, data?, timeoutMs?)` |
| A group | `channel.sendTo(ids, data)` | Choose one peer |
| Everyone | `channel.broadcast(data)` | Choose one peer |
| PC from a browser peer | `channel.send(data)` | `channel.request(data?, timeoutMs?)` |

Request data defaults to an empty payload; `timeoutMs` is in milliseconds. PC `sendTo` / `broadcast` return the Hub queue acceptance count (`delivered_count`). Browser peers also provide `postTo(to, data)` and `post(data)` (returning `false` immediately if busy or offline). Passing an extra destination argument to browser `send`, `post`, or `request` throws `INVALID_REQUEST`.

## 1. Connect to an already-running Hub (Node.js Control Client)

Use this when `make server` is running on `http://127.0.0.1:9527`. Filter `client.peers` by `p.transports.length > 0` so temporarily reconnecting peers (`transports: []`) are not treated as active targets.

```ts
import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect({
  baseUrl: "http://127.0.0.1:9527",
  token: process.env.CONNEKT_AUTH_TOKEN, // optional: Bearer header + ?token= on Control WS
  // appId: "demo", // required when connecting to a named Hub (--app-id demo)
});

try {
  const peers = await client.refreshPeers();
  const online = peers.filter((p) => p.transports.length > 0);
  const reconnecting = peers.filter((p) => p.transports.length === 0);
  console.log("Online:", online.map((p) => p.peer_id));
  console.log("Reconnecting:", reconnecting.map((p) => p.peer_id));

  if (online.length > 0) {
    const targetId = online[0].peer_id;
    const reply = await client.channel("echo").requestTo(targetId, "hello", 3000);
    console.log("Reply:", reply.text);
  }
} finally {
  client.close();
}
```

You can also instantiate `new ConnektClient({ baseUrl, token, appId })` and call `await client.connect(5_000)` with an explicit per-call connect timeout in milliseconds.

## 2. Spawn a managed Sidecar Hub (Node.js / Electron)

### Self-contained round trip without a phone (including file transfer)

Save as `check.mjs` and run `node check.mjs` in the same shell. Because `"files"` is a custom channel name, the peer registers both an `"echo"` request handler and a `"files"` stream receiver that confirms completion before the script stops the sidecar.

```js
import { spawnDaemon } from "@connekt/client/sidecar";
import { ConnektPeer } from "@connekt/client/peer";

const daemon = await spawnDaemon({
  binaryPath: process.env.CONNEKT_HUB,
  noAdb: true, noUsbmux: true, noUdpDiscovery: true, noBonjour: true,
});
const peer = new ConnektPeer({ autoReconnect: false, persistIdentity: false });

try {
  // Register handlers on the peer before sending.
  peer.channel("echo").onRequest((req) => req.payload);

  const received = new Promise((resolve, reject) => {
    peer.channel("files").onStream(async (stream) => {
      try {
        let total = 0;
        for await (const chunk of stream) total += chunk.bytes.length;
        // Confirm receipt back to PC after the stream finishes cleanly.
        await peer.channel("file_receipt").send(JSON.stringify({ name: stream.meta.name, total }));
        resolve(total);
      } catch (err) {
        reject(err);
      }
    });
  });

  await peer.connect(daemon.ready.device_ws_url);

  const reply = await daemon.client.channel("echo").requestTo(peer.peerId, "hello");
  console.log("RPC:", reply.text); // hello

  const out = daemon.client.channel("files").openStream(peer.peerId, { name: "note.txt", mime: "text/plain" });
  await out.write("Hello from Node.js");
  out.close();

  // Wait for the receiver to finish reading before stopping the sidecar Hub.
  console.log("File bytes confirmed:", await received);
} finally {
  peer.disconnect();
  await daemon.stop();
}
```

::: tip Built-in Demo file channel (`file_drop`) vs. custom channels (`files`)
Channel names are application-defined. The built-in Web Demo uses `"file_drop"`, and the PC Web Debugger (`/`) only registers `"file_drop"` while you have the **Apps → File Drop** scene open (whereas `/m` registers `"file_drop"` automatically). When writing your own apps, register matching sender and receiver handlers on your chosen channel name.
:::

Pass `token` to `spawnDaemon({ token })` to forward `--auth-token` automatically, and pass `appId` to `spawnDaemon`, `ConnektPeer`, and any extra `ConnektClient` when running a named Hub.

## 3. Browser / H5 Peer (`@connekt/client/peer`)

Bundle `@connekt/client/peer` in your web app or import `/sdk/connekt-peer.js` directly from a matching Hub:

```ts
import { Connekt, Target } from "@connekt/client/peer";

// Register listeners safely before connecting.
Connekt.channel("theme_sync").onMessage((msg) => console.log("Theme:", msg.text));
Connekt.channel("echo").onRequest((req) => req.payload);

await Connekt.connect({
  onProtocolError: (err) => console.error("Protocol error:", err.code, err.message),
}); // auto-resolves ?hub=... or same-origin /ws

const chat = Connekt.channel("chat");
await chat.send("hello PC");

const other = Connekt.peers.find(
  (p) => p.peer_id !== Connekt.peerId && p.transports.length > 0,
);
if (other) await chat.sendTo(other.peer_id, "hello peer");

// Requires a matching "files" stream handler registered on the PC side.
const blob = new Blob(["hello from browser"], { type: "text/plain" });
const stream = Connekt.channel("files").openStream(Target.PC, { mime: blob.type });
await stream.writeFromBlob(blob);
stream.close();
```

### Browser identity & multiple Hubs (`appId`)

- Each browser tab or `ConnektPeer` instance gets its own unique `peerId` (`web:...`) and keeps it across reconnects.
- Tabs share a stored `device_id` via `localStorage` **only when all three hold**: same origin, same `appId`, and `persistIdentity !== false`. Pass `persistIdentity: false` to skip reading/writing `localStorage`.
- Once a `ConnektPeer` (or the `Connekt` singleton) has connected or started connecting with an `appId`, it **cannot switch to a different `appId`**, even after calling `disconnect()` (attempting to do so throws `APP_ID_MISMATCH`). Create a separate `new ConnektPeer({ appId })` instance for each product Hub. See [Multiple Hubs & App IDs](/control-api#separate-products).

## Backpressure, atomicity & reconnect guarantees

- Overlapping writes on one stream execute in order. `close()` rejects new writes immediately and sends EOF after previously accepted writes drain; it does **not** confirm the receiver saved the file.
- `tryWrite()` checks that no other write is active and the full batch fits. Returning `false` means zero chunks were sent. If a write fails mid-transport, the SDK aborts the stream and throws `ConnektError("STREAM_CANCELLED")`; discard any partial copy on the receiver and open a new stream.
- Reconnecting a browser peer ends its open streams and pending requests (browser peers do not negotiate `reliable_failover`). Registered listeners stay active, and both browser and Control clients discard late replies from handlers started on a previous connection.
- **Bounded inbound streams**: Both Control and Peer `InboundStream` cap unread buffered data at `16 MiB` / `4096` chunks, failing slow consumers with `ConnektError("STREAM_CANCELLED")` and notifying upstream.
- Register `onPeersChanged` before `connect()` to receive the initial snapshot. Listener errors and rejected promises are logged without skipping sibling listeners.
