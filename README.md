<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/connekt-logo-on-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/brand/connekt-logo-on-light.png" />
    <img alt="Connekt" src="docs/assets/brand/connekt-logo-on-light.png" height="56" />
  </picture>
</p>

<p align="center">
  <strong>High-efficiency, zero-config USB + LAN cross-device communication SDK for PC, Android, iOS, and Web.</strong>
</p>

<p align="center">
  <a href="https://github.com/K0ST/Connekt/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/K0ST/Connekt/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status" /></a>
  <a href="https://github.com/K0ST/Connekt/releases/latest"><img src="https://img.shields.io/github/v/release/K0ST/Connekt?style=flat-square&label=release&color=FF5A1F" alt="Latest Release" /></a>
  <a href="https://connekt.mobra.dev"><img src="https://img.shields.io/badge/docs-connekt.mobra.dev-1D4ED8?style=flat-square" alt="Documentation Website" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/K0ST/Connekt?style=flat-square&color=161619" alt="MIT License" /></a>
</p>

<p align="center">
  <a href="https://central.sonatype.com/artifact/dev.mobra.connekt/connekt-sdk"><img src="https://img.shields.io/maven-metadata/v?metadataUrl=https%3A%2F%2Frepo1.maven.org%2Fmaven2%2Fdev%2Fmobra%2Fconnekt%2Fconnekt-sdk%2Fmaven-metadata.xml&style=flat-square&label=Maven%20Central&color=2EA043" alt="Maven Central" /></a>
  <a href="Package.swift"><img src="https://img.shields.io/badge/SwiftPM-iOS%20%C2%B7%20macOS-F05138?style=flat-square" alt="SwiftPM" /></a>
  <a href="https://www.npmjs.com/package/@connekt/client"><img src="https://img.shields.io/npm/v/%40connekt%2Fclient?style=flat-square&label=npm&color=CB3837" alt="npm" /></a>
  <a href="https://pypi.org/project/connekt/"><img src="https://img.shields.io/pypi/v/connekt?style=flat-square&label=PyPI&color=3776AB" alt="PyPI" /></a>
  <a href="https://crates.io/crates/connekt-core"><img src="https://img.shields.io/crates/v/connekt-core?style=flat-square&label=crates.io&color=B7410E" alt="crates.io" /></a>
</p>

<p align="center">
  <a href="https://connekt.mobra.dev"><strong>Website &amp; Docs</strong></a> &nbsp;&middot;&nbsp;
  <a href="#why-connekt">Why Connekt</a> &nbsp;&middot;&nbsp;
  <a href="#choose-a-destination">Sending data</a> &nbsp;&middot;&nbsp;
  <a href="#architecture">Architecture</a> &nbsp;&middot;&nbsp;
  <a href="#quick-start">Quick Start</a> &nbsp;&middot;&nbsp;
  <a href="#interactive-demos">Demos</a>
</p>

<br />

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/hero-light.svg" />
    <img alt="Connekt Architecture Concept Diagram" src="docs/assets/hero-light.svg" width="100%" />
  </picture>
</p>

---

## Why Connekt

Connekt lets a computer, Android and iOS apps, and browser tabs exchange messages, make requests and send files. Run one Hub on your computer. Connect apps over USB or Wi-Fi and use the same channel names in Rust, Kotlin, Swift, TypeScript and Python.

- **USB and Wi-Fi** — Android connects through ADB and iOS through usbmuxd. With LAN enabled, mobile peers can switch to Wi-Fi when you unplug a cable. If both links drop, the Hub keeps a resumable session for 10 seconds by default.
- **One device or many** — Send to one peer, a list, or `*`. The Hub shares the payload across outgoing queues. A successful send counts queued messages, without confirming that each device processed them.
- **Multiple apps** — Run several apps on one device alongside Android Studio and `adb logcat`. Root access is unnecessary.
- **Optional release stubs** — `connekt-sdk-no-op` (Android) and `ConnektNoOp` (iOS) keep the API available without opening connections.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/failover-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/failover-light.svg" />
    <img alt="Connekt USB to LAN Wi-Fi Hot-Standby Failover Animation" src="docs/assets/failover-light.svg" width="100%" />
  </picture>
</p>

---

## Choose a destination

Use the same named channel on both ends. When you choose a recipient, the ID always comes first.

| What you want | Kotlin, Swift and JavaScript | Python and Rust |
| --- | --- | --- |
| Send to one device | `chat.sendTo(id, "hi")` | `chat.send_to(id, "hi")` |
| Send to selected devices | `chat.sendTo(ids, "hi")` | `chat.send_to(ids, "hi")` |
| Send to everyone | `chat.broadcast("hi")` | `chat.broadcast("hi")` |
| Ask one device for a reply | `chat.requestTo(id, "ping")` | `chat.request_to(id, "ping")` (Rust also takes a timeout) |
| Start a file transfer | `files.openStream(id, meta)` (Swift uses `to: id, meta: meta`) | `files.open_stream(id, meta)` |

On a phone or browser peer, `chat.send("hi")`, `chat.post("hi")` and `chat.request("ping")` always go to the PC. See [full examples by language](docs/api.md) for async calls and return values.

---

## Architecture

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/architecture-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/architecture-light.svg" />
    <img alt="Connekt System Architecture" src="docs/assets/architecture-light.svg" width="100%" />
  </picture>
</p>

- **Multi-app per device**: Multiple apps on the same phone (or multiple browser tabs) connect independently through one shared USB/LAN link without interfering with each other.
- **Link priority & privacy**: `USB` takes priority over `LAN` with automatic deduplication; LAN stays opt-in (`enableLan = false`) by default to avoid unsolicited iOS Local Network prompts.

---

## Quick Start

These examples use the SDKs in this checkout. The `v0.1.0` packages predate `sendTo`, `requestTo` and `broadcast`. Use the same source checkout for the Hub and your SDK.

### 1. Start the Hub

Run these commands in the repository root. Building the browser SDK requires Node.js 22.13+ and the Hub requires Rust and Cargo.

```bash
make build-js
make server
```

> **Security default & shutdown**: Control routes (`/`, `/api/v1/*`, `/api/v1/control`) are **loopback-only** with strict `Origin` checks by default (open `http://127.0.0.1:9527/` rather than `file://`), while device routes (`/ws`, `/sdk/connekt-peer.js`, `/m`) stay open on LAN. Pass `--lan-control` / `--auth-token` / `--allow-origin` for authenticated LAN Control access (see [`docs/control-api.md`](docs/control-api.md) and [`SECURITY.md`](SECURITY.md)). `connekt-hub` handles `SIGINT` and Unix `SIGTERM` cleanly, tearing down Bonjour children and `adb reverse` tunnels before exit.

**Try it on one computer.** Keep the full Hub running and open [the browser peer](http://127.0.0.1:9527/m) in a tab. It connects automatically and echoes requests. Skip to step 3 and run the Node.js or Python example in a second terminal. With only this tab connected, you should see `ping`.

### 2. Connect your own app (optional)

Use one of these alternatives to the browser demo. Register the handler once and keep the app running. Call `echo.cancel()` to stop handling requests.

<details open>
<summary><strong>iOS — Swift (<code>Connekt</code> / <code>ConnektNoOp</code>)</strong> &nbsp;&middot;&nbsp; SwiftPM, 0 deps</summary>

Add the local checkout in Xcode or adjust this path in `Package.swift`.

```swift
.package(path: "../Connekt")
```

Link `Connekt` for this example. If a separate release target links only the stub, import `ConnektNoOp` there.

```swift
import Connekt

let echo = Connekt.channel("echo").onRequest { request in
    request.payload
}
Connekt.start()
```

</details>

<details>
<summary><strong>Android — Kotlin (<code>dev.mobra.connekt:connekt-sdk</code>)</strong> &nbsp;&middot;&nbsp; Maven Central, auto-init over ADB</summary>

Use [the Demo settings](examples/android-demo/settings.gradle.kts) to include the local `clients/android` build. Adjust the path, then add these dependencies to your app.

```kotlin
debugImplementation("dev.mobra.connekt:connekt-sdk:local")
releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:local")
```

```kotlin
import dev.mobra.connekt.Connekt

// Register after auto-initialization, for example in Activity.onCreate().
val echo = Connekt.channel("echo").onRequest { request -> request.payload }
```

</details>

<details>
<summary><strong>Browser / H5 — TypeScript (<code>@connekt/client/peer</code>)</strong> &nbsp;&middot;&nbsp; npm or zero-install <code>/sdk/connekt-peer.js</code></summary>

```bash
npm install /path/to/Connekt/clients/js
```

```ts
import { Connekt } from "@connekt/client/peer";

// On a phone, replace 127.0.0.1 with the PC's LAN address.
const echo = Connekt.channel("echo").onRequest(request => request.payload);
await Connekt.connect({ url: "ws://127.0.0.1:9527/ws" });
```

</details>

### 3. Send a request from the PC

Use `requestTo(peerId, "ping")` to ask one device for a reply. Python and Rust spell it `request_to`. On Android, iOS and the browser peer, `request("ping")` is a shortcut for asking the PC.

In your own project, replace `/path/to/Connekt` with the path to your checkout. These examples call the first connected peer on the Hub from step 1. With multiple devices, select the intended `peer_id` from the list.

<details open>
<summary><strong>TypeScript — <code>@connekt/client</code></strong> &nbsp;&middot;&nbsp; npm, Node 22.6+ / Browser, 0 deps</summary>

```bash
npm install /path/to/Connekt/clients/js
```

Save as `ping.mjs` and run `node ping.mjs`.

```ts
import { ConnektClient } from "@connekt/client";

const client = await ConnektClient.connect();
try {
  const peer = (await client.refreshPeers()).find(p => p.transports.length > 0);
  if (!peer) throw new Error("Open http://127.0.0.1:9527/m first");
  const reply = await client.channel("echo").requestTo(peer.peer_id, "ping");
  console.log(reply.text); // ping
} finally {
  client.close();
}
```

</details>

<details>
<summary><strong>Python 3.9+ — <code>connekt</code></strong> &nbsp;&middot;&nbsp; PyPI, stdlib only, 0 deps</summary>

```bash
python3 -m venv .venv
source .venv/bin/activate
python -m pip install /path/to/Connekt/clients/python
```

```python
from connekt import ConnektClient

with ConnektClient() as client:
    peer = next((p for p in client.refresh_peers() if p.transports), None)
    if peer is None:
        raise SystemExit("Open http://127.0.0.1:9527/m first")
    reply = client.channel("echo").request_to(peer.peer_id, "ping")
    print(reply.text)  # ping
```

</details>

<details>
<summary><strong>Rust — <code>connekt-core</code></strong> &nbsp;&middot;&nbsp; crates.io, embed Hub in-process</summary>

This program runs its own USB Hub. Stop the standalone Hub first, then send an `echo` request from a mobile app to the PC.

```bash
cargo add --path /path/to/Connekt/server/connekt-core
cargo add tokio --features full
```

```rust
use connekt_core::{AdbConfig, ConnektHub, UsbmuxConfig};
use std::time::Duration;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::builder()
        .with_adb(AdbConfig::default())
        .with_usbmux(UsbmuxConfig::default())
        .start()
        .await?;
    hub.channel("echo").on_request(|req| async move { Ok(req.payload) }).await;
    tokio::signal::ctrl_c().await?;
    hub.shutdown_and_wait(Duration::from_secs(2)).await;
    Ok(())
}
```

</details>

---

## Interactive Demos

All recordings below capture **4 live devices connected simultaneously over USB + LAN**: **PC Web Debugger** (Hub Host), **iPhone 16 Pro Max** (iOS Native · `usbmux`), **Huawei** (Android Native · `adb`), and **Samsung** (Mobile Web H5 · `LAN`).

### Live Topology, RPC & Instant Theme Sync

Multi-device discovery, bidirectional `Request / Response` calls, and instant Dark / Light theme synchronization across all four screens.

https://github.com/user-attachments/assets/ff080564-e881-4c55-bb3f-dbbb7f3fc7f6

### Live Video Broadcast

Zero-copy `Binary Streams` fanning out a live 24fps video stream from PC to iOS, Android, and Web in parallel.

https://github.com/user-attachments/assets/3bcab3e1-6ef8-46b9-afda-bf26bb35c6d4

### Ember Arena (4-Player Real-Time Sync)

60fps multi-device state sync and touch-joystick input routed across USB and LAN with frame-locked timers and explosions.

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
      <br /><sub><b>File Drop</b><br />Zero-Copy Binary Stream</sub>
    </td>
    <td align="center" width="25%">
      <img alt="Connekt iOS — Neon Pong" src="docs/assets/screenshots/ios-neon-pong.png" width="100%" />
      <br /><sub><b>Neon Pong</b><br />4-Wall 60fps Arcade</sub>
    </td>
    <td align="center" width="25%">
      <img alt="Connekt iOS — SDK API Reference" src="docs/assets/screenshots/ios-api-docs.png" width="100%" />
      <br /><sub><b>SDK API Reference</b><br />5-Language In-App Docs</sub>
    </td>
  </tr>
</table>

### Run Locally

Isolated reference apps live under [`examples/`](examples/) and share five live scenes (**Live Topology**, **File Drop**, **Live Video**, **Ember Arena**, **Neon Pong**):

- **[`examples/web-demo`](examples/web-demo/)** — PC Web Debugger (`/`) and zero-install H5 Companion (`/m`).
  File Drop in each browser tab shares 128 MiB across incoming files and keeps up to 20 recent entries with up to 128 MiB of downloads. Save important downloads before older entries expire. For larger files, stream to disk with a native SDK.
- **[`examples/android-demo`](examples/android-demo/)** — Jetpack Compose app with side-by-side `appA` / `appB` flavors on one unrooted phone.
- **[`examples/ios-demo`](examples/ios-demo/)** — SwiftUI app (`ConnektDemo.xcodeproj`) over `usbmuxd` USB and LAN/Bonjour.

```bash
make server         # Hub + Web Debugger (http://127.0.0.1:9527 and /m)
make demo-android   # Install Android demo apps (appA & appB) via ADB
make demo-ios       # Open iOS demo in Xcode (or `make ios-sim` for Simulator)
```

---

## Development & Verification

The full check needs Rust, Node.js 22.13+ for the source build, Python 3.9+, JDK 17 and the Android SDK. On macOS it also runs Swift tests. For a single SDK, use the individual commands below. Run `npm ci --prefix docs` once before building the docs.

```bash
make check          # Build & test Rust, TS, Python, Android (+No-Op), and iOS SwiftPM
make check-release  # Test the candidate packages and run the three-phone checks on macOS
make release-local  # Package & consumer-verify every SDK locally
make docs-build     # Build VitePress documentation site
```

Before tagging a release, follow the [release checklist](docs/guide/release-checks.md). It covers two Android phones, an iPhone and a Web peer. Use `make check-release INSTALL=1` to update both Android demos on each test phone. Add `UNPLUG=1` to test a physical iPhone cable change during a file transfer.

Run individual test suites per component:

```bash
# Rust Hub & Core (protocol_interop, session_reliability, request_lifecycle, limits_and_backpressure, stream_integration, security_policy, process_lifecycle)
cargo test --manifest-path server/Cargo.toml --workspace --locked
cargo test --manifest-path server/Cargo.toml -p connekt-hub --no-default-features --locked

# TypeScript / JS (unit-only: protocol, connection, streams, web-demo-security; or full Hub-backed `npm test`)
(cd clients/js && npm run test:unit)
(cd clients/js && npm test)

# Python (connection lifecycle, stream isolation, sidecar E2E)
(cd clients/python && PYTHONPATH=. python3 -m unittest discover -s tests -v)

# Android SDK + No-Op parity contract + API 21 Lint
./clients/android/gradlew -p clients/android \
  :connekt-sdk:testDebugUnitTest :connekt-sdk:lintDebug \
  :connekt-sdk-no-op:testDebugUnitTest :connekt-sdk-no-op:lintDebug :connekt-sdk-no-op:compileReleaseKotlin --no-daemon

# iOS / macOS SwiftPM (Connekt & ConnektNoOp)
swift test --package-path . && swift test --package-path clients/ios
```

### Test on an Android phone

After `make check`, stop any standalone Hub using the default USB port. The test starts its own Hub. Use the serial shown in `adb devices` to choose the phone.

```bash
python3 tools/check/e2e-device.py --serial SERIAL --install --launch --primary-app a
```

This installs both debug demos and brings A to the foreground. For later runs, omit `--install`. Use `--primary-app b` to switch the foreground app. If Android pauses a background demo, open it again to resume communication.

### Repository Structure

```text
connekt/
├── Package.swift            # Root SwiftPM entry point (Connekt & ConnektNoOp)
├── Makefile                 # check, release-local, server, demo-android, demo-ios, e2e
├── VERSION                  # Canonical version shared across all manifests
├── server/
│   ├── connekt-core/        # Rust Hub library (ADB, usbmuxd, LAN WS, routing, streams)
│   └── connekt-hub/         # Standalone Hub / Sidecar binary
├── clients/                 # Pure distributable SDKs (zero demo code)
│   ├── android/             # connekt-sdk & connekt-sdk-no-op
│   ├── ios/                 # Connekt & ConnektNoOp + PrivacyInfo.xcprivacy
│   ├── js/                  # @connekt/client
│   └── python/              # connekt
├── examples/                # Isolated demos (android-demo, ios-demo, web-demo)
├── docs/                    # Website & SDK documentation (https://connekt.mobra.dev)
└── tools/                   # Verification & release scripts
```

---

## Documentation

Full guides, SDK tutorials, and searchable API references are hosted at **[connekt.mobra.dev](https://connekt.mobra.dev)**:

- **[Getting Started](https://connekt.mobra.dev/guide/getting-started)** & **[Architecture & Failover](https://connekt.mobra.dev/guide/architecture)**
- **[Unified API Contract](https://connekt.mobra.dev/api)** ([`docs/api.md`](docs/api.md)) — Cross-platform API across all 6 targets.
- **[Wire Protocol Specification](https://connekt.mobra.dev/protocol)** ([`docs/protocol.md`](docs/protocol.md)) — Compact binary framing, header layout, and stream lifecycle.
- **[PC Control API](https://connekt.mobra.dev/control-api)** ([`docs/control-api.md`](docs/control-api.md)) — REST endpoints, `/api/v1/control` WS events, auth/CORS flags, and binary streams.
- **[Security Policy](SECURITY.md)** — Loopback-only Control default, LAN Bearer auth, Origin enforcement, USB trust precedence, and vulnerability reporting.
- **SDK Guides**: **[iOS](https://connekt.mobra.dev/sdks/ios)** · **[Android](https://connekt.mobra.dev/sdks/android)** · **[TypeScript & Web](https://connekt.mobra.dev/sdks/typescript)** · **[Python](https://connekt.mobra.dev/sdks/python)** · **[Rust](https://connekt.mobra.dev/sdks/rust)**

---

## Roadmap

- [x] Compact binary wire protocol (`Messages`, `Request / Response`, `Binary Streams`)
- [x] Rust Hub (`connekt-core` + full & headless `connekt-hub`)
- [x] Dual-link USB (`ADB reverse` / `usbmuxd`) + LAN (`WS` / `UDP` / `Bonjour`) failover
- [x] Pure SDKs across Android (`+no-op`), iOS (`+ConnektNoOp`), TypeScript, and Python
- [x] End-to-end local packaging & isolated consumer verification (`make release-local`)
- [x] Multi-device recorded demo showcases (PC + iOS + Android + Web)
- [x] Publish `v0.1.0` to crates.io, Maven Central, npm, SwiftPM, and PyPI
- [x] Automated CI release artifacts (macOS / Linux / Windows `connekt-hub` + Android Demo APKs)
- [ ] Authenticated WAN WebSocket relay transport (`TransportKind::Relay`)

---

## Contributing & License

Run `make check` before opening a pull request. Released under the [MIT License](LICENSE).
