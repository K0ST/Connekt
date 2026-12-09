# Getting Started

Build a desktop tool that connects to mobile apps and browser tabs over USB and Wi-Fi. You can try it on one computer with a browser tab, plug in a phone over USB, or pair wirelessly with a code or QR payload.

## Choose your SDKs

### Hub SDK

Use a Hub SDK in the **desktop app that brings the other apps together**. The app creates the Hub, handles messages and file transfers, and closes the Hub when it exits.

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

Node.js and Python accept local browser connections by default (see [Start and stop a Hub](/sdks/python#start-and-stop-a-hub) for Python lifecycle options). In Rust, `create()` enables USB and paired encrypted Wi-Fi; to also accept unpaired browser or LAN connections, see the [Rust Hub SDK guide](/sdks/rust).

### 2. Send from your app

#### Browser

In a web project, install `@connekt/client` and replace the sample URL with the one from your Hub. For a quick test without a web project, choose **Plain HTML**. Replace both occurrences of `12345` with the port printed by Node.js or Python, save the file as `index.html` and open it on the same computer.

::: code-group

```js [Web project]
import { ConnektClient } from "@connekt/client";

const url = "ws://127.0.0.1:12345/ws";
const client = await ConnektClient.connect({ lan: { url } });
await client.channel("logs").send("Checkout opened");
```

```html [Plain HTML]
<!doctype html>
<p id="status">Connecting...</p>
<script type="module">
  import { ConnektClient } from "http://127.0.0.1:12345/sdk/connekt-client.js";

  const url = "ws://127.0.0.1:12345/ws";
  const client = await ConnektClient.connect({ lan: { url } });
  await client.channel("logs").send("Checkout opened");
  document.querySelector("#status").textContent = "Sent. Check your terminal.";
  client.disconnect();
</script>
```

:::

The HTML example loads the Web Client directly from your local Hub. The Hub can choose a new port each time your desktop app starts.

#### Android or iOS

Connect your phone over USB or pair it wirelessly on the local network:

- [**Android**](/sdks/android#install) — With USB debugging enabled, plug in the phone, accept the prompt and import `dev.mobra.connekt.ConnektClient`; the SDK connects automatically in debug builds. You can also [connect with USB debugging off](./android-usb.md) using Android Open Accessory (AOA).
- [**iOS**](/sdks/ios#install) — Trust the computer, add `import ConnektClient` and call `ConnektClient.start()` once at app launch. (For macOS Clients, see [macOS setup](/sdks/ios#macos).)

Connecting over USB once pairs the Hub and mobile app automatically in the background so they reconnect later over encrypted pinned-TLS Wi-Fi with zero IP setup. When no cable is available, pair wirelessly with a 6-digit pairing code or QR payload (`createPairingCode` / `pairWithCode`), or use LAN discovery with 6-digit SAS approval (`discoverHubs` + `requestPairing` / `onPairingRequest`). See [USB pairing and wireless pairing](./architecture.md#usb-pairing) and [Multipath and failover](./architecture.md#multipath-and-failover).

After the app connects, run this line when checkout opens. It works in both Kotlin and Swift.

```
ConnektClient.channel("logs").post("Checkout opened")
```

### Check the result

**Your desktop terminal should print `Checkout opened`.** If the message is missing, check the channel name on both sides and verify the browser address, USB connection, or pairing state. Press Ctrl+C in Node.js or Rust, or Enter in Python, to close the Hub.

## Where to go next

- [Send a request](/api#ids-targeting) when you need a reply from one app.
- [Transfer verified files](/file-transfer) with SHA-256 receipts, [USB + Wi-Fi multipath aggregation and automatic resume](/file-transfer#multipath-and-resume), and [platform storage options](./storage-and-webviews.md).
- Jump straight to file examples in your SDK: [Node.js](/sdks/typescript#send-and-receive-files) · [Python](/sdks/python#send-and-receive-files) · [Rust](/sdks/rust#send-and-receive-files) · [Web](/sdks/web#send-and-receive-files) · [Android](/sdks/android#send-and-receive-files) · [iOS & macOS](/sdks/ios#send-and-receive-files).
- [Stream live video](./video-stream.md) when a player consumes frames as they arrive.
- [Connect Android without USB debugging](./android-usb.md) using Android Open Accessory (AOA).
- [Disable Connekt in release builds](/guide/no-op) if you only use it for debugging.
- [Try the interactive demos](/guide/demos#build-run) to explore verified file transfers, multipath progress, and live video.
