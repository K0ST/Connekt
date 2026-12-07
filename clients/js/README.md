# Connekt Client

Connect a web page to a Connekt Hub. This package has no runtime dependencies and starts no processes.

```sh
npm install @connekt/client
```

Run the [Node.js Hub example](https://connekt.mobra.dev/sdks/typescript#create-a-hub) on the same computer. Run this code in your web project and paste the address printed by the Hub. The browser console should show `ping`.

```js
import { ConnektClient } from "@connekt/client";

const url = prompt("Paste the Hub URL");
const client = await ConnektClient.connect({ url });
try {
  const reply = await client.channel("echo").request("ping");
  console.log(reply.text);
} finally {
  client.disconnect();
}
```

Register handlers before connecting with `new ConnektClient({ url })` and then `await client.connect()`.
For the shared instance use `Connekt.channel("chat")` and `await Connekt.connect({ url })`.

Create the Hub in a Node.js or Electron main process with [@connekt/hub](https://www.npmjs.com/package/@connekt/hub).
See the [Client guide](https://connekt.mobra.dev/sdks/web).
