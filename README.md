<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/connekt-logo-on-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/brand/connekt-logo-on-light.png" />
    <img alt="Connekt" src="docs/assets/brand/connekt-logo-on-light.png" height="56" />
  </picture>
</p>

<p align="center">
  <strong>Send messages, make requests, and stream files between your computer, mobile apps, and browsers over USB or optional Wi-Fi.</strong>
</p>

<p align="center">
  <a href="https://github.com/K0ST/Connekt/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/K0ST/Connekt/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status" /></a>
  <a href="https://github.com/K0ST/Connekt/releases/latest"><img src="https://img.shields.io/github/v/release/K0ST/Connekt?style=flat-square&label=release&color=FF5A1F" alt="Latest Release" /></a>
  <a href="https://connekt.mobra.dev"><img src="https://img.shields.io/badge/docs-connekt.mobra.dev-1D4ED8?style=flat-square" alt="Documentation Website" /></a>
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
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/hero-light.svg" />
    <img alt="Connekt Architecture Concept Diagram" src="docs/assets/hero-light.svg" width="100%" />
  </picture>
</p>

## Quick start

[Add Connekt to your project](https://connekt.mobra.dev/guide/getting-started) to send your first message from a mobile app to your desktop tool.

To try the **browser demo** on one computer, use Node.js 22.6+ and a browser.

1. Download and extract the full [`connekt-hub` archive](https://github.com/K0ST/Connekt/releases/latest) for your system. Run `./connekt-hub` (`.\connekt-hub.exe` on Windows) and leave it running.
2. Open [http://127.0.0.1:9527/m](http://127.0.0.1:9527/m) in one browser tab. This page automatically replies to `echo` requests.
3. In a second terminal, run `npm install @connekt/client`. Save this as `ping.mjs` in the same folder.

```js
import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect();
try {
  const tabs = (await client.refreshPeers()).filter(
    (p) => p.platform === "web" && p.transports.length > 0
  );
  if (tabs.length !== 1) {
    throw new Error("Open exactly one Hub /m tab.");
  }

  const echo = client.channel("echo");
  const reply = await echo.requestTo(tabs[0].peer_id, "ping");
  console.log(reply.text);
} finally {
  client.close();
}
```

Run `node ping.mjs`. The terminal should print **`ping`**, the reply from the browser.

## SDKs

| Platform | Package | Guide |
| :--- | :--- | :--- |
| **Android (Kotlin)** | `dev.mobra.connekt:connekt-sdk:0.2.0` (`connekt-sdk-no-op`) | [Android](https://connekt.mobra.dev/sdks/android) · [No-Op](https://connekt.mobra.dev/guide/no-op) |
| **iOS & macOS (Swift)** | `Connekt` / `ConnektNoOp` (SwiftPM `0.2.0`) | [iOS & macOS](https://connekt.mobra.dev/sdks/ios) · [No-Op](https://connekt.mobra.dev/guide/no-op) |
| **TypeScript & Web** | `@connekt/client` (`.`, `/peer`, `/sidecar`, `/protocol`) | [TypeScript & Web](https://connekt.mobra.dev/sdks/typescript) |
| **Python 3.9+** | `connekt` (stdlib only) | [Python](https://connekt.mobra.dev/sdks/python) |
| **Rust Core** | `connekt-core` | [Rust](https://connekt.mobra.dev/sdks/rust) |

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

Run `make help` for shortcuts and `make check` for the automated test suite. Before tagging a release, see [Release Checks](docs/guide/release-checks.md) and [Releasing](docs/releasing.md).

[Security](.github/SECURITY.md) · [MIT License](LICENSE) · [Third-Party Notices](THIRD_PARTY_NOTICES.md)
