# `@adbcom/client` (TypeScript / Node / Electron / Browser)

Zero-dependency TypeScript client for `adbcom-daemon` with the same orthogonal API model as the Android SDK:

- **Root `AdbcomClient`**: `connect`, `close`, `health`, `peers`, `refreshPeers`, `onPeersChanged`, `subscribeFilter`, `channel(name)`, `onAnyMessage`
- **Channel `AdbcomChannel`**: `send`, `request`, `onMessage`, `onRequest`
- **Unified types**: `Payload` (`.text`, `.bytes`, `.json()`), `Target.ALL`, `Subscription.cancel()`

## Quick Start (Node / Electron Sidecar)

```ts
import { spawnDaemon, Target } from "@adbcom/client/sidecar";

const daemon = await spawnDaemon({ binaryPath: "./adbcom-daemon" });
const { client } = daemon;

const net = client.channel("network");
const sub = net.onMessage((msg) => console.log("HTTP packet:", msg.src, msg.text));

const peers = await client.refreshPeers();
const resp = await client.channel("layout").request(peers[0].peer_id, "dump");
console.log(resp.text);

await client.channel("notice").send(Target.ALL, "reload");
sub.cancel();
await daemon.stop();
```

## Quick Start (Connect to Running Daemon / Browser)

```ts
import { AdbcomClient } from "@adbcom/client";

const client = new AdbcomClient({ baseUrl: "http://127.0.0.1:9527" });
await client.connect();
```
