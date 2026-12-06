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

Run the Connekt Hub on your computer to connect Android apps, iOS apps, and browser tabs under one channel API.
Mobile SDKs use **USB by default** (zero root, zero iOS Local Network prompt); enable LAN Wi-Fi on a trusted network for automatic handover when unplugged.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/hero-light.svg" />
    <img alt="Connekt Architecture Concept Diagram" src="docs/assets/hero-light.svg" width="100%" />
  </picture>
</p>

## Quick start

1. **Start the Hub.** Download `connekt-hub` from [GitHub Releases](https://github.com/K0ST/Connekt/releases/latest) and run `./connekt-hub` (or `make server` from source).
2. **Connect a peer** from your Android app, iOS app, or browser (`@connekt/client/peer`) and register an `echo` handler.
3. **Call it from your computer** (`npm install @connekt/client` on Node.js 22.6+):

```js
import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect();
try {
  const peer = (await client.refreshPeers()).find((p) => p.transports.length > 0);
  if (!peer) throw new Error("No connected peers.");
  const reply = await client.channel("echo").requestTo(peer.peer_id, "ping");
  console.log(reply.text); // ping
} finally {
  client.close();
}
```

See the [Getting Started guide](https://connekt.mobra.dev/guide/getting-started) for messages, RPC, and binary streams across all five languages.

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

Optional sample apps built on top of the SDKs (not part of the core runtime) — see the [Interactive Demos guide](https://connekt.mobra.dev/guide/demos), try the [Web Demo](examples/web-demo/), install the [Android demos](examples/android-demo/) with `make demo-android`, or open the [iOS demo](examples/ios-demo/) with `make demo-ios`.

### Live Topology, RPC & Instant Theme Sync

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
