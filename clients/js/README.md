# Connekt Client (`@connekt/client`)

Connect a web app or browser tab to a Connekt Hub over WebSocket to exchange messages, RPC requests, binary streams, and verified files. Zero runtime dependencies; starts no background processes.

## Install

```sh
npm install @connekt/client
```

## Quick start

Start a Hub on the same computer with [@connekt/hub](https://www.npmjs.com/package/@connekt/hub) (see the [Node.js / Electron Hub guide](https://connekt.mobra.dev/sdks/typescript)) and paste the printed `hub.url`:

```js
import { ConnektClient } from "@connekt/client";

const url = prompt("Paste the Hub URL");
const client = await ConnektClient.connect({ lan: { url } });
try {
  const reply = await client.channel("echo").request("ping");
  console.log(reply.text);
} finally {
  client.disconnect();
}
```

To register handlers before connecting, create `new ConnektClient({ lan: { url } })` and then call `await client.connect()`. For a shared singleton across modules, use `Connekt.channel("chat")` and `await Connekt.connect({ lan: { url } })`.

## Connection status, messages and streams

Observe live connection state and active path metrics with `onConnectionChanged`, and exchange messages, RPC requests, or binary streams on any named channel:

```js
import { Connekt } from "@connekt/client";

const sub = Connekt.onConnectionChanged(info => {
  console.log(info.status, info.active, info.reason);
});

const chat = Connekt.channel("chat");
chat.onMessage(msg => console.log(msg.src, msg.text));
chat.onRequest(req => `echo:${req.text}`);
chat.onStream(async stream => {
  for await (const chunk of stream) {
    console.log("chunk bytes:", chunk.bytes.length);
  }
});

await Connekt.connect({ lan: { url: "ws://127.0.0.1:9527/ws" } });
await chat.send("hello");
sub.cancel();
```

See the [Web Client guide](https://connekt.mobra.dev/sdks/web) for multi-peer targeting and stream options.

## Verified file transfers

Send and receive end-to-end verified files with SHA-256 receipts, per-file size caps, metadata inspection, and optional rate limits. Pair this with the [Node.js Hub file example](https://connekt.mobra.dev/sdks/typescript#send-and-receive-files):

```js
import { ConnektClient } from "@connekt/client";

const url = prompt("Paste the Hub URL");
const client = new ConnektClient({ lan: { url }, packageName: "example.web" });
const assets = client.channel("assets");

const inbox = assets.onFile(async file => {
  if (file.src !== "pc" || file.meta.projectId !== "10086") {
    return file.reject("Unexpected sender or project");
  }
  try {
    // Use saveAsBlob() to work everywhere (including Safari, Firefox, iOS WebKit, WebViews, and plain HTTP LAN):
    const blob = await file.saveAsBlob({ maxBytes: 20 * 1024 * 1024 });
    console.log(file.name, blob.size, blob.type);
  } catch (error) {
    console.warn(error.code ?? error.name, error.message);
  }
});

await client.connect();
```

To send a file from an `<input id="upload" type="file">` element and receive a verified `FileReceipt`:

```js
document.querySelector("#upload").onchange = async event => {
  const file = event.target.files?.[0];
  if (!file) return;
  try {
    const receipt = await assets.sendFile(file, {
      meta: { projectId: "10086", usage: "poster" },
      maxBytesPerSec: 10 * 1024 * 1024,
    });
    console.log(receipt.name, receipt.sha256);
  } catch (error) {
    console.warn(error.code, error.message);
  }
};
```

`meta` accepts string keys and values up to 8 KiB of compact UTF-8 JSON; treat incoming fields as untrusted. `maxBytes` enforces a hard byte cap even when the sender's size is unknown. Call `inbox.cancel()` to stop listening. See [Web file transfers](https://connekt.mobra.dev/sdks/web#send-and-receive-files) and [File transfers](https://connekt.mobra.dev/file-transfer).

### Choosing where to save files

| Method | Returns | Where it works |
| --- | --- | --- |
| `file.saveAsBlob({ maxBytes })` | `Blob` | In-memory verified `Blob`. Works in Safari, Firefox, iOS WebKit, WebViews, and plain HTTP LAN without requiring secure-context OPFS. |
| `file.save({ maxBytes })` | `FileSystemFileHandle` | Site's origin private file system (`connekt/inbox` in OPFS); stays out of Downloads and clears with site data. Requires a secure context (`https://` or `http://localhost`). |
| `file.saveTo(directoryHandle, { maxBytes })` | `FileSystemFileHandle` | User-authorized File System Access API directory handle; appends a numbered suffix (`photo (1).png`) on duplicates. |
| `file.saveAs(fileHandle, { maxBytes })` | `FileSystemFileHandle` | User-authorized File System Access API file handle; replaces contents only after SHA-256 verification succeeds. |

The SDK never triggers an automatic browser download; if you want a user download from `saveAsBlob()`, trigger it explicitly from your UI.

### Storage and WebViews

- Directory saves (`save` and `saveTo`) stage bytes under a temporary name before publishing the verified file, so briefly allow space for both copies. In OPFS, Web Locks let a new receiver clean up abandoned staging files automatically.
- Two simultaneous `saveAs` calls targeting the same file handle compete for its exclusive writer; a caller receiving `DESTINATION_UNAVAILABLE` can select another destination.
- Inside a mobile WebView, the page and native app can run as separate Clients. If the native app owns the destination folder or document grant, receive on the Android or Swift Client and expose only approved results to trusted pages. See [Storage, permissions and WebViews](https://connekt.mobra.dev/guide/storage-and-webviews).

### Queuing and concurrency

- An ordinary `send()` waits up to 30 seconds for writable capacity (`advanced.sendQueueTimeoutMs`). Each connection buffers up to 1,024 pending sends and 16 MiB of pending data; exceeding the queue rejects with `QUEUE_FULL`, and an expired wait rejects with `TIMEOUT`.
- Setting `advanced.concurrentSmallFiles: true` on both ends allows one small file (up to 64 KiB) to travel alongside one larger file to the same peer within the four-transfer per-connection limit. By default, files serialize one at a time per peer and direction.
