<p align="center">
  <a href="docs/assets/brand/connekt-logo-on-light.png#gh-light-mode-only"><img alt="Connekt" src="docs/assets/brand/connekt-logo-on-light.png" height="56" /></a>
  <a href="docs/assets/brand/connekt-logo-on-dark.png#gh-dark-mode-only"><img alt="Connekt" src="docs/assets/brand/connekt-logo-on-dark.png" height="56" /></a>
</p>

<p align="center">
  <strong>Send messages, make requests, stream live video and transfer verified files between your computer, mobile apps and browsers over USB and encrypted Wi-Fi.</strong>
</p>

<p align="center">
  <a href="https://github.com/K0ST/Connekt/releases/latest"><img src="https://img.shields.io/github/v/release/K0ST/Connekt?style=flat-square&label=release&color=FF5A1F" alt="Latest Release" /></a>
  <a href="https://github.com/K0ST/Connekt/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/K0ST/Connekt/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/K0ST/Connekt?style=flat-square&color=161619" alt="MIT License" /></a>
</p>

<p align="center">
  <a href="https://connekt.mobra.dev/guide/getting-started"><strong>Get started</strong></a> &nbsp;&middot;&nbsp;
  <a href="#sdks">SDKs</a> &nbsp;&middot;&nbsp;
  <a href="#interactive-demos">Demos</a> &nbsp;&middot;&nbsp;
  <a href="https://connekt.mobra.dev/">Documentation</a>
</p>

Your desktop tool creates a **Hub**. Each mobile app or browser tab connects as a **Client** with its own stable address. Even on one phone, you can query one app for its state while another streams live frames or receives files.

Mobile apps connect over **USB** (ADB, Android USB Accessory / AOA, and iOS `usbmux`) and **encrypted paired Wi-Fi** (enrolled automatically over USB, or paired wirelessly with a 6-digit code, QR URI, or Hub approval). Large file transfers automatically aggregate USB + Wi-Fi bandwidth, adapt when a cable joins mid-transfer, and resume from verified checkpoints if interrupted.

<p align="center">
  <a href="docs/assets/hero-light.svg#gh-light-mode-only"><img alt="Connekt Architecture Concept Diagram" src="docs/assets/hero-light.svg" width="100%" /></a>
  <a href="docs/assets/hero-dark.svg#gh-dark-mode-only"><img alt="Connekt Architecture Concept Diagram" src="docs/assets/hero-dark.svg" width="100%" /></a>
</p>

## What you can build

| Your tool | What it does | How it works |
| --- | --- | --- |
| Debug panel | Show phone logs on your computer and toggle settings across several devices. | Send a message to one app or broadcast it to everyone. |
| Test runner | Ask two builds of an app for their current state and compare the replies. | Send an RPC request to each Client and wait for its reply. |
| Camera monitor | Watch a phone camera on your computer with low latency. | [Stream binary frames](https://connekt.mobra.dev/guide/video-stream) to a player as they arrive. |
| Asset delivery | Push builds, media, or datasets to several devices and verify every save. | Send [verified files](https://connekt.mobra.dev/file-transfer) with SHA-256 receipts, multipath USB + Wi-Fi striping, and automatic resume. |

Use a request when you need confirmation. Sending a message alone cannot tell you whether the app applied the change. [Delivery and error handling](https://connekt.mobra.dev/api#what-success-failure-mean)

## SDKs

Choose a **Hub SDK** for the desktop process that owns the Hub, and a **Client SDK** for each app or browser tab that connects to it. In Electron, the main process creates the Hub and passes `hub.url` to each renderer.

| Role | Platform guide | Package | Package&nbsp;registry |
| --- | --- | --- | --- |
| Hub | [Node.js / Electron](https://connekt.mobra.dev/sdks/typescript) | `@connekt/hub` | [![npm @connekt/hub](https://img.shields.io/npm/v/%40connekt%2Fhub?style=flat-square&label=npm%20Hub&color=CB3837)](https://www.npmjs.com/package/@connekt/hub) |
| Hub | [Python 3.9+](https://connekt.mobra.dev/sdks/python) | `connekt-hub` | [![PyPI connekt-hub](https://img.shields.io/pypi/v/connekt-hub?style=flat-square&label=PyPI&color=3776AB)](https://pypi.org/project/connekt-hub/) |
| Hub | [Rust](https://connekt.mobra.dev/sdks/rust) | `connekt-hub` | [![crates.io connekt-hub](https://img.shields.io/crates/v/connekt-hub?style=flat-square&label=crates.io&color=B7410E)](https://crates.io/crates/connekt-hub) |
| Client | [Web](https://connekt.mobra.dev/sdks/web) | `@connekt/client` | [![npm @connekt/client](https://img.shields.io/npm/v/%40connekt%2Fclient?style=flat-square&label=npm%20Client&color=CB3837)](https://www.npmjs.com/package/@connekt/client) |
| Client | [Android](https://connekt.mobra.dev/sdks/android) | `dev.mobra:connekt-client`<br>`dev.mobra:connekt-client-no-op` | [![Maven Central dev.mobra:connekt-client](https://img.shields.io/maven-central/v/dev.mobra/connekt-client?style=flat-square&label=Maven%20Central&color=2EA043)](https://central.sonatype.com/artifact/dev.mobra/connekt-client) |
| Client | [iOS / macOS](https://connekt.mobra.dev/sdks/ios) | `ConnektClient`<br>`ConnektClientNoOp` | [![Listed on Swift Package Index](https://img.shields.io/badge/Swift%20Package%20Index-listed-F05138?style=flat-square)](https://swiftpackageindex.com/K0ST/Connekt) |

Node.js and Python bundle the native Rust Hub runtime for macOS (Apple silicon or Intel), Windows x64, and Linux x64 with compatible glibc — including native sidecar delegation for multipath file transfers and atomic disk saves. Rust embeds the Hub directly in your binary.

## Verified file transfers and multipath

All six SDKs include end-to-end verified file transfers with atomic no-clobber publication and SHA-256 receipts:

- **Inspect before accepting**: Check `file.src` and `file.meta` inside `onFile`, enforce per-file `maxBytes` caps, and choose `save()`, `saveTo()`, `saveAs()`, or browser `saveAsBlob()`.
- **Multipath USB + Wi-Fi aggregation**: Large transfers automatically stripe blocks across active USB and paired Wi-Fi links, let a newly plugged cable join mid-transfer, and report per-path throughput and segments in `FileProgress`.
- **Automatic checkpoint resume**: Interrupted transfers resume from verified completed ranges instead of restarting from zero.
- **Rate control and cancellation**: Cap throughput per transfer with `maxBytesPerSec` and cancel individual recipients or entire group sends cleanly.

Private files stay inside the app or site inbox. Your app controls access to shared folders, system pickers, and WebView boundaries. See [File transfers](https://connekt.mobra.dev/file-transfer), [Multipath and resume](https://connekt.mobra.dev/file-transfer#multipath-and-resume), [Progress and segments](https://connekt.mobra.dev/file-transfer#progress-and-segments), and [Storage, permissions and WebViews](https://connekt.mobra.dev/guide/storage-and-webviews).

## Connecting phones and custom transports

- **Android 5.0+** — Connect over ADB (USB debugging) or **Android USB Accessory (AOA)** without enabling ADB. See [Android USB (ADB & AOA)](https://connekt.mobra.dev/guide/android-usb).
- **iOS 15+ and macOS 13+** — Unlock the iPhone, trust the computer, and call `ConnektClient.start()` for automatic `usbmux` USB connections. macOS apps connect over WebSocket ([macOS setup](https://connekt.mobra.dev/sdks/ios#macos)).
- **Encrypted Wi-Fi and pairing** — Plug in once over USB to enroll pinned-TLS credentials automatically, or pair wirelessly with a 6-digit code, QR payload, or Hub approval. When you unplug, active sessions stay connected over encrypted Wi-Fi and prefer USB again when reconnected. [USB and wireless pairing](https://connekt.mobra.dev/guide/architecture#usb-pairing)
- **Connection policies and custom transports** — Restrict or prioritize paths with `transports` (`usb`, `lan`, or both), monitor live per-path health (`ConnectionInfo.paths`), or attach custom transports (such as Bluetooth or proprietary links) on Rust, Android, and Swift. [Multipath and failover](https://connekt.mobra.dev/guide/architecture#multipath-and-failover)

## Interactive demos

Try verified file drops, live video streaming, and multiplayer sync on a trusted network:

1. Download the **full** [demo archive](https://github.com/K0ST/Connekt/releases/latest) for your computer, extract it, and run `./connekt-hub` (`.\connekt-hub.exe` on Windows).
2. Open the [control panel](http://127.0.0.1:9527/) and the [Browser Companion](http://127.0.0.1:9527/m) in separate tabs.
3. Choose **Apps → File Drop** in the control panel, select the Browser Companion or a paired mobile demo app, and drop a file onto the page.

The full demo binary includes both web pages, while the Node.js and Python Hub SDKs bundle the pure headless runtime without demo pages. Native Android and iOS demo apps pair automatically over USB or wirelessly for encrypted Wi-Fi reconnection and multipath transfers. [USB and wireless pairing](https://connekt.mobra.dev/guide/architecture#usb-pairing)

[Build and run the demos](https://connekt.mobra.dev/guide/demos) · [Web source](examples/web-demo/) · [Android source](examples/android-demo/) · [iOS source](examples/ios-demo/)

### Connected devices and theme sync

https://github.com/user-attachments/assets/ff080564-e881-4c55-bb3f-dbbb7f3fc7f6

### Live video broadcast

https://github.com/user-attachments/assets/3bcab3e1-6ef8-46b9-afda-bf26bb35c6d4

### Ember Arena with four players

https://github.com/user-attachments/assets/e61a7d17-290c-45a5-91a8-f825af0a686d

### Inside the iOS demo

<table>
  <tr>
    <td align="center" width="25%">
      <a href="docs/assets/screenshots/ios-hub-light.png#gh-light-mode-only"><img alt="Connekt iOS — Live Topology" src="docs/assets/screenshots/ios-hub-light.png" width="100%" /></a>
      <a href="docs/assets/screenshots/ios-hub-dark.png#gh-dark-mode-only"><img alt="Connekt iOS — Live Topology" src="docs/assets/screenshots/ios-hub-dark.png" width="100%" /></a>
      <br /><sub><b>Live Topology</b><br />Auto Dark / Light</sub>
    </td>
    <td align="center" width="25%">
      <img alt="Connekt iOS — File Drop" src="docs/assets/screenshots/ios-file-drop.png" width="100%" />
      <br /><sub><b>File Drop</b><br />File transfer</sub>
    </td>
    <td align="center" width="25%">
      <img alt="Connekt iOS — Neon Pong" src="docs/assets/screenshots/ios-neon-pong.png" width="100%" />
      <br /><sub><b>Neon Pong</b><br />Multiplayer arcade</sub>
    </td>
    <td align="center" width="25%">
      <img alt="Connekt iOS — SDK API Reference" src="docs/assets/screenshots/ios-api-docs.png" width="100%" />
      <br /><sub><b>SDK API Reference</b><br />In-app examples</sub>
    </td>
  </tr>
</table>

## Security

Use Connekt on trusted devices and networks, and keep the Hub off the public internet. Paired Wi-Fi connections authenticate each app instance over pinned TLS; an `appId` separates projects but does not replace pairing.

If you use Connekt for debugging, [disable connections in release builds](https://connekt.mobra.dev/guide/no-op) with the Android or Swift no-op package so your app keeps the same calls with zero network code.

Follow the [security policy](.github/SECURITY.md) to report a vulnerability. Keep sensitive details out of public issues.

## Documentation

- [Getting started](https://connekt.mobra.dev/guide/getting-started) — Receive a log from a phone or browser on your computer.
- [File transfers](https://connekt.mobra.dev/file-transfer) — Verified delivery, multipath USB + Wi-Fi aggregation, and checkpoint resume.
- [Architecture & failover](https://connekt.mobra.dev/guide/architecture) — Pairing, connection policies, and link recovery.
- [API reference](https://connekt.mobra.dev/api) — Choose a recipient, send a request, stream bytes, or transfer files.
- [Control API](https://connekt.mobra.dev/control-api) and [wire protocol](https://connekt.mobra.dev/protocol) — Integrate external tools with a Hub or inspect how data travels.

## Contributing

[Report a bug](https://github.com/K0ST/Connekt/issues/new) with the SDK version, operating systems, connection type, and a small example that reproduces it.

For code changes, run `make help` to find the relevant commands. Run `make check` for the automated tests without phones. Swift tests run on macOS. In your pull request, describe what changed and what you tested.

[Device and release checks](docs/guide/release-checks.md) · [Release guide](docs/releasing.md)

## License

Connekt is available under the [MIT License](LICENSE). See [Third-party notices](THIRD_PARTY_NOTICES.md) for the licenses of bundled assets, including icons and fonts.
