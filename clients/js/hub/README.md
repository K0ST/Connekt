# Connekt Hub (`@connekt/hub`)

Create a Connekt Hub in your Node.js 22.6+ application or Electron main process to communicate with Android, iOS, macOS, and browser Clients over USB and encrypted paired Wi-Fi.

## Install

```sh
npm install @connekt/hub
```

npm installs the matching native Hub runtime for macOS (Apple silicon or Intel), Windows x64, and Linux x64 with compatible glibc. If optional dependencies were skipped, run `npm install --include=optional @connekt/hub`. Importing the package starts nothing — there are no install scripts or first-run downloads.

## Quick start

Save this as `hub.mjs`, run `node hub.mjs`, and connect a [@connekt/client](https://www.npmjs.com/package/@connekt/client) tab using the printed `hub.url`:

```js
import { ConnektHub } from "@connekt/hub";

const hub = await ConnektHub.create();
hub.channel("echo").onRequest(request => request.payload);
hub.channel("chat").onMessage(message => console.log(message.text));

console.log("Local Web Client URL:", hub.url);
console.log("Paired LAN TLS URLs:", hub.pairedLanUrls);

process.once("SIGINT", () => hub.close());
```

Call `await hub.close()` when your application shuts down. Use `hub.waitForClient(...)` or `hub.clients` to get a `ConnectedClient`, and `client.channel(name)` for a `ClientChannel` scoped to that peer (`send`, `request`, `sendFile`, `openStream`).

See the [Node.js / Electron Hub guide](https://connekt.mobra.dev/sdks/typescript) for full examples.

## Connection policy, pairing and Android USB (AOA)

By default, `ConnektHub.create()` enables USB (ADB, Android USB Accessory / AOA, iOS `usbmux`) and encrypted paired LAN TLS with USB preferred, plus loopback WebSocket access (`hub.url`) for local Web Clients.

```js
import { ConnektHub } from "@connekt/hub";

const hub = await ConnektHub.create({
  transports: ["lan", "usb"],
  pairing: { mode: "required" },
  androidUsb: {
    mode: "auto",
    accessory: {
      manufacturer: "Connekt",
      model: "Connekt Hub",
      description: "Connect to Connekt Hub",
    },
  },
});

// Generate a one-time 6-digit wireless pairing code and QR payload:
const pairing = await hub.createPairingCode({ ttlMs: 120_000, maxUses: 1 });
console.log("Pair code:", pairing.code, "QR:", pairing.qrPayload);

// Or approve incoming wireless pairing requests (verify verificationCode on both devices):
const pairingSub = hub.onPairingRequest(async req => {
  console.log("Pairing request:", req.appName, req.verificationCode);
  await req.approve();
});
```

- **Connection policy (`transports`)**: Use `transports: ["lan", "usb"]` to prefer Wi-Fi while keeping verified wired USB as backup, `["usb"]` for verified wired USB only (disables `hub.url`), or `["lan"]` for LAN only. Inspect each client's active path, standbys, and live per-path metrics in `client.connection`. See [Multipath and failover](https://connekt.mobra.dev/guide/architecture#multipath-and-failover).
- **USB and wireless pairing**: Wired USB connections enroll pinned-TLS credentials automatically. Use `hub.createPairingCode(...)` or `hub.onPairingRequest(...)` for cable-free pairing, and manage saved devices with `hub.listPairedClients()` and `hub.forgetClient(id)`. To also allow unpaired LAN Web Clients on a trusted network, pass `pairing: { mode: "optional" }` and share an address from `hub.lanUrls`. See [USB and wireless pairing](https://connekt.mobra.dev/guide/architecture#usb-pairing).
- **Android USB Accessory (AOA)**: Set `androidUsb.mode` to `"auto"`, `"adb"`, or `"aoa"`, list attached devices with `await hub.listAndroidUsbDevices()`, and connect a selected device with `await hub.connectAndroidUsb(id)`. See [Android USB (ADB & AOA)](https://connekt.mobra.dev/guide/android-usb).

## Verified file transfers and multipath

Send and receive verified files with SHA-256 receipts, per-transfer rate caps (`maxBytesPerSec`), and metadata inspection:

```js
const phoneA = await hub.waitForClient({ packageName: "com.example.phone" });
const assets = hub.channel("assets");

// Receive files into a local directory:
const inbox = assets.onFile(file =>
  file.src === phoneA.id
    ? file.saveTo("./inbox", { maxBytes: 20 * 1024 * 1024 })
    : file.reject("Unexpected sender")
);

// Send to a single Client via ClientChannel (returns a verified FileReceipt):
const receipt = await phoneA.channel("assets").sendFile("./poster.png", {
  meta: { projectId: "10086", usage: "poster" },
  maxBytesPerSec: 10 * 1024 * 1024,
});
console.log("Saved:", receipt.name, receipt.sha256);

// Send to multiple Clients or broadcast to all online Clients:
const results = await assets.sendFileTo([phoneA.id], "./poster.png");
for (const result of results) {
  console.log(result.peerId, result.status);
}
await assets.broadcastFile("./release-notes.pdf");
inbox.cancel();
```

- **Native Rust sidecar delegation**: Local Hubs natively delegate file sends and receives directly through the bundled Rust Hub sidecar. Transfers get full USB + Wi-Fi multipath aggregation (including dynamic cable join), automatic checkpoint resume, and atomic no-clobber disk saves across filesystems including exFAT without streaming file payloads back and forth over JSON control messages.
- **Naming and collisions**: `file.saveTo(directory, options)` creates missing directories and appends a numbered suffix (`photo (1).png`) on collision. Pass an explicit `options.name` to require an exact unused filename without overwriting.
- **Metadata & limits**: `meta` holds string keys and values up to 8 KiB of compact UTF-8 JSON; treat incoming values as untrusted and choose local paths yourself. `maxBytes` caps each file even when the offered size is unknown. Keep the original source file until all required recipients report `"saved"`.

See [Node.js / Electron file transfers](https://connekt.mobra.dev/sdks/typescript#send-and-receive-files), [Multipath and resume](https://connekt.mobra.dev/file-transfer#multipath-and-resume), [Progress and segments](https://connekt.mobra.dev/file-transfer#progress-and-segments), and [Storage, permissions and WebViews](https://connekt.mobra.dev/guide/storage-and-webviews).

## Handler registration and reliability

- After registering a handler, call `await channel.waitForRegistration("request")`, `"stream"`, or `"file"` to confirm channel ownership on the active Hub connection. A conflicting owner rejects with `NO_HANDLER`.
- If the local control connection drops after a native file send has started finalizing, the SDK reports `CONFIRMATION_UNKNOWN`; verify the destination before retrying.
