# Architecture & Failover

Your desktop app creates a **Hub**. Each connected app or browser tab runs a **Client** and has its own address (`peer_id`). You can reach one app even when several share a phone. The Hub also forwards messages between Clients.

<ThemeDiagram name="architecture" alt="A desktop app hosts the Hub. Android, iOS and browser Clients connect over USB or the local network." />

## How the SDKs work together

- **Hub SDK** — [Node.js and Electron](/sdks/typescript) and [Python](/sdks/python) install a local Hub with the SDK. The [Rust SDK](/sdks/rust) runs the Hub inside the app. Starting a Hub needs no download.
- **Client SDK** — [Android](/sdks/android) and [iOS](/sdks/ios) connect over USB by default. [Web pages](/sdks/web) and [Swift apps on macOS](/sdks/ios#macos) use a WebSocket address. The Hub and Client can run on the same computer.

For example, an Electron main process creates the Hub with `@connekt/hub`. A window running `@connekt/client` joins it with the address from `hub.url`. Closing the window disconnects that Client. The Hub can keep serving other windows and phones until the main process closes it.

## What happens when you unplug

Android and iOS use USB by default. For automatic switching, enable Wi-Fi on the Hub and in the [Android](/sdks/android#optional-wi-fi) or [iOS](/sdks/ios#local-network-and-info-plist) SDK. Before unplugging, check that **USB and Wi-Fi are both connected to the same Hub**.

<ThemeDiagram name="failover" alt="An app switches to Wi-Fi when the cable is unplugged and returns to USB when reconnected." />

| Connection before unplugging | What to expect |
| --- | --- |
| USB only | Communication pauses. Plug back in within 10 seconds to resume the session with the default settings. |
| USB and Wi-Fi | The app switches to Wi-Fi and keeps its address. When USB reconnects, the app prefers USB again. |

The Hub lists the app once, even with both connections active. The Node.js and Python SDKs show connected apps in `hub.clients`. In a low-level list, an empty `transports` array means the app is currently unreachable.

## If the connection drops

A phone can reconnect after a request has already timed out. The default request timeout is **5 seconds**, while the Hub waits **10 seconds** for the phone to reconnect. Check the result before repeating an action such as saving a file.

If the Hub restarts or the session expires, start a new transfer. A browser tab reconnects automatically by default, but open streams end and pending requests fail when its connection drops.

[Check what a successful send means](/api#what-success-failure-mean) · [Try the device demos](/guide/demos#build-run)
