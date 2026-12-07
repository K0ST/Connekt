# Node.js and Electron Hub SDK

Use `@connekt/hub` in a Node.js app or the Electron main process. Your app creates the Hub, receives messages and chooses which Clients to contact. A browser tab or Electron renderer can join it with the [Web Client SDK](/sdks/web).

## Install

```bash
npm install @connekt/hub
```

Use Node.js 22.6 or later. npm installs the matching runtime for macOS (Apple silicon or Intel), Windows x64 or Linux x64 with compatible glibc. The install works with `--ignore-scripts`. Keep optional dependencies enabled. If they were skipped, run `npm install --include=optional @connekt/hub`.

## Create a Hub

Save this as `hub.mjs` and run `node hub.mjs`. Leave it open and send `ping` from a [Web](/sdks/web#connect), [Android](/sdks/android#get-your-first-reply) or [Swift](/sdks/ios#connect) Client. The Hub sends back `ping` on the `echo` channel.

```js
import { ConnektHub } from "@connekt/hub";

const hub = await ConnektHub.create();
hub.channel("echo").onRequest(request => request.payload);
hub.channel("chat").onMessage(message => console.log(message.text));
console.log("Local Web Client URL", hub.url);

process.once("SIGINT", () => hub.close());
```

Importing the package starts nothing. `create()` starts the installed Hub on a free port. It returns as soon as the Hub is ready, even if no Clients have connected. There is no first-run download. Call `await hub.close()` when the app exits.

| Option | Default | Use |
| --- | --- | --- |
| `usb` | `true` | Set to `false` to leave USB devices alone. |
| `wifi` | `false` | Set to `true` on a trusted local network and share an address from `hub.lanUrls`. |
| `appId` | Empty | Give the Hub and its Clients the same group ID. |
| `startupTimeoutMs` | `10000` | Limit how long to wait for the Hub to start. |
| `defaultTimeoutMs` | `5000` | Set the default time to wait for a reply. |

The Hub accepts local web connections even with Wi-Fi disabled. It also serves the browser module at `/sdk/connekt-client.js`. The [interactive demo](/guide/demos#build-run) adds pages at `/` and `/m` in a separate build.

## Choose a Client

Each connected app or tab has its own `id`. Read `hub.clients` for a snapshot, or subscribe to changes. Add this code after creating the Hub and run the [Web Client example with handlers](/sdks/web#receive-requests-and-files).

```js
const subscription = hub.onClientConnected(client => console.log(client.appName));
hub.onClientDisconnected(client => console.log("Left", client.id));
const client = await hub.waitForClient({ packageName: "example.web" });
const reply = await client.channel("echo").request("ping");
console.log(reply.text);
subscription.cancel();
```

Use `hub.waitForClient()` when you expect one Client. It returns an existing match immediately or waits up to 30 seconds. Supply `id`, `deviceId` or `packageName` to narrow the search if multiple Clients match. Set `timeoutMs` to change the wait.

## Send a message or a file

Use the selected Client to reach one app. Use the Hub channel for a group or a broadcast.

```js
await client.channel("chat").send("hello");
await hub.channel("chat").broadcast("hello everyone");

const file = client.channel("files").openStream({ filename: "note.txt" });
try {
  await file.write("hello");
  file.close();
} catch (error) {
  file.abort("Upload failed");
  throw error;
}
```

Keep the Hub open until the receiver confirms the file arrived. See the [API reference](/api) for addressing, replies and delivery guarantees.

## Receive files

Add this handler to `hub.mjs` after creating the Hub. Send a file from [Android](/sdks/android#file-streams) or [Swift](/sdks/ios#file-streams). The handler prints the file name and byte count without saving the file.

```js
hub.channel("files").onStream(async stream => {
  let bytes = 0;
  for await (const chunk of stream) bytes += chunk.bytes.length;
  console.log(stream.meta.filename, bytes);
});
```
