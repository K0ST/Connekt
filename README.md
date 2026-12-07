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
  <a href="#quick-start">Quick start</a> &nbsp;&middot;&nbsp;
  <a href="#sdks">SDKs</a> &nbsp;&middot;&nbsp;
  <a href="#interactive-demos">Demos</a> &nbsp;&middot;&nbsp;
  <a href="https://connekt.mobra.dev/">Documentation</a>
</p>

Add Connekt to your desktop tool and the apps it talks to. Your tool can start the Hub automatically or embed it directly in Rust. Each app or browser tab gets its own address. Android and iOS use USB by default. [Enable Wi-Fi](https://connekt.mobra.dev/guide/architecture#what-happens-when-you-unplug) to stay connected when you unplug.

<p align="center">
  <a href="docs/assets/hero-light.svg#gh-light-mode-only"><img alt="Connekt Architecture Concept Diagram" src="docs/assets/hero-light.svg" width="100%" /></a>
  <a href="docs/assets/hero-dark.svg#gh-dark-mode-only"><img alt="Connekt Architecture Concept Diagram" src="docs/assets/hero-dark.svg" width="100%" /></a>
</p>

## Quick start

Try Connekt 0.3.0 on one computer. Your desktop app creates a **Hub** and a browser tab joins as a **Client**. You can also [use a plain HTML file or a phone](https://connekt.mobra.dev/guide/getting-started).

### Desktop app

Run `npm install @connekt/hub` in a Node.js 22.6+ project. Save this as `hub.mjs`, run `node hub.mjs` and leave the terminal open.

```js
import { ConnektHub } from "@connekt/hub";

const hub = await ConnektHub.create();
hub.channel("echo").onRequest(request => request.payload);
console.log("Local Web Client URL", hub.url);
process.once("SIGINT", () => hub.close());
```

npm installs the matching Hub on macOS (Apple silicon and Intel), Windows x64 and Linux x64 with compatible glibc. The first call starts the installed Hub offline.

### Browser tab

Run `npm install @connekt/client` in your web project. Run this code in the browser and paste the WebSocket address printed by the desktop app. The browser console should show `ping`.

```js
import { ConnektClient } from "@connekt/client";

const url = prompt("Paste the Hub URL");
const client = await ConnektClient.connect({ url });
try {
  const reply = await client.channel("echo").request("ping");
  console.log(reply.text);
} finally {
  client.disconnect();
}
```

Press Ctrl+C in the desktop terminal to stop the Hub.

## SDKs

| Role | Platform guide | Name | Package&nbsp;registry |
| --- | --- | --- | --- |
| Hub | [Node.js / Electron](docs/sdks/typescript.md) | `@connekt/hub` | [![npm @connekt/hub](https://img.shields.io/npm/v/%40connekt%2Fhub?style=flat-square&label=npm%20Hub&color=CB3837)](https://www.npmjs.com/package/@connekt/hub) |
| Hub | [Python 3.9+](docs/sdks/python.md) | `connekt-hub` | [![PyPI connekt-hub](https://img.shields.io/pypi/v/connekt-hub?style=flat-square&label=PyPI&color=3776AB)](https://pypi.org/project/connekt-hub/) |
| Hub | [Rust](docs/sdks/rust.md) | `connekt-hub` | [![crates.io connekt-hub](https://img.shields.io/crates/v/connekt-hub?style=flat-square&label=crates.io&color=B7410E)](https://crates.io/crates/connekt-hub) |
| Client | [Web](docs/sdks/web.md) | `@connekt/client` | [![npm @connekt/client](https://img.shields.io/npm/v/%40connekt%2Fclient?style=flat-square&label=npm%20Client&color=CB3837)](https://www.npmjs.com/package/@connekt/client) |
| Client | [Android](docs/sdks/android.md) | `dev.mobra:connekt-client`<br>`dev.mobra:connekt-client-no-op` | [![Maven Central dev.mobra:connekt-client](https://img.shields.io/maven-central/v/dev.mobra/connekt-client?style=flat-square&label=Maven%20Central&color=2EA043)](https://central.sonatype.com/artifact/dev.mobra/connekt-client) |
| Client | [iOS / macOS](docs/sdks/ios.md) | `ConnektClient`<br>`ConnektClientNoOp` | [![Listed on Swift Package Index](https://img.shields.io/badge/Swift%20Package%20Index-listed-F05138?style=flat-square)](https://swiftpackageindex.com/K0ST/Connekt) |

See [API Reference](https://connekt.mobra.dev/api) and [Architecture & Failover](https://connekt.mobra.dev/guide/architecture) for details.

## Interactive demos

[Run the demos](https://connekt.mobra.dev/guide/demos#build-run) to try file transfers, live video and multiplayer games. Explore the source for [Web](examples/web-demo/), [Android](examples/android-demo/) or [iOS](examples/ios-demo/).

### Connected devices and theme sync

https://github.com/user-attachments/assets/ff080564-e881-4c55-bb3f-dbbb7f3fc7f6

### Live Video Broadcast

https://github.com/user-attachments/assets/3bcab3e1-6ef8-46b9-afda-bf26bb35c6d4

### Ember Arena (4-Player Real-Time Sync)

https://github.com/user-attachments/assets/e61a7d17-290c-45a5-91a8-f825af0a686d

### Native Mobile Showcase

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

## Development

Run `make help` for shortcuts and `make check` for the automated test suite. Before tagging a release, see [Release Checks](docs/guide/release-checks.md) and [Releasing](docs/releasing.md).

[Security](.github/SECURITY.md) · [MIT License](LICENSE) · [Third-Party Notices](THIRD_PARTY_NOTICES.md)
