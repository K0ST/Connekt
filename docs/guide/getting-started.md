# Getting Started

Run your first round trip on one computer with the full Hub, one browser demo tab, and a short desktop script.

::: info Version notice
These guides use the SDKs and Hub from the current **`main` source checkout**. The published `v0.1.0` packages predate `sendTo`, `requestTo`, `broadcast`, and `app_id` isolation. Use the Hub and SDK from the same checkout.
:::

## 1. Start the Hub

You need Git, Make, Rust with Cargo, and Node.js 22.13+ to build the browser bundle from source. Leave this terminal running.

```bash
git clone https://github.com/K0ST/Connekt.git
cd Connekt
make build-js
make server
```

This starts the full `connekt-hub` on `http://127.0.0.1:9527` with the Web Debugger (`/`) and the browser peer demo (`/m`).

## 2. Open one browser peer tab

Open [http://127.0.0.1:9527/m](http://127.0.0.1:9527/m) in a single browser tab. It connects to the Hub automatically and echoes requests sent to the `echo` channel.

You can also open the [Web Debugger](http://127.0.0.1:9527/) in another tab to view connected peers and copy any `peer_id`. (Always open the served URL rather than opening `examples/web-demo/index.html` via `file://`, which sends `Origin: null` and is rejected with `403`.)

## 3. Send a request from the PC

In a second terminal, install the matching client SDK from your checkout (replace `/path/to/Connekt` with your repository path) and run a request against the `/m` tab.

The examples below filter for a connected browser tab (`platform === "web"` and non-empty `transports`) so an attached phone is not picked by mistake. If you have more than one tab or device open, pass the specific `peer_id` shown in the Web Debugger.

::: code-group

```js [Node.js (22.6+)]
// Run in your app folder:
//   npm install /path/to/Connekt/clients/js
// Save as ping.mjs and run:
//   node ping.mjs
// Optional: TARGET_PEER_ID=<peer_id> node ping.mjs

import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect();
try {
  const peers = (await client.refreshPeers()).filter((p) => p.transports.length > 0);
  const targetId = process.env.TARGET_PEER_ID;
  const peer = targetId
    ? peers.find((p) => p.peer_id === targetId)
    : (() => {
        const webTabs = peers.filter((p) => p.platform === "web");
        if (webTabs.length !== 1) {
          throw new Error(
            `Expected 1 online /m tab, found ${webTabs.length}. Set TARGET_PEER_ID to choose a specific peer_id.`,
          );
        }
        return webTabs[0];
      })();

  if (!peer) throw new Error(`Peer ${targetId} is not online.`);
  const reply = await client.channel("echo").requestTo(peer.peer_id, "ping");
  console.log(reply.text); // Expected output: ping
} finally {
  client.close();
}
```

```python [Python (3.9+)]
# Run in your app folder:
#   python3 -m venv .venv && source .venv/bin/activate
#   python -m pip install /path/to/Connekt/clients/python
# Save as ping.py and run:
#   python ping.py
# Optional: TARGET_PEER_ID=<peer_id> python ping.py

import os
from connekt import ConnektClient

with ConnektClient("http://127.0.0.1:9527") as client:
    peers = [p for p in client.refresh_peers() if p.transports]
    target_id = os.environ.get("TARGET_PEER_ID")
    if target_id:
        peer = next((p for p in peers if p.peer_id == target_id), None)
        if peer is None:
            raise SystemExit(f"Peer {target_id} is not online.")
    else:
        web_tabs = [p for p in peers if p.platform == "web"]
        if len(web_tabs) != 1:
            raise SystemExit(
                f"Expected 1 online /m tab, found {len(web_tabs)}. Set TARGET_PEER_ID to choose a specific peer_id."
            )
        peer = web_tabs[0]

    reply = client.channel("echo").request_to(peer.peer_id, "ping")
    print(reply.text)  # Expected output: ping
```

:::

**Expected output:** `ping`.

## Next steps

Once the local round trip works, pick the integration path that fits your project:

### Connect your own mobile or browser app

Register a handler once and keep the app open in the foreground. Call `echo.cancel()` when you no longer want to handle requests.

::: code-group

```kotlin [Android (Kotlin)]
// Include the local checkout in settings.gradle.kts (see the Android SDK guide).
// In app/build.gradle.kts:
//   debugImplementation("dev.mobra.connekt:connekt-sdk:local")
//   releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:local")

import dev.mobra.connekt.Connekt

// Register after auto-initialization, for example in Activity.onCreate().
val echo = Connekt.channel("echo").onRequest { request -> request.payload }
```

```swift [iOS (SwiftPM)]
// Package.swift:
//   .package(name: "Connekt", path: "../Connekt")
// Link the Connekt product in your Debug target.

import Connekt

let echo = Connekt.channel("echo").onRequest { request in
    request.payload
}
Connekt.start() // USB-only by default
```

```ts [Browser / H5]
// npm install /path/to/Connekt/clients/js
// (or import `/sdk/connekt-peer.js` directly from connekt-hub)

import { Connekt } from "@connekt/client/peer";

// On a phone browser, replace 127.0.0.1 with your computer's LAN IP.
const echo = Connekt.channel("echo").onRequest((request) => request.payload);
await Connekt.connect({ url: "ws://127.0.0.1:9527/ws" });
```

:::

- Full mobile guides: [Android SDK](/sdks/android) · [iOS & macOS SDK](/sdks/ios) · [Production No-Op Builds](/guide/no-op)
- Full host/browser guides: [TypeScript & Web](/sdks/typescript) · [Python](/sdks/python)

### Embed the Hub in Rust or run headless

- **Embedded Rust Hub**: Hosting `connekt-core` inside your own Tokio process starts an independent Hub (stop the standalone `make server` Hub first if both use USB). See [Rust Core Library](/sdks/rust) for USB-only, LAN WebSocket (`with_lan_ws`), and standalone options.
- **Headless Sidecar**: Use `make server-headless` (`connekt-hub-headless`) when you do not need the Web Debugger (`/`) or `/m` demo page, or launch it programmatically with Node.js `spawnDaemon` / Python `spawn_daemon`.

### Default access rules & shutdown

- By default, `connekt-hub` accepts Control requests (`/`, `/api/v1/*`, `/api/v1/control`) from **loopback only** while keeping device routes (`/ws`, `/sdk/connekt-peer.js`, `/m`) open on LAN.
- To allow remote LAN Control clients, pass `--lan-control` (Bearer auth is enforced automatically). Setting `--auth-token` or `--allow-origin` alone does **not** enable remote LAN Control access. See [PC Control API](/control-api) for the full policy.
- On `SIGINT` or Unix `SIGTERM`, `connekt-hub` stops accepting new traffic and waits up to a bounded `2s` cleanup timeout to tear down ADB reverse tunnels and Bonjour advertisers before exiting.

## If the request fails

- **No peers found** — Keep the `/m` tab open (`connekt-hub-headless` does not serve `/m`). For USB phones, confirm the device trusts this computer, USB debugging is enabled (Android), and the app is running.
- **Android is visible in `adb devices` but missing from the Hub** — Bring the debug app to the foreground. Android can suspend background apps while their process still exists, preventing reconnects until resumed.
- **Android USB still fails (`adb reverse`)** — Run `adb reverse --list` to check port ownership. The default Hub uses `tcp:19527` on the phone and refuses to steal a mapping owned by another running Hub. Stop the other Hub (or connect your client to it) and wait for the 2-second retry — avoid running `adb reverse --remove-all` if other tools use ADB forwarding.
- **iOS cannot discover the Hub over Wi-Fi (`Bonjour`)** — Mobile SDKs keep `enableLan = false` by default. Enable `config.enableLan = true`, add `NSLocalNetworkUsageDescription` and `NSBonjourServices` (`_connekt._tcp`) to your app's `Info.plist`, and confirm Local Network permission is granted in iOS Settings. See [iOS & macOS SDK](/sdks/ios#local-network-and-info-plist).
- **`NO_HANDLER`** — No handler is registered for that channel on the receiving peer or PC. Channel names are case-sensitive. When a **phone** sends an `echo` request to the PC Web Debugger (`/`), click **Enable demo replies** in the debugger (or register an `echo` handler in your PC script).
- **`APP_ID_MISMATCH` (HTTP `409`)** — Your Hub and client have different `app_id` values (for example, a named Hub `--app-id demo` with a default client). Set the exact same `app_id` on the Hub, control client, and peers. See [Multiple Hubs & App IDs](/control-api#separate-products).
- **Request went to the wrong app (`peer_id`)** — Multiple apps or tabs can be connected at once, and two tabs on the same browser can share a `device_id`. Always address recipients by their `peer_id` from the peer list (filtered to non-empty `transports`), never by `device_id` or list index `0`.
- **Connected to the wrong Hub (sidecar vs `make server`)** — `spawnDaemon` / `spawn_daemon` starts a separate Hub on an ephemeral loopback port (`127.0.0.1:0`) by default. A `/m` tab connected to `:9527` does not migrate to the new sidecar. Either connect `ConnektClient` to the existing Hub or point your peer at the sidecar's `device_ws_url`.
