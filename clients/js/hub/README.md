# Connekt Hub

Create a Hub in your Node.js 22.6+ application or Electron main process.

```sh
npm install @connekt/hub
```

For a quick test, save this as `hub.mjs`, run `node hub.mjs` and leave it running. Connect the [Web Client](https://www.npmjs.com/package/@connekt/client) on the same computer using the address it prints.

```js
import { ConnektHub } from "@connekt/hub";

const hub = await ConnektHub.create();
hub.channel("echo").onRequest(request => request.payload);
hub.channel("chat").onMessage(message => console.log(message.text));
console.log("Local Web Client URL", hub.url);
process.once("SIGINT", () => hub.close());
```

Press Ctrl+C to stop the Hub. In an app, call `await hub.close()` when the app shuts down.

npm installs the matching runtime for macOS arm64/x64, Windows x64 or Linux x64 with glibc.
If optional dependencies were skipped, run `npm install --include=optional @connekt/hub`. Importing the package starts nothing. There are no install scripts or first-run downloads.
USB is enabled by default. Use `{ usb: false }` for local web testing or `{ wifi: true }` to accept Clients on a trusted network.

See the [Hub guide](https://connekt.mobra.dev/sdks/typescript) to select a Client, send requests and transfer files.
