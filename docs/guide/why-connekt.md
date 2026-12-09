# Why Connekt

A desktop tool can collect phone logs, request a screenshot, stream live video, or transfer multi-gigabyte files to phones and browsers. Add a [Hub SDK](/guide/getting-started#hub-sdk) to the desktop app and a [Client SDK](/guide/getting-started#client-sdk) to each mobile app, macOS app, or browser tab that connects to it.

<ThemeDiagram name="hero" alt="A computer connects to Android, iOS and browser apps through one Hub." />

## What sets Connekt apart

- **USB + Wi-Fi multipath aggregation & dynamic USB join.** Large file transfers split blocks across both USB and Wi-Fi at the same time to combine link bandwidth. If a transfer starts over Wi-Fi and you plug in a USB cable mid-transfer, the USB path joins automatically without restarting.
- **Automatic resume across disconnects and restarts.** Receivers persist verified partial ranges on disk so interrupted transfers resume from the saved checkpoint after a network drop, cable unplug, or app restart instead of starting over.
- **Verified atomic file transfers with SHA-256 receipts.** Every recipient verifies full-file SHA-256 before publishing atomically with collision-safe naming (`photo (1).png`), returning an independent per-recipient receipt. Web Clients can save to OPFS, a user-picked file, or directly into a verified `Blob` via `file.saveAsBlob()` on Safari, Firefox, WebViews, and plain HTTP LAN pages.
- **Zero-config USB-to-Wi-Fi TLS pairing & wireless pairing codes.** Plugging in a phone over USB once pairs it automatically for encrypted pinned-TLS Wi-Fi reconnection. When no cable is handy, pair wirelessly with a 6-digit CPace code, a QR payload, or LAN discovery with 6-digit SAS approval.
- **Android USB Accessory (AOA) without ADB.** Connect consumer Android phones over a standard USB data cable even with USB debugging turned off.

## What you can build

- **A debug or companion tool.** Stream logs from a phone, inspect state, and toggle settings from your desktop over USB or encrypted Wi-Fi.
- **A high-speed local file transfer tool.** Move raw video, build artifacts, or assets between desktop and mobile devices using combined USB + Wi-Fi throughput, automatic resume, and SHA-256 confirmation.
- **A test runner.** Ask multiple builds of an app for the same data and compare their replies, even when several apps share one phone.
- **A shared display or live preview.** Broadcast low-latency video frames to several screens or turn phones into real-time controllers.

## How to choose an operation

| If you want to... | Use |
| --- | --- |
| Notify an app that a setting changed | A **message** to one app, a group, or everyone |
| Ask one app for its current state | A **request** that waits for a reply |
| Send live video or continuous byte frames | A [stream](/guide/video-stream) |
| Confirm each recipient verified and saved a file | [Verified File Transfers](/file-transfer) with [multipath and auto-resume](/file-transfer#multipath-and-resume) |

Android and iOS connect over USB by default and pair automatically for encrypted Wi-Fi, with [multipath aggregation and seamless failover](/guide/architecture#multipath-and-failover) when both paths are active. For Android phones without developer mode enabled, enable [Android USB Accessory mode](/guide/android-usb). If you only need Connekt during development, [disable it in release builds](/guide/no-op) while keeping the same calls in your app.

[Add Connekt to your project](/guide/getting-started) · [Watch the demos](/guide/demos#showcase-videos)
