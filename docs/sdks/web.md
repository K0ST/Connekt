# Web Client SDK

Each browser tab or Electron renderer can join a Hub as a Client. Use `@connekt/client` in the page. The desktop app creates the Hub. This package contains no Hub executable and starts no processes.

## Install

```bash
npm install @connekt/client
```

## Connect

Run the [Node.js Hub](/sdks/typescript#create-a-hub) or [Python Hub](/sdks/python#start-and-stop-a-hub) example on the same computer. Paste the address it prints when the page asks. The port can change each time the Hub starts. In an Electron app, pass `hub.url` from the main process to the renderer.

```js
import { ConnektClient } from "@connekt/client";

const url = prompt("Paste the Hub URL");
const client = await ConnektClient.connect({ url });
await client.channel("chat").send("Hello from the browser");
const reply = await client.channel("echo").request("ping");
console.log(reply.text); // ping
```

The Hub terminal should show `Hello from the browser` and the browser console should show `ping`.

Pass the same `appId` if your Hub sets one. A browser on a different device needs a reachable address from a Hub with Wi-Fi enabled. Use a trusted network.

## Receive requests and files

If the Hub might send a request as soon as your page connects, use this example in place of the one above. It registers both handlers before connecting. The [Node.js](/sdks/typescript#choose-a-client) and [Python](/sdks/python#talk-to-a-client) examples select this Client by its `packageName`.

```js
import { ConnektClient } from "@connekt/client";

const url = prompt("Paste the Hub URL");
const client = new ConnektClient({ url, packageName: "example.web" });
client.channel("echo").onRequest(request => request.payload);
const sub = client.channel("files").onStream(async stream => {
  let bytes = 0;
  for await (const chunk of stream) bytes += chunk.bytes.length;
  console.log(stream.meta.filename, bytes);
});
await client.connect();
```

Use `sub.cancel()` to stop listening and `client.disconnect()` to leave the Hub. The [API reference](/api#phones-and-browsers) covers `post`, `sendTo`, `requestTo`, broadcasts and streams.

## Share one connection

For one connection shared across modules, import `Connekt` from `@connekt/client`. Register listeners with `Connekt.channel(...)` and call `await Connekt.connect({ url })`. Each call to `ConnektClient.connect()` creates an independent instance with its own handlers. Use the same instance for connecting and sending.

Pages served by the [interactive demo](/guide/demos#build-run) can load the same Client directly and use the page's address.

```html
<script type="module">
  import { ConnektClient } from "/sdk/connekt-client.js";
  const client = await ConnektClient.connect();
  await client.channel("chat").send("Hello");
</script>
```
