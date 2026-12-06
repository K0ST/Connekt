# Interactive Demos

Try the demos with two browser tabs, then add an Android phone or iPhone. [Run the demos](#build-run) or [browse the source](https://github.com/K0ST/Connekt/tree/main/examples).

## Showcase Videos

### Connected devices and theme sync

<div class="ck-video-card">
  <video controls muted loop playsinline preload="metadata" poster="/videos/topology-sync.jpg" aria-label="See which apps are connected, ask one for a reply and switch themes across screens.">
    <source src="/videos/topology-sync.mp4" type="video/mp4" />
  </video>
  <div class="ck-video-meta">
    <span>See which apps are connected, ask one for a reply and switch themes across screens.</span>
  </div>
</div>

### Live video broadcast

<div class="ck-video-card">
  <video controls muted loop playsinline preload="metadata" poster="/videos/live-video-broadcast.jpg" aria-label="Stream a video from a computer to Android, iOS and a browser at the same time.">
    <source src="/videos/live-video-broadcast.mp4" type="video/mp4" />
  </video>
  <div class="ck-video-meta">
    <span>Stream a video from a computer to Android, iOS and a browser at the same time.</span>
  </div>
</div>

### Ember Arena

<div class="ck-video-card">
  <video controls muted loop playsinline preload="metadata" poster="/videos/ember-arena.jpg" aria-label="Four players join the same match from a computer, two phones and a browser.">
    <source src="/videos/ember-arena.mp4" type="video/mp4" />
  </video>
  <div class="ck-video-meta">
    <span>Four players join the same match from a computer, two phones and a browser.</span>
  </div>
</div>

## Build & Run

Download the full [`connekt-hub` archive](https://github.com/K0ST/Connekt/releases/latest), extract it and run `./connekt-hub` (`.\connekt-hub.exe` on Windows). The `headless` build omits the web demos.

To **build from source** instead, install Rust and Node.js 22.13+ and run these commands from the repository root.

```bash
make build-js
make server
```

### Open the two demo pages

1. On the computer, open the [Web Debugger](http://127.0.0.1:9527/). This is your control panel.
2. In a second tab, open the [Browser Companion](http://127.0.0.1:9527/m). It appears as a connected app in the debugger.
3. Open **Apps** in the debugger and choose a demo.

| Demo | Try it |
| --- | --- |
| **File Drop** | Choose a recipient and drop a file onto the page. Open File Drop on the computer to receive a file from a phone. |
| **Video Stream** | Select one or more recipients and drop in a video. Watch it play on the other screens. |
| **Ember Arena** | Start a match on the computer and play with friends on their phones. |
| **Neon Pong** | Use each connected screen as a controller. |

For a phone browser, join the same Wi-Fi network and open `http://<computer-ip>:9527/m` using the computer’s local IP address. If you started the Hub with `--app-id demo`, use `/m?app_id=demo`.

The **Hub** tab lists connected apps. To answer `echo` and `device_info` requests from a phone, click **Enable demo replies** in the Web Debugger. The Browser Companion already answers these requests.

### Android

Connect a phone with USB debugging enabled. With JDK 17 and Android SDK 35 installed, run this from the repository root.

```bash
make demo-android
```

Open **ConnektDemo** and **Connekt Demo B**. Both apps can run on the same phone, so you can send a file from one to the other.

### iOS

On a Mac with Xcode 16 or later, open the demo project from the repository root.

```bash
make demo-ios
```

Choose your signing team and a paired iPhone in Xcode, then click **Run**. You can also try the demo in the iOS Simulator.

| Live Topology | File Drop | Neon Pong | In-App API Samples |
| :---: | :---: | :---: | :---: |
| ![Live Topology](../assets/screenshots/ios-hub-light.png) | ![File Drop](../assets/screenshots/ios-file-drop.png) | ![Neon Pong](../assets/screenshots/ios-neon-pong.png) | ![API Samples](../assets/screenshots/ios-api-docs.png) |

Both mobile demos enable Wi-Fi so you can [try unplugging the cable](/guide/architecture#what-happens-when-you-unplug). In your own app, Wi-Fi is optional. See the [Android](/sdks/android) and [iOS](/sdks/ios#local-network-and-info-plist) setup guides.
