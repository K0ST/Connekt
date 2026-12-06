# Getting Started

Connect your PC, Android, iOS, and Web devices in three steps.

## 1. Start the Hub

These examples use the SDKs in this checkout. The `v0.1.0` packages predate `sendTo`, `requestTo` and `broadcast`. Use the same source checkout for the Hub and your SDK.

Choose a Hub build for your application.

- **`connekt-hub`** — Full Hub with embedded PC Web Debugger (`http://127.0.0.1:9527`) and zero-install H5 Companion (`/m`).
- **`connekt-hub-headless`** — Pure Sidecar binary without the Web UI (ideal for Electron, CLIs, and CI rigs).

For this guide, run the full Hub with Node.js 22.13+, Rust and Cargo. In the SDK examples, replace `/path/to/Connekt` with your checkout path.

```bash
git clone https://github.com/K0ST/Connekt.git
cd Connekt

make build-js
make server
```

::: info Loopback-Only Control Default & Graceful Shutdown
Control routes (`/`, `/api/v1/*`, `/api/v1/control`) accept **loopback clients only** (`http://127.0.0.1:9527/`) with strict loopback `Origin` checks by default (opening `examples/web-demo/index.html` directly via `file://` sends `Origin: null` and is rejected with `403`). Mobile device routes (`/ws`, `/sdk/connekt-peer.js`, `/m`) remain open on LAN. Pass `--lan-control` / `--auth-token` / `--allow-origin` to enable authenticated LAN Control access (see [PC Control API](/control-api)). On `SIGINT` or Unix `SIGTERM`, `connekt-hub` drains cleanly within `2s` (reaping Bonjour advertisers and `adb reverse` tunnels).
:::

**Try it on one computer.** Keep the full Hub running and open [the browser peer](http://127.0.0.1:9527/m) in a tab. It connects automatically and echoes requests. Skip to step 3 and run the Node.js or Python example in a second terminal. With only this tab connected, you should see `ping`.

## 2. Connect your own app (optional)

Use one of these alternatives to the browser demo. Register the handler once and keep the app running. Call `echo.cancel()` to stop handling requests.

::: code-group

```swift [iOS (SwiftPM)]
// Package.swift:
// .package(path: "../Connekt")
// Link Connekt. A target using the stub imports ConnektNoOp instead.

import Connekt

let echo = Connekt.channel("echo").onRequest { request in
    request.payload
}
Connekt.start()
```

```kotlin [Android (Kotlin)]
// Include the local SDK as shown in examples/android-demo/settings.gradle.kts.
// In the app dependencies block:
// debugImplementation("dev.mobra.connekt:connekt-sdk:local")
// releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:local")

import dev.mobra.connekt.Connekt

// Register after auto-initialization, for example in Activity.onCreate().
val echo = Connekt.channel("echo").onRequest { request -> request.payload }
```

```ts [Browser / H5 (TS)]
// npm install /path/to/Connekt/clients/js
// (or import directly from `/sdk/connekt-peer.js` served by connekt-hub)

import { Connekt } from "@connekt/client/peer";

// On a phone, replace 127.0.0.1 with the PC's LAN address.
const echo = Connekt.channel("echo").onRequest(request => request.payload);
await Connekt.connect({ url: "ws://127.0.0.1:9527/ws" });
```

:::

## 3. Send a request from the PC

In your own project, replace `/path/to/Connekt` with the path to your checkout. These examples call the first connected peer on the Hub from step 1. With multiple devices, select the intended `peer_id` from the list.

::: code-group

```ts [TypeScript (npm)]
// npm install /path/to/Connekt/clients/js
// Save as ping.mjs and run node ping.mjs.
import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect();
try {
  const peer = (await client.refreshPeers()).find(p => p.transports.length > 0);
  if (!peer) throw new Error("Open http://127.0.0.1:9527/m first");
  const reply = await client.channel("echo").requestTo(peer.peer_id, "ping");
  console.log(reply.text); // ping
} finally {
  client.close();
}
```

```python [Python]
# python3 -m venv .venv
# source .venv/bin/activate
# python -m pip install /path/to/Connekt/clients/python
from connekt import ConnektClient

with ConnektClient() as client:
    peer = next((p for p in client.refresh_peers() if p.transports), None)
    if peer is None:
        raise SystemExit("Open http://127.0.0.1:9527/m first")
    reply = client.channel("echo").request_to(peer.peer_id, "ping")
    print(reply.text)  # ping
```

```rust [Rust]
// This program hosts its own USB Hub. Stop the standalone Hub first.
// Send an echo request from a mobile app to this PC.
// cargo add --path /path/to/Connekt/server/connekt-core
// cargo add tokio --features full
use connekt_core::{AdbConfig, ConnektHub, UsbmuxConfig};
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::builder()
        .with_adb(AdbConfig::default())
        .with_usbmux(UsbmuxConfig::default())
        .start()
        .await?;
    hub.channel("echo").on_request(|req| async move { Ok(req.payload) }).await;
    tokio::signal::ctrl_c().await?;
    hub.shutdown_and_wait(Duration::from_secs(2)).await;
    Ok(())
}
```

:::

## If the request fails

- **No peers** — Keep the `/m` tab open. A headless Hub has no demo pages. For USB, check that the phone trusts this computer and the app is running.
- **Android is visible in `adb devices` and missing from the Hub** — Bring the debug app to the foreground first. Android can pause a background app while its process still exists. A paused app cannot reconnect until Android lets it run again.
- **The app is open and USB still fails** — Check `adb reverse --list`. The default Hub uses `tcp:19527` on the phone. If another Hub owns that port, stop it or connect your client to that Hub. The waiting Hub retries every two seconds by default, so you can leave the cable connected.
- **`NO_HANDLER`** — Register `echo` on the receiving device. Channel names are case-sensitive.
- **Another app is connected** — Select its `peer_id` explicitly. To keep different products on separate Hubs, set the same [app ID](/control-api#separate-products) on both sides.
- **Running your own Hub process** — Use [Node.js `spawnDaemon`](/sdks/typescript) or [Python `spawn_daemon`](/sdks/python) to start and stop it with your application. Each call starts a new Hub.
