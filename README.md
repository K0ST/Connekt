<p align="center">
  <a href="docs/assets/brand/connekt-logo-on-light.png#gh-light-mode-only"><img alt="Connekt" src="docs/assets/brand/connekt-logo-on-light.png" height="56" /></a>
  <a href="docs/assets/brand/connekt-logo-on-dark.png#gh-dark-mode-only"><img alt="Connekt" src="docs/assets/brand/connekt-logo-on-dark.png" height="56" /></a>
</p>

<p align="center">
  <strong>Send messages, make requests, and stream files between your computer, mobile apps, and browsers over USB or optional Wi-Fi.</strong>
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

Your desktop tool creates a **Hub**. Each app or browser tab connects as a **Client** with its own address. Even on one phone, you can ask one app for its state while another keeps sending logs.

Android and iOS use USB by default. Enable Wi-Fi on both ends to [stay connected when you unplug](#connecting-phones). Browsers connect over a WebSocket.

<p align="center">
  <a href="docs/assets/hero-light.svg#gh-light-mode-only"><img alt="Connekt Architecture Concept Diagram" src="docs/assets/hero-light.svg" width="100%" /></a>
  <a href="docs/assets/hero-dark.svg#gh-dark-mode-only"><img alt="Connekt Architecture Concept Diagram" src="docs/assets/hero-dark.svg" width="100%" /></a>
</p>

## What you can build

| Your tool | What it does | How it works |
| --- | --- | --- |
| Debug panel | Show phone logs on your computer and change a setting on several screens. | Send a message to one app or broadcast it to everyone. |
| Test runner | Ask two versions of an app for their current settings and compare the replies. | Send a request to each Client and wait for its reply. |
| File viewer | Copy a recording from a phone or show a live preview in a browser. | Read a stream one chunk at a time. |

Use a request when you need confirmation. Sending a message alone cannot tell you whether the app applied the change. [Delivery and error handling](https://connekt.mobra.dev/api#what-success-failure-mean)

## SDKs

Choose a **Hub SDK** for the app that starts and stops the Hub. Use a **Client SDK** for each app that connects to it. In Electron, the main process creates the Hub and passes `hub.url` to each renderer.

| Role | Platform guide | Name | Package&nbsp;registry |
| --- | --- | --- | --- |
| Hub | [Node.js / Electron](docs/sdks/typescript.md) | `@connekt/hub` | [![npm @connekt/hub](https://img.shields.io/npm/v/%40connekt%2Fhub?style=flat-square&label=npm%20Hub&color=CB3837)](https://www.npmjs.com/package/@connekt/hub) |
| Hub | [Python 3.9+](docs/sdks/python.md) | `connekt-hub` | [![PyPI connekt-hub](https://img.shields.io/pypi/v/connekt-hub?style=flat-square&label=PyPI&color=3776AB)](https://pypi.org/project/connekt-hub/) |
| Hub | [Rust](docs/sdks/rust.md) | `connekt-hub` | [![crates.io connekt-hub](https://img.shields.io/crates/v/connekt-hub?style=flat-square&label=crates.io&color=B7410E)](https://crates.io/crates/connekt-hub) |
| Client | [Web](docs/sdks/web.md) | `@connekt/client` | [![npm @connekt/client](https://img.shields.io/npm/v/%40connekt%2Fclient?style=flat-square&label=npm%20Client&color=CB3837)](https://www.npmjs.com/package/@connekt/client) |
| Client | [Android](docs/sdks/android.md) | `dev.mobra:connekt-client`<br>`dev.mobra:connekt-client-no-op` | [![Maven Central dev.mobra:connekt-client](https://img.shields.io/maven-central/v/dev.mobra/connekt-client?style=flat-square&label=Maven%20Central&color=2EA043)](https://central.sonatype.com/artifact/dev.mobra/connekt-client) |
| Client | [iOS / macOS](docs/sdks/ios.md) | `ConnektClient`<br>`ConnektClientNoOp` | [![Listed on Swift Package Index](https://img.shields.io/badge/Swift%20Package%20Index-listed-F05138?style=flat-square)](https://swiftpackageindex.com/K0ST/Connekt) |

Node.js and Python install a Hub for macOS (Apple silicon or Intel), Windows x64 or Linux x64 with a compatible glibc. Rust runs the Hub inside your program. [Enable Web Clients in Rust](https://connekt.mobra.dev/sdks/rust#enable-wi-fi-and-web-clients) if you need a browser connection.

## Connecting phones

- **Android 5.0+** — Enable USB debugging, approve the computer and open your debug build. If the phone is missing, check that `adb devices` shows it as `device`.
- **iOS 15+** — Unlock the phone, trust the computer and call `ConnektClient.start()` when the app launches. Swift apps on macOS 13+ use a WebSocket address.
- **Switching to Wi-Fi** — Enable Wi-Fi on both the Hub and the mobile Client. Check that both links reach the same Hub before unplugging. The app keeps its address and prefers USB again when you reconnect. [What happens if both connections drop](https://connekt.mobra.dev/guide/architecture#if-the-connection-drops)

<!-- Add featured tools here when the example collection is ready. -->

## Interactive demos

Try File Drop with two browser tabs on a trusted network.

1. Download the **full** [demo archive](https://github.com/K0ST/Connekt/releases/latest) for your computer, extract it and run `./connekt-hub` (`.\connekt-hub.exe` on Windows).
2. Open the [control panel](http://127.0.0.1:9527/) and the [Browser Companion](http://127.0.0.1:9527/m) in separate tabs.
3. Choose **Apps → File Drop** in the control panel, select the Browser Companion and drop a file onto the page.

The demo includes both pages and accepts local network connections by default. The Node.js and Python Hub SDKs serve the Web Client module without the demo pages.

[Build and run the demos](https://connekt.mobra.dev/guide/demos#build-run) · [Web source](examples/web-demo/) · [Android source](examples/android-demo/) · [iOS source](examples/ios-demo/)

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

Use Connekt on trusted devices and networks. Keep the Hub off the public internet. An app ID separates projects. It cannot verify who is connecting.

If you use Connekt for debugging, [disable connections in release builds](https://connekt.mobra.dev/guide/no-op) with the Android or Swift no-op package. Your app can keep the same calls.

Follow the [security policy](.github/SECURITY.md) to report a vulnerability. Keep sensitive details out of public issues.

## Documentation

- [Getting started](https://connekt.mobra.dev/guide/getting-started) — Receive a log from a phone or browser on your computer.
- [API reference](https://connekt.mobra.dev/api) — Choose a recipient, send a request or handle a file.
- [Control API](https://connekt.mobra.dev/control-api) and [wire protocol](https://connekt.mobra.dev/protocol) — Integrate other tools with a Hub or inspect how data travels.

## Contributing

[Report a bug](https://github.com/K0ST/Connekt/issues/new) with the SDK version, operating systems, connection type and a small example that reproduces it.

For code changes, run `make help` to find the relevant commands. Run `make check` for the automated tests without phones. Swift tests run on macOS. In your pull request, describe what changed and what you tested.

[Device and release checks](docs/guide/release-checks.md) · [Release guide](docs/releasing.md)

## License

Connekt is available under the [MIT License](LICENSE). See [Third-party notices](THIRD_PARTY_NOTICES.md) for the licenses of bundled assets, including icons and fonts.
