# Node.js and Electron Hub SDK

Use `@connekt/hub` in a Node.js app or the Electron main process. Your app creates the Hub, receives messages, delegates native multipath file transfers through the bundled Rust Hub runtime, and chooses which Clients to contact. A browser tab or Electron renderer joins it with the [Web Client SDK](/sdks/web).

## Install

```bash
npm install @connekt/hub
```

Use Node.js 22.6 or later. npm installs the matching runtime for macOS (Apple silicon or Intel), Windows x64 or Linux x64 with compatible glibc. The install works with `--ignore-scripts`. Keep optional dependencies enabled; if they were skipped, run `npm install --include=optional @connekt/hub`.

## Create a Hub

Save this as `hub.mjs` and run `node hub.mjs`. Leave it open and send `ping` from a [Web](/sdks/web#connect), [Android](/sdks/android#get-your-first-reply) or [Swift](/sdks/ios#connect) Client. The Hub replies with `ping` on the `echo` channel.

```js
import { ConnektHub } from "@connekt/hub";

const hub = await ConnektHub.create();
hub.channel("echo").onRequest(request => request.payload);
hub.channel("chat").onMessage(message => console.log(message.text));
console.log("Local Web Client URL", hub.url);
console.log("Paired mobile TLS URLs", hub.pairedLanUrls);

process.once("SIGINT", () => hub.close());
```

Importing the package starts nothing. `create()` starts the bundled Hub on a free port and returns as soon as it is ready, even if no Clients have connected yet. There is no first-run download. Call `await hub.close()` when the app exits.

| Option | Default | Use |
| --- | --- | --- |
| `appId` | Empty | Give the Hub and its Clients the same product group ID. |
| `transports` | `["usb", "lan"]` | Ordered unique list of allowed transport paths (`"usb"`, `"lan"`). |
| `pairing` | `{ mode: "required" }` | Configure LAN pairing policy (`"required"` \| `"optional"`), `methods` (`["usb", "code", "approval"]`), and custom `dir`. |
| `androidUsb` | `{ mode: "auto" }` | Choose Android USB mode (`"auto"` \| `"adb"` \| `"aoa"`) and AOA `accessory` identity (`manufacturer`, `model`, `description`). |
| `requestTimeoutMs` | `5000` | Default RPC reply timeout in milliseconds. |
| `advanced` | Platform defaults | `startupTimeoutMs` (180s on macOS, 10s elsewhere), `adbReversePort`, `usbmuxPortRange`, `lanDiscoveryPort`, `enableUdpDiscovery`, `enableBonjour`, and custom `binaryPath`. |

The Hub accepts local Web Client connections on loopback (`hub.url`) even when `pairing.mode` is `"required"`, and exposes paired TLS endpoints on `hub.pairedLanUrls`. It also serves the browser module at `/sdk/connekt-client.js`.

### Connection policy {#connection-policy}

By default, `ConnektHub.create()` pairs mobile apps on their first wired USB connection so they can reconnect over encrypted pinned-TLS Wi-Fi without entering an address. [USB pairing and forgetting a client](../guide/architecture.md#usb-pairing)

To prefer LAN when both USB and Wi-Fi are available, put `"lan"` first in `transports`:

```js
import { ConnektHub } from "@connekt/hub";

const hub = await ConnektHub.create({
  transports: ["lan", "usb"],
});
const client = await hub.waitForClient();
console.log(client.connection.active, client.connection.paths);
```

To also accept unpaired LAN Clients (such as browsers on another device on a trusted local network), set `pairing: { mode: "optional" }` and share an address from `hub.lanUrls`. Paired phones keep using their encrypted TLS endpoints (`hub.pairedLanUrls`).

Use `transports: ["usb"]` to require a cable. This disables local browser access, so reading `hub.url` throws `INVALID_REQUEST`. See [connection policy](../guide/architecture.md#connection-policy).

### Wireless pairing

Pair mobile apps over Wi-Fi without a USB cable using either a one-time 6-digit code / QR URI or an approval prompt with 6-digit SAS verification:

```js
// 1) QR code or 6-digit short code (CPace-X25519 PAKE)
const pairing = await hub.createPairingCode({ ttlMs: 120_000, maxUses: 1 });
console.log("Code:", pairing.code, "QR:", pairing.qrPayload);

// 2) LAN discovery + 6-digit SAS approval
const approvalSub = hub.onPairingRequest(async req => {
  console.log(`Pair ${req.appName} (${req.model})? SAS: ${req.verificationCode}`);
  await req.approve(); // or await req.reject()
});
```

Use `await pairing.cancel()`, `await hub.listPairedClients()`, and `await hub.forgetClient(peerId)` to manage active codes and saved clients.

## Choose a Client

Each connected app or tab has its own `id`, `connection` (including live `paths` metrics), and bound `ClientChannel` returned by `client.channel(name)` (`send`, `request`, `sendFile`, `openStream`). Read `hub.clients` for a snapshot, or subscribe to connect/disconnect events:

```js
import { ConnektError, Payload } from "@connekt/hub";

const subscription = hub.onClientConnected(client => console.log(client.appName));
hub.onClientDisconnected(client => console.log("Left", client.id));

try {
  const client = await hub.waitForClient({ packageName: "example.web" });
  const reply = await client.channel("echo").request(Payload.json({ cmd: "ping" }));
  console.log(reply.text);
} catch (err) {
  if (err instanceof ConnektError && err.code === "HUB_CLOSED") {
    console.log("Hub closed while waiting");
  } else {
    throw err;
  }
}
subscription.cancel();
```

`hub.waitForClient()` resolves immediately if one matching Client is online or waits up to 30 seconds by default (`timeoutMs`). Supply `id`, `deviceId` or `packageName` to narrow the match. Closing the Hub rejects pending `waitForClient()` calls with `ErrorCode` `"HUB_CLOSED"`.

## Send and receive files

Verified file transfers delegate both outbound sends and inbound receives directly to the bundled Rust Hub sidecar over loopback. Node.js and Electron apps automatically get full native **multipath USB + Wi-Fi aggregation** (files >= 2 MiB, including dynamic USB hot-plug join), **automatic resume checkpoints** (>= 256 KiB in `.connekt-file-state/`), unified numbered collision naming (`photo (1).png`), and **atomic no-clobber publication** across APFS, ext4, NTFS and exFAT — without piping file bytes through JavaScript.

Pick a trusted `client` as shown above and register a matching receiver on the destination app:

```js
const files = hub.channel("assets");
const inbox = files.onFile(file => {
  if (file.src !== client.id) return file.reject("Unexpected sender");
  return file.saveTo("./inbox", {
    maxBytes: 20 * 1024 * 1024,
    onProgress(p) {
      console.log("rx", p.stage, p.bytes, "/", p.totalBytes);
    },
  });
});

const receipt = await client.channel("assets").sendFile("./poster.png", {
  meta: { projectId: "10086" },
  maxBytesPerSec: 20 * 1024 * 1024, // 0 or omitted = unlimited
  onProgress(p) {
    console.log("tx", p.stage, p.bytes, p.byPath, p.segments.length);
  },
});
console.log(receipt.name, receipt.sha256);
```

- **Single, group, or broadcast:** `client.channel("assets").sendFile(path, opts)` or `files.sendFileTo(client.id, path, opts)` returns a `FileReceipt`. `files.sendFileTo([a.id, b.id], path, opts)` and `files.broadcastFile(path, opts)` return `FileResult[]`. Keep the original if `result.status === "unconfirmed"`.
- **Save rules:** `saveTo(dir, { name, maxBytes, onProgress })` creates missing directories and appends a numbered suffix (`photo (1).png`) on collision unless an explicit `name` is supplied (which fails if the target already exists). Call `inbox.cancel()` to stop listening.
- **Cancellation:** Pass `{ signal: controller.signal }` in `FileSendOptions` or call `progress.cancel()` in `onProgress` to cancel a single recipient.

See [file transfers](../file-transfer.md) for multipath, resume, progress segments and cancellation, and [desktop storage](../guide/storage-and-webviews.md#desktop-hubs) for permissions and errors.

## Send messages and raw streams {#receive-files}

Use `client.channel(name)` to message one Client, or `hub.channel(name)` for a group or broadcast. Use `openStream` and `onStream` for live streaming data such as [video](../guide/video-stream.md) or unbuffered byte streams:

```js
await client.channel("chat").send("hello");
await hub.channel("chat").broadcast("hello everyone");

const stream = client.channel("live").openStream({ mime: "application/octet-stream" });
try {
  await stream.write("hello");
  stream.close();
} catch (error) {
  stream.abort("Upload failed");
  throw error;
}

hub.channel("files").onStream(async inbound => {
  let bytes = 0;
  for await (const chunk of inbound) bytes += chunk.bytes.length;
  console.log(inbound.meta.filename, bytes);
});
```

## Android USB accessory mode

Connect an Android phone over USB with debugging turned off by configuring `androidUsb: { mode: "auto", accessory: { manufacturer: "MyCompany", model: "MyApp Hub" } }` in `ConnektHub.create(...)`, listing candidates with `await hub.listAndroidUsbDevices()`, and connecting a user-selected device with `await hub.connectAndroidUsb(device.id)`. See [Android USB setup and examples](../guide/android-usb.md).
