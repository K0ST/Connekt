# Interactive Demos

The repository ships optional sample apps across **PC Web**, **Mobile Web**, **Android**, and **iOS** built **on top of** the Connekt SDKs. They are **not** part of the core SDK runtime (and are excluded from `connekt-hub-headless` and published SDK artifacts).

## Showcase Videos

Recorded live with four simultaneous peers connected to one local Hub (**PC Hub + iOS Native + Android Native + Mobile Web**).

### Live Hub Topology, RPC & Instant Theme Sync

<div class="ck-video-card">
  <video controls muted loop playsinline preload="metadata" poster="/videos/topology-sync.jpg">
    <source src="/videos/topology-sync.mp4" type="video/mp4" />
  </video>
  <div class="ck-video-meta">
    <span><strong>Topology, RPC &amp; Theme Sync</strong> — live USB/LAN transport status, targeted RPC, and instant cross-device Dark/Light sync.</span>
    <span class="ck-video-pill">DATA · REQ/RESP</span>
  </div>
</div>

### Live Video Broadcast

<div class="ck-video-card">
  <video controls muted loop playsinline preload="metadata" poster="/videos/live-video-broadcast.jpg">
    <source src="/videos/live-video-broadcast.mp4" type="video/mp4" />
  </video>
  <div class="ck-video-meta">
    <span><strong>Live Video Broadcast</strong> — real-time frame mirroring from PC to iOS, Android, and Web over 0-RTT binary streams.</span>
    <span class="ck-video-pill">0-RTT STREAM · FAN-OUT</span>
  </div>
</div>

### Ember Arena (4-Player Real-Time Sync)

<div class="ck-video-card">
  <video controls muted loop playsinline preload="metadata" poster="/videos/ember-arena.jpg">
    <source src="/videos/ember-arena.mp4" type="video/mp4" />
  </video>
  <div class="ck-video-meta">
    <span><strong>Ember Arena</strong> — 60 fps cross-platform twin-stick arena syncing joystick input, projectiles, and scoreboards.</span>
    <span class="ck-video-pill">60 FPS · MULTICAST</span>
  </div>
</div>

## Included Features & Scenes

All demo surfaces share five synced tabs so switching tabs or toggling Dark/Light theme on one device mirrors across the rest:

| Tab / Scene | What it demonstrates |
| :--- | :--- |
| **Hub** | Live topology graph with active transport (`ADB` / `USBMUX` / `LAN`), QR code & LAN URL pairing, targeted `Send` / `Request` / `Subscribe`, and PC **Enable demo replies** (`echo` & `device_info`). |
| **Apps → File Drop** | PC ↔ Phone and Phone ↔ Phone chunked file transfer on the `file_drop` channel with live progress and early receiver `reject()`. |
| **Apps → Video Stream** | Live video frame broadcast from PC to selected peers or `*` with FPS, resolution, and bandwidth telemetry. |
| **Apps → Ember Arena** | 60 fps 4-player cross-platform shooter controlled via keyboard/mouse on PC and dual touch controls on phones. |
| **Apps → Neon Pong** | Multi-device real-time arcade Pong over low-latency Hub relay. |
| **Bench** | Interactive throughput and round-trip latency benchmark comparing USB and LAN payloads. |
| **API** | In-app interactive SDK snippets and live request playground. |
| **Logs** | Real-time wire traffic & frame log viewer. |

## Build & Run

### 1. PC Hub, Web Debugger (`/`) & Browser Companion (`/m`)

The full `connekt-hub` binary embeds `examples/web-demo/` automatically (`connekt-hub-headless` / `--no-default-features` strips it).

**Option A — Prebuilt binary:** download `connekt-hub` from [GitHub Releases](https://github.com/K0ST/Connekt/releases/latest) and run `./connekt-hub`.

**Option B — Build from source** (requires Rust toolchain + Node.js 22.6+):

```bash
make build-js    # compile @connekt/client and browser peer bundle
make server      # build & run full connekt-hub with Web UI on :9527
```

Once running:

- **Web Debugger** — open `http://127.0.0.1:9527/` in a desktop browser.
  - Click **Enable demo replies** in the top toolbar to answer `echo` and `device_info` requests from connected phones (off by default).
  - Open **Apps → File Drop** to register the demo `file_drop` stream receiver.
  - Always load via `http://127.0.0.1:9527/` — opening `examples/web-demo/index.html` directly over `file://` sends `Origin: null` and is rejected with `403`.
- **Browser Companion** — open `http://127.0.0.1:9527/m` (or `http://<pc-lan-ip>:9527/m` on a phone browser) to join as a web peer. For a named Hub (`--app-id demo`), pass `/m?app_id=demo`.

### 2. Android Demos (`appA` & `appB`)

`examples/android-demo/` is a Jetpack Compose project with two flavors (`dev.mobra.connekt.demo.appa` and `.appb`) so you can test multi-app routing and USB ↔ Wi-Fi handover on a single unrooted phone.

**Prerequisites:** JDK 17, Android SDK (API 35), and an Android device with USB debugging enabled (`adb devices`).

```bash
# Build and install both appA and appB debug APKs via ADB
make demo-android
```

Direct Gradle commands for custom builds:

```bash
# Equivalent Gradle install command
./examples/android-demo/gradlew -p examples/android-demo \
  :demo-app:installAppADebug :demo-app:installAppBDebug

# Override Hub app_id or LAN mode at build time
./examples/android-demo/gradlew -p examples/android-demo :demo-app:installAppADebug \
  -PappA.appId=demo -PappA.enableLan=true

# Build release APK linked against connekt-sdk-no-op
./examples/android-demo/gradlew -p examples/android-demo :demo-app:assembleAppARelease
```

### 3. iOS Demo (`ConnektDemo`)

`examples/ios-demo/` is a SwiftUI app linking the local SwiftPM `Connekt` package.

**Prerequisites:** macOS with Xcode 16+ and a paired iPhone (or iOS Simulator).

```bash
# Open in Xcode (pick your Signing Team and press Run on a paired iPhone)
make demo-ios

# Or verify a headless CLI build for the iOS Simulator
make ios-sim
```

*(Note: `examples/ios-demo/ConnektDemo/Info.plist` enables `NSAllowsArbitraryLoads` for local demo convenience. In your own app, use `NSAllowsLocalNetworking` only — see [iOS SDK](/sdks/ios#local-network-and-info-plist).)*

| Live Topology | File Drop | Neon Pong | In-App API Samples |
| :---: | :---: | :---: | :---: |
| ![Live Topology](../assets/screenshots/ios-hub-light.png) | ![File Drop](../assets/screenshots/ios-file-drop.png) | ![Neon Pong](../assets/screenshots/ios-neon-pong.png) | ![API Samples](../assets/screenshots/ios-api-docs.png) |
