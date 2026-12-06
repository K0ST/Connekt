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
  <a href="#primitives">Primitives</a> &nbsp;&middot;&nbsp;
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

Connekt breaks down communication barriers across PC, Android, iOS, and Web — letting your devices exchange messages, requests, and binary streams through one unified SDK. Built for **debugging, development, and production** workflows alike.

- **USB + LAN hot-standby failover** — Bridges Android (`ADB reverse`) and iOS (`usbmuxd`) over USB, merges optional LAN WebSockets (`UDP` / `Bonjour`), and fails over seamlessly on unplug.
- **Three orthogonal primitives** — Uniform channel-scoped `Messages`, `Request / Response`, and `Binary Streams` across Rust, Kotlin, Swift, TypeScript, and Python.
- **Zero-copy multicast & P2P relay** — Address a single peer, a subset `[peerA, peerB]`, or `*`; the Hub fans out with zero payload copies and relays Peer-to-Peer across Android, iOS, and Web.
- **Zero-root, multi-app safe** — Works on unrooted devices without interfering with `adb logcat` or Android Studio; multiple apps connect side-by-side.
- **Production `no-op` builds** — Pure SDKs with zero demo code; `connekt-sdk-no-op` (Android) and `ConnektNoOp` (iOS) compile out cleanly without `#if DEBUG` guards.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/failover-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/failover-light.svg" />
    <img alt="Connekt USB to LAN Wi-Fi Hot-Standby Failover Animation" src="docs/assets/failover-light.svg" width="100%" />
  </picture>
</p>

---

## Primitives

Every interaction is scoped to a named channel (`channel("...")`) over a compact binary wire protocol (see [Wire Protocol](docs/protocol.md) for framing details):

| Primitive | API | Targeting | Delivery Semantics | Typical Use Cases |
| :--- | :--- | :--- | :--- | :--- |
| **Messages** | `post` / `send` / `onMessage` | Peer, subset, or `*` | Fire-and-forget; zero-copy Hub fan-out | Telemetry, logs, state sync, 60fps input |
| **Request / Response** | `request` / `onRequest` | Single peer (bidirectional) | Correlated async RPC with timeout & typed errors | Remote commands, queries, device control |
| **Binary Streams** | `openStream` / `onStream` | Peer, subset, or `*` | Chunked transfer with metadata, backpressure & early `reject()` / `cancel()` | File transfers, live video/audio, large dumps |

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

### 1. Start the Hub

Download a prebuilt `connekt-hub` binary from [GitHub Releases](https://github.com/K0ST/Connekt/releases/latest) (macOS, Linux, Windows), or run from source:

```bash
make server           # Hub + Web Debugger (:9527) & H5 Companion (/m)
make server-headless  # Headless Hub / Sidecar only (no Web UI)
```

> **Security default & shutdown**: Control routes (`/`, `/api/v1/*`, `/api/v1/control`) are **loopback-only** with strict `Origin` checks by default (open `http://127.0.0.1:9527/` rather than `file://`), while device routes (`/ws`, `/sdk/connekt-peer.js`, `/m`) stay open on LAN. Pass `--lan-control` / `--auth-token` / `--allow-origin` for authenticated LAN Control access (see [`docs/control-api.md`](docs/control-api.md) and [`SECURITY.md`](SECURITY.md)). `connekt-hub` handles `SIGINT` and Unix `SIGTERM` cleanly, tearing down Bonjour children and `adb reverse` tunnels before exit.

### 2. Connect a Device (Mobile & Web Peers)

> Peer SDKs target the PC Hub by default (`Target.PC` / `Target.pc`).

<details open>
<summary><strong>iOS — Swift (<code>Connekt</code> / <code>ConnektNoOp</code>)</strong> &nbsp;&middot;&nbsp; SwiftPM, 0 deps</summary>

Add via Swift Package Manager (`Package.swift` or Xcode → *Add Package Dependencies*):

```swift
.package(url: "https://github.com/K0ST/Connekt.git", from: "0.1.0")
```

Link `Connekt` in Debug builds and `ConnektNoOp` in Release builds:

```swift
import Connekt

// Start over USB (pass `{ $0.enableLan = true }` for Wi-Fi failover)
Connekt.start()

// 1. Message
Connekt.channel("telemetry").post("{\"fps\":60}")

// 2. Request / Response
let response = try await Connekt.channel("echo").request("ping")

// 3. Binary Stream
let stream = try await Connekt
    .channel("files")
    .openStream(meta: ["mime": "image/png"])
try await stream.writeFrom(fileURL: fileURL)
stream.close()
```

</details>

<details>
<summary><strong>Android — Kotlin (<code>dev.mobra.connekt:connekt-sdk</code>)</strong> &nbsp;&middot;&nbsp; Maven Central, auto-init over ADB</summary>

Add from Maven Central to `build.gradle.kts`:

```kotlin
debugImplementation("dev.mobra.connekt:connekt-sdk:0.1.0")
releaseImplementation("dev.mobra.connekt:connekt-sdk-no-op:0.1.0")
```

```kotlin
import dev.mobra.connekt.Connekt

// 1. Message
Connekt.channel("telemetry").post("""{"fps":60}""")

// 2. Request / Response
val response = Connekt.channel("echo").request("ping")

// 3. Binary Stream
val out = Connekt.channel("files").openStream(meta = mapOf("mime" to "image/png"))
try {
    file.inputStream().use { out.writeFrom(it) }
    out.close()
} catch (t: Throwable) {
    out.abort("File transfer failed")
    throw t
}
```

</details>

<details>
<summary><strong>Browser / H5 — TypeScript (<code>@connekt/client/peer</code>)</strong> &nbsp;&middot;&nbsp; npm or zero-install <code>/sdk/connekt-peer.js</code></summary>

```bash
npm install @connekt/client
```

```ts
import { Connekt, Target } from "@connekt/client/peer";

await Connekt.connect(); // auto-resolves ?hub=... or same-origin /ws

// 1. Message
Connekt.channel("telemetry").post("ready");

// 2. Request / Response
const response = await Connekt.channel("echo").request("ping");

// 3. Binary Stream
const stream = Connekt
  .channel("files")
  .openStream(Target.PC, { mime: file.type });
await stream.writeFromBlob(file);
stream.close();
```

</details>

### 3. Control from PC (Host SDKs)

> Control SDKs take an explicit target first — a single peer, a subset `[peerA, peerB]`, or `"*"`.

<details open>
<summary><strong>TypeScript — <code>@connekt/client</code></strong> &nbsp;&middot;&nbsp; npm, Node 22.6+ / Browser, 0 deps</summary>

```bash
npm install @connekt/client
```

```ts
import { spawnDaemon } from "@connekt/client/sidecar";

const daemon = await spawnDaemon({ binaryPath: "./connekt-hub" });
const { client } = daemon;

// 1. Multicast Message
await client.channel("notice").send([peerA, peerB], "sync");

// 2. Request / Response
const response = await client.channel("echo").request(peerA, "ping");

// 3. Binary Stream
const stream = client
  .channel("files")
  .openStream(peerA, { mime: "image/png" });
await stream.write(pngBytes);
stream.close();

await daemon.stop();
```

</details>

<details>
<summary><strong>Python 3.9+ — <code>connekt</code></strong> &nbsp;&middot;&nbsp; PyPI, stdlib only, 0 deps</summary>

```bash
pip install connekt
```

```python
from connekt import spawn_daemon

with spawn_daemon(binary_path="./connekt-hub") as daemon:
    client = daemon.client

    # 1. Multicast Message
    client.channel("notice").send([peer_a, peer_b], "sync")

    # 2. Request / Response
    response = client.channel("echo").request(peer_a, "ping")

    # 3. Binary Stream
    with client.channel("files").open_stream(
        peer_a, {"mime": "image/png"}
    ) as stream:
        stream.write(png_bytes)
```

For an already-running Hub, connect directly with `ConnektClient("http://127.0.0.1:9527")`.

</details>

<details>
<summary><strong>Rust — <code>connekt-core</code></strong> &nbsp;&middot;&nbsp; crates.io, embed Hub in-process</summary>

```bash
cargo add connekt-core
```

```rust
use std::time::Duration;
use connekt_core::{AdbConfig, ConnektHub, StreamMeta, UsbmuxConfig};

let hub = ConnektHub::builder()
    .with_adb(AdbConfig::default())
    .with_usbmux(UsbmuxConfig::default())
    .start()
    .await?;

// 1. Multicast Message
hub.channel("notice").send([peer_a, peer_b], "sync").await?;

// 2. Request / Response
let response = hub
    .channel("echo")
    .request(peer_a, "ping", Duration::from_secs(5))
    .await?;

// 3. Binary Stream
let meta = StreamMeta::from([("mime".into(), "image/png".into())]);
let stream = hub.channel("files").open_stream(peer_a, meta).await?;
stream.write(png_bytes).await?;
stream.close().await?;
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
- **[`examples/android-demo`](examples/android-demo/)** — Jetpack Compose app with side-by-side `appA` / `appB` flavors on one unrooted phone.
- **[`examples/ios-demo`](examples/ios-demo/)** — SwiftUI app (`ConnektDemo.xcodeproj`) over `usbmuxd` USB and LAN/Bonjour.

```bash
make server         # Hub + Web Debugger (http://127.0.0.1:9527 and /m)
make demo-android   # Install Android demo apps (appA & appB) via ADB
make demo-ios       # Open iOS demo in Xcode (or `make ios-sim` for Simulator)
```

---

## Development & Verification

```bash
make check          # Build & test Rust, TS, Python, Android (+No-Op), and iOS SwiftPM
make release-local  # Package & consumer-verify every SDK locally
make docs-build     # Build VitePress documentation site
```

Run individual categorized test suites per component:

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
