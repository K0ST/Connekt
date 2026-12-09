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

The standalone download is for these demos. To add Connekt to your own app, [choose a Hub SDK and a Client SDK](/guide/getting-started#choose-your-sdks).

Download the full [`connekt-hub` archive](https://github.com/K0ST/Connekt/releases/latest), extract it and run `./connekt-hub` (`.\connekt-hub.exe` on Windows). The `headless` build omits the demo pages.

To **build from source** instead, install Rust and Node.js 22.13+ and run these commands from the repository root:

```bash
make build-js
make server
```

### Open the two demo pages

1. Open the [Web Debugger](http://127.0.0.1:9527/) at `/` on your computer. This is the **Hub control panel**.
2. Open the [Browser Companion](http://127.0.0.1:9527/m) at `/m` in a second tab. It joins as a **Web Client** and appears in the debugger's list of connected apps.
3. Open **Apps** in the debugger and choose a demo.

| Demo | Try it |
| --- | --- |
| **File Drop** | Choose one or more recipients and drop a file onto the page—or send from a phone. On Android, File Drop exercises verified SHA-256 file transfers, live USB + Wi-Fi multipath progress (per-transport bytes + visual segment map), and auto-resume. |
| **Video Stream** | Select one or more recipients and drop in a video. Watch it play on the other screens. |
| **Ember Arena** | Start a match on the computer and play with friends on their phones. |
| **Neon Pong** | Use each connected screen as a controller. |

For integrating verified SHA-256 file transfers, multipath aggregation, per-path progress/segments, and universal browser reception (`file.saveAsBlob()`) in your own app, see [File Transfers](/file-transfer), [Progress and segments](/file-transfer#progress-and-segments), and [Storage & WebViews](./storage-and-webviews.md). For live video playback over streams, see [Stream live video](./video-stream.md).

By default, the Hub pairs native mobile apps over USB or wireless pairing codes and accepts local browsers on loopback. To let a phone **browser** join `/m` over plain HTTP on a trusted local network without pairing, start the demo Hub with `--pairing-mode optional`:

```bash
cargo run --manifest-path server/Cargo.toml -p connekt-web-demo -- --pairing-mode optional
```

(Or pass `--pairing-mode optional` to the extracted `./connekt-hub` binary.) Then open `http://<computer-ip>:9527/m` on your phone over the same Wi-Fi network.

With `--app-id demo`, the Hub picks a free port. Open the `http_url` address printed at startup for the debugger, and use that same port for the Browser Companion at `/m?app_id=demo`, including on a phone.

The **Hub** tab lists connected apps. To answer `echo` and `device_info` requests from a phone, click **Enable demo replies** in the Web Debugger. The Browser Companion already answers these requests.

### Android

Connect a phone with USB debugging enabled. With JDK 17 and Android SDK 35 installed, run this from the repository root:

```bash
make demo-android
```

Open **ConnektDemo** and **Connekt Demo B**. Both apps can run on the same phone, so you can send messages or verified files from one app to the other or to the PC.

Inside **Apps -> File Drop**, the Android demo uses the verified File API (`sendFileTo` / `onFile`), displays a live USB + Wi-Fi multipath status banner, includes a **32 MB Test** button alongside the document picker, and renders a segmented multipath progress card showing per-transport byte totals (`byPath`: USB vs Wi-Fi) and visual byte-range segments (`segments`: completed USB, completed LAN, active, and resumed). Unplugging the USB cable or toggling Wi-Fi mid-transfer demonstrates automatic failover and resume.

For automated multi-device file, pairing, AOA, and 10 GiB large-file tests, the repository also includes the dedicated `:file-lab` APK (`examples/android-demo/file-lab`). See [Release Checks](./release-checks.md).

### iOS

On a Mac with Xcode 16 or later, open the demo project from the repository root:

```bash
make demo-ios
```

Choose your signing team and a paired iPhone in Xcode, then click **Run**. You can also try the demo in the iOS Simulator.

| Live Topology | File Drop | Neon Pong | In-App API Samples |
| :---: | :---: | :---: | :---: |
| ![Live Topology](../assets/screenshots/ios-hub-light.png) | ![File Drop](../assets/screenshots/ios-file-drop.png) | ![Neon Pong](../assets/screenshots/ios-neon-pong.png) | ![API Samples](../assets/screenshots/ios-api-docs.png) |

Both mobile demos enable USB and Wi-Fi so you can test [multipath aggregation and unplugging the cable](/guide/architecture#multipath-and-failover). See the [Android](/sdks/android) and [iOS](/sdks/ios) setup guides to configure transports and pairing in your own app.
