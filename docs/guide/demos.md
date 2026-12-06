# Interactive Demos

The repository includes optional sample apps and a built-in Web Debugger built **on top of** the Connekt SDKs. They are **not** part of the core SDK libraries (and are excluded from `connekt-hub-headless` and published SDK artifacts).

## 1. Web Debugger & Browser Companion

The full `connekt-hub` binary embeds two sample web pages (`examples/web-demo/`):

```bash
./connekt-hub   # or `make server` from source
```

- **Web Debugger** — `http://127.0.0.1:9527/`
  - Inspect connected peers and live traffic, send ad-hoc messages/RPCs, and try built-in scenes (File Drop, Live Video Broadcast, Ember Arena).
  - **Enable demo replies**: Click **Enable demo replies** in the toolbar to answer `echo` and `device_info` requests from connected phones (off by default).
  - **File Drop**: Open **Apps → File Drop** to register the demo `"file_drop"` stream channel.
  - Always open `http://127.0.0.1:9527/` served by the Hub — opening `examples/web-demo/index.html` directly via `file://` sends `Origin: null` and is rejected with `403`.
- **Browser Companion** — `http://127.0.0.1:9527/m`
  - Joins the Hub as a browser peer (`@connekt/client/peer`), automatically echoes `"echo"` requests, and accepts `"file_drop"` streams.
  - For a named Hub (`--app-id demo`), open `/m?app_id=demo`.

## 2. Android Demo Apps (`appA` & `appB`)

Install both Jetpack Compose demo apps (`examples/android-demo/`) on a USB-connected Android device to try multi-app routing, File Drop, and USB ↔ Wi-Fi handover:

```bash
make demo-android
```

## 3. iOS Demo App (`ConnektDemo`)

Open the SwiftUI demo project (`examples/ios-demo/`) in Xcode and run it on a paired iPhone:

```bash
make demo-ios
```

*(Note: the demo's `Info.plist` enables `NSAllowsArbitraryLoads` for local testing convenience. In your own app, use `NSAllowsLocalNetworking` only — see [iOS SDK](/sdks/ios#local-network-and-info-plist).)*

| Live Topology | File Drop | Neon Pong | In-App API Samples |
| :---: | :---: | :---: | :---: |
| ![Live Topology](../assets/screenshots/ios-hub-light.png) | ![File Drop](../assets/screenshots/ios-file-drop.png) | ![Neon Pong](../assets/screenshots/ios-neon-pong.png) | ![API Samples](../assets/screenshots/ios-api-docs.png) |
