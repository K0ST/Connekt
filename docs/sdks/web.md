# Web Client SDK

Each browser tab or Electron renderer joins a Hub as a Client using `@connekt/client`. The desktop app creates the Hub. This package contains no Hub executable and starts no processes.

## Install

```bash
npm install @connekt/client
```

## Connect

Run the [Node.js Hub](/sdks/typescript#create-a-hub) or [Python Hub](/sdks/python#start-and-stop-a-hub) example on the same computer. Paste the address it prints when the page asks (the port can change each time the Hub starts). In Electron, pass `hub.url` from the main process to the renderer.

```js
import { ConnektClient } from "@connekt/client";

const url = prompt("Paste the Hub URL");
const client = await ConnektClient.connect({ lan: { url } });
await client.channel("chat").send("Hello from the browser");
const reply = await client.channel("echo").request("ping");
console.log(reply.text); // ping
```

The Hub terminal shows `Hello from the browser` and the browser console shows `ping`.

Pass the same `appId` if your Hub sets one. For a page on another device on a trusted local network, configure `pairing: { mode: "optional" }` (Node.js) or `pairing={"mode": "optional"}` (Python) on the Hub, share one of its `lanUrls`, and connect with `{ lan: { url }, pairing: { mode: "optional" } }`. Mobile pinned-TLS pairing works alongside this setting.

### Observe connection state and errors

Read `client.connection` for the current WebSocket snapshot or subscribe with `client.onConnectionChanged(...)`, which invokes your listener immediately and on every reconnect transition:

```js
const sub = client.onConnectionChanged(info => {
  console.log(info.status, info.active, info.reason);
});
// Call sub.cancel() when cleaning up.
```

The built-in browser WebSocket reports `active: "lan"` while connected (including on localhost) and `status: "recovering"` during reconnects. Repeated calls to `Connekt.connect()` share the current connection attempt and preserve registered handlers. Check `error.code` on `ConnektError` (including `"PEER_OFFLINE"`, `"TIMEOUT"`, `"NO_HANDLER"`, `"HUB_CLOSED"`, and file storage codes).

## Receive requests and streams {#receive-requests-and-files}

If the Hub may send requests or raw streams as soon as your page connects, construct `new ConnektClient(...)`, register handlers first, and then call `await client.connect()`. The [Node.js](/sdks/typescript#choose-a-client) and [Python](/sdks/python#talk-to-a-client) examples select this Client by `packageName`:

```js
import { ConnektClient } from "@connekt/client";

const url = prompt("Paste the Hub URL");
const client = new ConnektClient({ lan: { url }, packageName: "example.web" });
client.channel("echo").onRequest(request => request.payload);
const sub = client.channel("files").onStream(async stream => {
  let bytes = 0;
  for await (const chunk of stream) bytes += chunk.bytes.length;
  console.log(stream.meta.filename, bytes);
});
await client.connect();
```

Use `sub.cancel()` to stop listening and `client.disconnect()` to leave the Hub. The [API reference](/api#phones-and-browsers) covers `post`, `sendTo`, `requestTo`, broadcasts and streams.

## Send and receive files

Verified file transfers confirm size and SHA-256 before committing and work seamlessly with the [Node.js](/sdks/typescript#send-and-receive-files), [Python](/sdks/python#send-and-receive-files), [Rust](/sdks/rust#send-and-receive-files), [Android](/sdks/android#send-and-receive-files), and [Swift](/sdks/ios#send-and-receive-files) SDKs.

### Receive a file (OPFS or `saveAsBlob()`)

Register your `onFile` handler **before** `await client.connect()`. When origin private file system (OPFS) writable streams are available (HTTPS or `http://localhost` on Chromium-based browsers), `file.save()` writes to `connekt/inbox` with unified numbered collision naming (`poster (1).png`). On **Safari, Firefox, iOS WebKit, WebViews, or plain HTTP LAN pages**, use **`file.saveAsBlob()`** to receive and SHA-256-verify the file in memory as a `Blob` (always pass `maxBytes` to cap memory usage):

```js
const assets = client.channel("assets");
const inbox = assets.onFile(async file => {
  if (file.src !== "pc" || file.meta.projectId !== "10086") {
    return file.reject("Unexpected sender or project");
  }
  const maxBytes = 20 * 1024 * 1024;
  const canUseOpfs =
    window.isSecureContext &&
    Boolean(navigator.storage?.getDirectory) &&
    Boolean(window.FileSystemFileHandle?.prototype?.createWritable);

  try {
    if (canUseOpfs) {
      const handle = await file.save({ maxBytes });
      const poster = await handle.getFile();
      console.log("Saved to OPFS:", poster.name, poster.size);
    } else {
      const blob = await file.saveAsBlob({
        maxBytes,
        onProgress(p) {
          console.log(p.stage, p.bytes, "/", p.totalBytes);
        },
      });
      const objectUrl = URL.createObjectURL(blob);
      console.log("Verified Blob ready:", file.name, blob.size, objectUrl);
    }
  } catch (error) {
    console.warn(error.code ?? error.name, error.message);
  }
});
```

Call `inbox.cancel()` to stop receiving. `save()` keeps files inside site storage (OPFS) rather than the user's Downloads folder. See [browser connection and storage checks](../guide/storage-and-webviews.md#browsers).

### Send a file back

Add `<input id="upload" type="file">` to the page. Sending a `File` or `Blob` works in every browser and does not require OPFS:

```js
document.querySelector("#upload").addEventListener("change", async event => {
  const file = event.target.files?.[0];
  if (!file) return;
  try {
    const receipt = await client.channel("assets").sendFile(file, {
      meta: { projectId: "10086", usage: "poster" },
      maxBytesPerSec: 10 * 1024 * 1024,
      onProgress(p) {
        console.log(p.stage, p.bytes, "/", p.totalBytes);
      },
    });
    console.log(receipt.name, receipt.sha256);
  } catch (error) {
    console.warn(error.code, error.message);
  }
});
```

To send to several Clients, call `assets.sendFileTo([idA, idB], file)` (or `assets.broadcastFile(file)`) and inspect each `FileResult.status`. To allow a small file (<= 64 KiB) to overlap an active large file to the same peer, pass `advanced: { concurrentSmallFiles: true }` when creating `ConnektClient`. See [file transfers](../file-transfer.md) for cancellation, retries and errors.

### Let the user choose a destination

Where the File System Access API is supported, open the picker from a user click **before** the sender starts:

- **Folder:** `const dir = await window.showDirectoryPicker({ mode: "readwrite" })`, then `await file.saveTo(dir, { maxBytes })`. Duplicate names receive a numbered suffix (`photo (1).png`).
- **Exact file:** `const handle = await window.showSaveFilePicker()`, then `await file.saveAs(handle, { maxBytes })`. A verified save replaces that handle's contents. Use each selection once and clear it if the user cancels.

### Inside a WebView

Inside Android `WebView` or iOS `WKWebView`, `saveAsBlob()` lets pages receive verified files in memory even when OPFS is unavailable. For large native disk writes or system document pickers, target the native Android or Swift Client instead. See [WebViews and native file access](../guide/storage-and-webviews.md#webviews).

## Share one connection

For one connection shared across modules, import `Connekt` from `@connekt/client`. Register listeners with `Connekt.channel(...)` and call `await Connekt.connect({ lan: { url } })`. Each call to `ConnektClient.connect()` creates an independent instance with its own handlers.

Pages served by the [interactive demo](/guide/demos#build-run) can import the same Client directly from the Hub:

```html
<script type="module">
  import { ConnektClient } from "/sdk/connekt-client.js";
  const client = await ConnektClient.connect();
  await client.channel("chat").send("Hello");
</script>
```
