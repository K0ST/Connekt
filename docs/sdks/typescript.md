# TypeScript & Web SDK

Use `@connekt/client` to control devices from Node.js or Electron. Use [`@connekt/client/peer`](#browser-peer) to connect a browser tab as a device.

## Install

```bash
npm install @connekt/client
```

Use Node.js 22.6+ to run the examples or 22.13+ to build the SDK from source.

## Send a request and a file

For this example, [run the demo Hub](/guide/demos#build-run) and open [the browser demo](http://127.0.0.1:9527/m) in one tab on your computer. Keep it open. It can answer `echo` requests and receive files on `file_drop`.

Save this as `demo.mjs` and run `node demo.mjs`.

```js
import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect();
try {
  const tabs = (await client.refreshPeers()).filter(
    (p) => p.platform === "web" && p.transports.length > 0
  );
  if (tabs.length !== 1) {
    throw new Error("Open exactly one Hub /m tab.");
  }
  const id = tabs[0].peer_id;

  const reply = await client.channel("echo").requestTo(id, "ping");
  console.log(reply.text);

  const out = client.channel("file_drop").openStream(id, {
    filename: "note.txt",
    mime: "text/plain",
  });
  await out.write("Hello from Node.js");
  out.close();
} finally {
  client.close();
}
```

The terminal prints `ping`. In the browser, open **Apps → File Drop** to find `note.txt`.

To send a message without waiting for a reply, use `await client.channel("chat").sendTo(id, "hello")` inside the same `try` block.

## Browser peer

To use your own web app in place of the demo tab, register the handlers before connecting. This example runs on the same computer as the Hub.

```js
import { Connekt } from "@connekt/client/peer";

Connekt.channel("echo").onRequest((request) => request.payload);
Connekt.channel("file_drop").onStream(async (stream) => {
  let bytes = 0;
  for await (const chunk of stream) bytes += chunk.bytes.length;
  console.log(stream.meta.filename, bytes);
});

await Connekt.connect({ url: "ws://127.0.0.1:9527/ws" });
```

Run the Node.js example again. The browser console shows the file name and size.

- On a phone, replace `127.0.0.1` with the computer's local IP address. Connect both devices to the same network.
- On a page served by the Hub, import from `/sdk/connekt-peer.js` and call `await Connekt.connect()` to use the page's address.

## Start a Hub from Node.js

Use `spawnDaemon` when your script needs its own Hub. Devices connected to an existing Hub stay there.

[Download the Hub](https://github.com/K0ST/Connekt/releases/latest) separately and set `binaryPath` to the executable. This example checks the Hub locally with USB and network discovery turned off.

```js
import { spawnDaemon } from "@connekt/client/sidecar";

const hub = await spawnDaemon({
  binaryPath: "./connekt-hub",
  noAdb: true, noUsbmux: true,
  noUdpDiscovery: true, noBonjour: true,
});
try {
  console.log((await hub.client.health()).status); // ok
} finally {
  await hub.stop();
}
```
