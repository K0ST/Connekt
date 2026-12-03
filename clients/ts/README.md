# `@adbcom/client` (TypeScript / Node / Electron / Browser)

Zero-dependency TypeScript client for `adbcom-daemon`.

## Quick Start (Node / Electron Sidecar)

```ts
import { spawnDaemon } from "@adbcom/client/sidecar";

const daemon = await spawnDaemon({ binaryPath: "./adbcom-daemon" });
const { client } = daemon;

const network = client.channel("network");
network.onMessage((msg) => console.log("HTTP packet:", msg.src, msg.text));

const peers = await client.listPeers();
const layout = await client.channel("layout").requestText(peers[0].peer_id, "dump");
console.log(layout);

await daemon.stop();
```

## Quick Start (Connect to Running Daemon / Browser)

```ts
import { AdbcomClient } from "@adbcom/client";

const client = new AdbcomClient({ baseUrl: "http://127.0.0.1:9527" });
await client.connect();
```
