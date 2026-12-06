# `@connekt/client`

Connect Node.js 22.6+, Electron, and browser apps to a Connekt Hub.

```bash
npm install @connekt/client
```

## Quick start

[Run the demo Hub](https://connekt.mobra.dev/guide/demos#build-run) and open [the browser demo](http://127.0.0.1:9527/m) in one tab on your computer. Keep it open to answer requests.

Save this as `demo.mjs` and run `node demo.mjs`. The terminal should print `ping`.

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
  const echo = client.channel("echo");
  const reply = await echo.requestTo(tabs[0].peer_id, "ping");
  console.log(reply.text);
} finally {
  client.close();
}
```

See the [TypeScript & Web guide](https://connekt.mobra.dev/sdks/typescript) to send files, connect your own browser app, or start a Hub from Node.js.
