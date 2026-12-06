<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/connekt-logo-on-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/brand/connekt-logo-on-light.png" />
    <img alt="Connekt" src="docs/assets/brand/connekt-logo-on-light.png" height="56" />
  </picture>
</p>

<p align="center">
  <strong>Send messages, make requests and transfer files between your computer, mobile apps and browsers over USB or Wi-Fi.</strong>
</p>

<p align="center">
  <a href="https://github.com/K0ST/Connekt/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/K0ST/Connekt/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status" /></a>
  <a href="https://github.com/K0ST/Connekt/releases/latest"><img src="https://img.shields.io/github/v/release/K0ST/Connekt?style=flat-square&label=release&color=FF5A1F" alt="Latest Release" /></a>
  <a href="https://connekt.mobra.dev"><img src="https://img.shields.io/badge/docs-connekt.mobra.dev-1D4ED8?style=flat-square" alt="Documentation Website" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/K0ST/Connekt?style=flat-square&color=161619" alt="MIT License" /></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> &nbsp;&middot;&nbsp;
  <a href="#connect-your-app">SDK guides</a> &nbsp;&middot;&nbsp;
  <a href="#interactive-demos">Demos</a> &nbsp;&middot;&nbsp;
  <a href="https://connekt.mobra.dev/">Documentation</a>
</p>

Run the Connekt Hub on your computer to connect Android apps, iOS apps and browser tabs.
Each app or tab has its own ID. Send a command to one app, share a file with a group or broadcast a message to everyone.

Mobile SDKs use USB by default. Enable Wi-Fi on a trusted network to keep working when you unplug a phone.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/hero-light.svg" />
    <img alt="Connekt Architecture Concept Diagram" src="docs/assets/hero-light.svg" width="100%" />
  </picture>
</p>

## Quick start

Try a round trip on one computer. You need Git, Make, Rust with Cargo, Node.js 22.13+ and a browser.
Use the Hub and SDK from the same checkout. The `v0.1.0` release uses older method names.

**1. Start the Hub.** Run these commands and leave the terminal open.

```bash
git clone https://github.com/K0ST/Connekt.git
cd Connekt
make build-js
make server
```

**2. Open the [browser demo](http://127.0.0.1:9527/m)** in a single tab. It connects to the Hub and echoes requests on the `echo` channel. The [Web Debugger](http://127.0.0.1:9527/) shows connected apps.

**3. Send a request.** In the repository root, save this as `ping.mjs` and run `node ping.mjs` in a second terminal.

```js
import { ConnektClient } from "./clients/js/dist/index.js";

const client = await ConnektClient.connect();
try {
  const tabs = (await client.refreshPeers()).filter(
    p => p.platform === "web" && p.transports.length > 0
  );
  if (tabs.length !== 1) throw new Error("Open exactly one browser demo tab at /m");
  const reply = await client.channel("echo").requestTo(tabs[0].peer_id, "ping");
  console.log(reply.text);
} finally {
  client.close();
}
```

You should see `ping`. If you get stuck, see [connection troubleshooting](https://connekt.mobra.dev/guide/getting-started#if-the-request-fails).

## Connect your app

| What you want to do | Guide |
| --- | --- |
| Connect a mobile app over USB or Wi-Fi | [Android](https://connekt.mobra.dev/sdks/android) · [iOS](https://connekt.mobra.dev/sdks/ios) |
| Connect a browser tab as a device | [Web peer](https://connekt.mobra.dev/sdks/typescript) |
| Control the Hub from a desktop tool or test script | [Node.js](https://connekt.mobra.dev/sdks/typescript) · [Python](https://connekt.mobra.dev/sdks/python) |
| Run the Hub inside your own process | [Rust](https://connekt.mobra.dev/sdks/rust) |
| Keep debugging connections out of release builds | [Android and iOS no-op SDKs](https://connekt.mobra.dev/guide/no-op) |

See the [API examples](https://connekt.mobra.dev/api) for choosing recipients, sending files and handling replies. The [architecture guide](https://connekt.mobra.dev/guide/architecture) explains how USB and Wi-Fi work together.

## Interactive demos

With the Hub running, try the [Web Demo](examples/web-demo/), install both [Android demos](examples/android-demo/) with `make demo-android` or open the [iOS demo](examples/ios-demo/) in Xcode with `make demo-ios`.

### Live Topology, RPC & Instant Theme Sync

Discover connected apps, send a request and switch themes across four screens.

https://github.com/user-attachments/assets/ff080564-e881-4c55-bb3f-dbbb7f3fc7f6

### Live Video Broadcast

Stream video from the computer to iOS, Android and a browser at the same time.

https://github.com/user-attachments/assets/3bcab3e1-6ef8-46b9-afda-bf26bb35c6d4

### Ember Arena (4-Player Real-Time Sync)

Use phones as controllers and share game state across USB and Wi-Fi.

https://github.com/user-attachments/assets/e61a7d17-290c-45a5-91a8-f825af0a686d

### Native Mobile Showcase

<table>
  <tr>
    <td align="center" width="25%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/assets/screenshots/ios-hub-dark.png" />
        <source media="(prefers-color-scheme: light)" srcset="docs/assets/screenshots/ios-hub-light.png" />
        <img alt="Connekt iOS — Live Topology" src="docs/assets/screenshots/ios-hub-light.png" width="100%" />
      </picture>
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

## Development

Run `make help` for available commands and `make check` for automated tests without phones.
Before tagging a release, follow the [release checklist](docs/guide/release-checks.md) for `make check-release` and [packaging instructions](docs/releasing.md).

[Security and reporting](.github/SECURITY.md) · [MIT license](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)
