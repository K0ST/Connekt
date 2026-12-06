# Getting Started

Use Connekt to build a desktop tool that talks to your apps. You can show phone logs in a debug panel, query the current screen or collect screenshots from several devices.

## Choose your SDKs

Add an SDK to each side. A **Hub** on the computer connects the two. You can start it from your own code so users have nothing extra to launch.

| Where your code runs | What to add |
| --- | --- |
| Desktop script or app | [Node.js / Electron](/sdks/typescript#install) and [Python](/sdks/python#install) can launch a bundled Hub or connect to an existing one. |
| Rust application | Embed the Hub with [`connekt-core`](/sdks/rust#install). No separate executable is needed. |
| Mobile app | [Android](/sdks/android#install) and [iOS](/sdks/ios#install) connect over USB by default. [Wi-Fi](/guide/architecture#what-happens-when-you-unplug) is optional. |
| Browser or Mac app | Use the [browser SDK](/sdks/typescript#browser-peer) or [Swift SDK for macOS](/sdks/ios#macos) to connect to the Hub over the network. |

## Show app logs on your computer

Suppose you want to know when the checkout screen opens. Pick a **channel** name, such as `logs`. Your tool listens on that channel and your app sends a message to it.

### 1. Listen in your desktop tool

Choose your desktop language. With [Node.js](/sdks/typescript#start-a-hub-from-node-js) or [Python](/sdks/python#start-a-hub-from-python), bundle the Hub executable with your tool and set its path below. Start the listener before opening the phone app.

::: code-group

```js [Node.js]
// npm install @connekt/client
// Save as logs.mjs and run node logs.mjs
import { spawnDaemon } from "@connekt/client/sidecar";

const hub = await spawnDaemon({ binaryPath: "./connekt-hub" });
hub.client.channel("logs").onMessage((msg) => console.log(msg.text));

// Press Ctrl+C to stop this script.
process.once("SIGINT", () => hub.stop());
```

```python [Python]
# pip install connekt
from connekt import spawn_daemon

with spawn_daemon(binary_path="./connekt-hub") as hub:
    logs = hub.client.channel("logs")
    logs.on_message(lambda msg: print(msg.text))
    input("Press Enter to stop\n")
```

```rust [Rust]
// cargo add connekt-core tokio --features tokio/full
use connekt_core::{AdbConfig, ConnektHub, UsbmuxConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::builder()
        .with_adb(AdbConfig::default())
        .with_usbmux(UsbmuxConfig::default())
        .start().await?;

    hub.channel("logs").on_message(|msg| {
        println!("{}", String::from_utf8_lossy(&msg.payload));
    }).await;

    tokio::signal::ctrl_c().await?;
    hub.shutdown_and_wait(std::time::Duration::from_secs(2)).await;
    Ok(())
}
```

:::

### 2. Send from your app

Install the mobile SDK and connect your phone by USB.

- [**Android**](/sdks/android#install) — Enable USB debugging and accept the prompt. Import `dev.mobra.connekt.Connekt`. The SDK starts automatically in debug builds.
- [**iOS**](/sdks/ios#install) — Trust the computer, add `import Connekt` and call `Connekt.start()` once at app launch.

In the action that opens checkout, send a message to the computer. This line works in both Kotlin and Swift.

```
Connekt.channel("logs").post("Checkout opened")
```

Once your app connects, open checkout. **Your desktop tool should print `Checkout opened`.** If nothing appears, check the USB connection and make sure both sides use the same channel name.

## Where to go next

- [Send a request](/api#ids-targeting) when you need a reply from one app. Each app or browser tab has its own `peer_id`.
- Use a stream to transfer files on [Android](/sdks/android#file-streams) or [iOS](/sdks/ios#file-streams), or to [share live video](/guide/demos#live-video-broadcast).
- [Disable Connekt in release builds](/guide/no-op) if you only use it for debugging.

Want to explore before writing code? [Try the interactive demos](/guide/demos#build-run).
