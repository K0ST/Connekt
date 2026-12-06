# Architecture & Failover

The Hub runs on your computer and connects your apps. Each app and browser tab has its own address (`peer_id`), so you can reach one app even when several share a phone. Messages between apps also pass through the Hub.

<ThemeDiagram name="architecture" alt="The Hub connects desktop tools to individual apps on Android, iOS and the web." />

## What happens when you unplug

Android and iOS use USB by default. For automatic switching, enable Wi-Fi in the [Android](/sdks/android#optional-wi-fi) or [iOS](/sdks/ios#local-network-and-info-plist) SDK. Before unplugging, check that **USB and Wi-Fi are both connected to the same Hub**.

<ThemeDiagram name="failover" alt="An app switches to Wi-Fi when the cable is unplugged and returns to USB when reconnected." />

| Connection before unplugging | What to expect |
| --- | --- |
| USB only | Communication pauses. Plug back in within 10 seconds to resume the session with the default settings. |
| USB and Wi-Fi | The app switches to Wi-Fi and keeps its address. When USB reconnects, the app prefers USB again. |

The Hub lists the app once, even with both connections active. When choosing a recipient, look for an app with at least one entry in `transports`. An empty list means the app is currently unreachable.

## If the connection drops

A phone can reconnect after a request has already timed out. The default request timeout is **5 seconds**, while the Hub waits **10 seconds** for the phone to reconnect. Check the result before repeating an action such as saving a file.

If the Hub restarts or the session expires, start a new transfer. A browser tab reconnects automatically by default, but open streams end and pending requests fail when its connection drops.

[Check what a successful send means](/api#what-success-failure-mean) · [Try the device demos](/guide/demos#build-run)
