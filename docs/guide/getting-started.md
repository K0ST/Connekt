# Getting Started

Build a desktop tool that receives a log from an app. You can try it on one computer with a browser tab, or connect a phone over USB.

## Choose your SDKs

### Hub SDK

Use a Hub SDK in the **desktop app that brings the other apps together**. The app creates the Hub, handles messages and closes the Hub when it exits.

| Where the Hub runs | Install |
| --- | --- |
| [Node.js or Electron main process](/sdks/typescript#install) | `npm install @connekt/hub` |
| [Python script or app](/sdks/python#install) | `python -m pip install connekt-hub` |
| [Rust app](/sdks/rust#install) | `cargo add connekt-hub` |

### Client SDK

Use a Client SDK in **each app or tab that joins the Hub**. A desktop app can be a Client too.

| Where the Client runs | Install |
| --- | --- |
| [Browser or Electron renderer](/sdks/web#install) | `npm install @connekt/client` |
| [Android app](/sdks/android#install) | Add `dev.mobra:connekt-client` in Gradle. |
| [iOS or macOS app](/sdks/ios#install) | Add `ConnektClient` with Swift Package Manager. |

In Electron, create the Hub once in the main process. Pass `hub.url` to each renderer that needs to connect.

## Show app logs on your computer

Use the same **channel** name on both sides. Here the Hub listens on `logs` and the Client reports when someone opens checkout.

### 1. Listen in your desktop tool

Choose one Hub SDK above, install it and run the matching example. Leave the program running. For a browser test, choose Node.js or Python and copy the address it prints.

::: code-group

```js [Node.js]
// Save as logs.mjs and run node logs.mjs
import { ConnektHub } from "@connekt/hub";

const hub = await ConnektHub.create();
hub.channel("logs").onMessage(msg => console.log(msg.text));
console.log(hub.url);

process.once("SIGINT", () => hub.close());
```

```python [Python]
# Save as logs.py and run python logs.py
from connekt_hub import ConnektHub

with ConnektHub.create() as hub:
    hub.channel("logs").on_message(lambda msg: print(msg.text))
    print(hub.url)
    input("Press Enter to stop\n")
```

```rust [Rust]
// Save as src/main.rs and run cargo run
// Also run cargo add tokio --features macros,rt-multi-thread,signal
use connekt_hub::ConnektHub;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::create().await?;

    hub.channel("logs").on_message(|msg| {
        println!("{}", String::from_utf8_lossy(&msg.payload));
    }).await;

    tokio::signal::ctrl_c().await?;
    hub.close().await;
    Ok(())
}
```

:::

Node.js and Python accept local browser connections by default. In Rust, `create()` enables USB. To connect a browser, [enable WebSocket connections](/sdks/rust#enable-wi-fi-and-web-clients) and use the Web project example below.

### 2. Send from your app

#### Browser

In a web project, install `@connekt/client` and replace the sample URL with the one from your Hub. For a quick test without a web project, choose **Plain HTML**. Replace both occurrences of `12345` with the port printed by Node.js or Python, save the file as `index.html` and open it on the same computer.

::: code-group

```js [Web project]
import { ConnektClient } from "@connekt/client";

const url = "ws://127.0.0.1:12345/ws";
const client = await ConnektClient.connect({ url });
await client.channel("logs").send("Checkout opened");
```

```html [Plain HTML]
<!doctype html>
<p id="status">Connecting...</p>
<script type="module">
  import { ConnektClient } from "http://127.0.0.1:12345/sdk/connekt-client.js";

  const url = "ws://127.0.0.1:12345/ws";
  const client = await ConnektClient.connect({ url });
  await client.channel("logs").send("Checkout opened");
  document.querySelector("#status").textContent = "Sent. Check your terminal.";
  client.disconnect();
</script>
```

:::

The HTML example loads the Web Client directly from your local Hub. The Hub can choose a new port each time your desktop app starts.

#### Android or iOS

Connect your phone by USB and install the Client SDK in your app.

- [**Android**](/sdks/android#install) — Enable USB debugging, accept the prompt and import `dev.mobra.connekt.ConnektClient`. The SDK connects automatically in debug builds.
- [**iOS**](/sdks/ios#install) — Trust the computer, add `import ConnektClient` and call `ConnektClient.start()` once at app launch.

After the app connects, run this line when checkout opens. It works in both Kotlin and Swift.

```
ConnektClient.channel("logs").post("Checkout opened")
```

### Check the result

**Your desktop terminal should print `Checkout opened`.** If the message is missing, check the channel name on both sides and verify the browser address or USB connection. Press Ctrl+C in Node.js or Rust, or Enter in Python, to close the Hub.

## Where to go next

- [Send a request](/api#ids-targeting) when you need a reply from one app.
- Use a stream to transfer files on [Android](/sdks/android#file-streams), [iOS](/sdks/ios#file-streams) or the [web](/sdks/web#receive-requests-and-files).
- [Disable Connekt in release builds](/guide/no-op) if you only use it for debugging.
- [Try the interactive demos](/guide/demos#build-run) to explore file transfers and live video.
