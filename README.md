<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/connekt-logo-on-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/brand/connekt-logo-on-light.png" />
    <img alt="Connekt" src="docs/assets/brand/connekt-logo-on-light.png" height="58" />
  </picture>
</p>

<p align="center">
  <strong>Zero-copy, multi-link messaging, RPC, and multiplexed streaming between PC tools and Android apps.</strong>
</p>

<!-- Uncomment after pushing to GitHub:
[![CI](https://img.shields.io/github/actions/workflow/status/<owner>/<repo>/ci.yml?style=flat-square&label=ci&color=22C55E)](https://github.com/<owner>/<repo>/actions/workflows/ci.yml)
-->
<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-161619?style=flat-square" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/hub-Rust-FF5A1F?style=flat-square" alt="Rust Hub" />
  <img src="https://img.shields.io/badge/android-Kotlin%20API%2021%2B-3B82F6?style=flat-square" alt="Android Kotlin API 21+" />
  <img src="https://img.shields.io/badge/clients-TS%20%C2%B7%20Python%20(0%20deps)-22C55E?style=flat-square" alt="Zero-dep TS and Python clients" />
  <img src="https://img.shields.io/badge/root-not%20required-52525C?style=flat-square" alt="Zero Root" />
</p>

<p align="center">
  <a href="#how-it-works">How It Works</a> &nbsp;&middot;&nbsp;
  <a href="#three-orthogonal-primitives">Primitives</a> &nbsp;&middot;&nbsp;
  <a href="#quick-start">Quick Start</a> &nbsp;&middot;&nbsp;
  <a href="#visual-debugger--demo">Screenshots</a> &nbsp;&middot;&nbsp;
  <a href="#sdk-matrix">SDK Matrix</a> &nbsp;&middot;&nbsp;
  <a href="#documentation">Docs</a>
</p>

<br />

<p align="center">
  <img src="docs/assets/web-topology.png" alt="Connekt Live Hub Topology Debugger" width="100%" />
</p>

---

**Connekt** is a transport-agnostic communication backbone for connecting a PC hub to multiple Android devices — and multiple apps on the same device — without root access, port conflicts, or boilerplate.

By default, it bridges apps over **ADB reverse tunnels** (talking directly to your local ADB server on `127.0.0.1:5037`, so `adb logcat` and Android Studio keep working untouched) and seamlessly merges **LAN WebSocket** links per app so unplugging a USB cable fails over to Wi-Fi automatically.

### Why Connekt?

- **Multi-device, multi-app, zero root** — Every plugged-in phone gets an isolated loopback tunnel; multiple SDK-enabled apps on the same phone connect concurrently with zero SELinux friction.
- **Automatic USB + LAN link merging** — When an app connects over both USB (priority 100) and Wi-Fi (priority 50), the Hub deduplicates it into one peer, prefers USB, and fails over to Wi-Fi on unplug.
- **Zero-copy multicast & multiplexed streaming** — Fan out a single frame to a subset of peers or `*`, run concurrent bidirectional RPCs (PC ↔ App and App ↔ App), or push 64 KiB raw binary streams with upfront `meta` and early receiver `reject()`.
- **Zero-dependency PC SDKs & no-op Release builds** — TypeScript (`@connekt/client`) and Python (`connekt`) ship with zero external packages plus built-in Sidecar management; Android ships `connekt-sdk-no-op` so Release APKs strip out everything cleanly.

---

## How It Works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/overview-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/overview-light.svg" />
    <img alt="Connekt Architecture Overview" src="docs/assets/overview-light.svg" width="100%" />
  </picture>
</p>

---

## Three Orthogonal Primitives

Every SDK (Rust, Kotlin, TypeScript, Python) exposes the exact same channel-scoped API surface:

| Primitive | Send / Open | Receive | Targeting | Wire Characteristics | Best For |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Message** | `post` / `send` | `onMessage` | Single, subset list, or `*` | Single uplink frame, Hub zero-copy `Bytes` fan-out | Telemetry, logs, state sync, events |
| **Bi-dir RPC** | `request` / `requestAsync` | `onRequest` | Single peer (PC ↔ App or App ↔ App) | Correlated `req_id` + deadline timeout | Commands, queries, remote triggers |
| **Live Stream** | `openStream` | `onStream` | Single, subset list, or `*` | 0-RTT open with `meta`, **zero-JSON 64 KiB chunks**, early `reject(reason)` | Files, screen/audio capture, live feeds |

---

## Quick Start

### 1. Start the PC Hub Server & Web Debugger

```bash
make server
# or: cargo run --manifest-path server/Cargo.toml -p connekt-hub -- --listen 0.0.0.0:9527
```

Open **`http://127.0.0.1:9527`** for the PC Web Debugger (or `/m` on a phone browser for the zero-install H5 Companion). For pure production Sidecar deployments without any embedded demo UI, build with `--no-default-features` (`make server-headless`).

### 2. Android (`Kotlin`)

Add the SDK for debug builds and the empty `no-op` artifact for release builds — no `if (BuildConfig.DEBUG)` guards required:

```kotlin
dependencies {
    debugImplementation("com.connekt:connekt-sdk:0.1.0")
    releaseImplementation("com.connekt:connekt-sdk-no-op:0.1.0")
}
```

The SDK auto-initializes via `ContentProvider` and connects over ADB reverse automatically:

```kotlin
// 1. Fire-and-forget & multicast (single target, subset list, or Target.ALL)
Connekt.channel("network").post("""{"url":"/api/user","status":200}""")
Connekt.channel("notice").send("sync", to = listOf(Target.PC, otherPeerId))

// 2. Correlated RPC (suspend or callback)
val reply = Connekt.channel("echo").request("hello", to = Target.PC)
Connekt.channel("echo").onRequest { req -> Payload.of("ok:${req.text}") }

// 3. Zero-copy multiplexed streaming with upfront meta & early reject
val meta = mapOf("mime" to "image/png", "name" to "capture.png")
Connekt.channel("files").openStream(to = Target.PC, meta = meta).use { stream ->
    stream.writeFrom(file.inputStream()) // auto-chunks at 64 KiB, O(1) memory
}

Connekt.channel("files").onStream { stream ->
    if (stream.meta["mime"] == "video/mp4") {
        stream.reject("video/mp4 not accepted")
        return@onStream
    }
    stream.readTo(outFile.outputStream())
}

// 4. Optional LAN link (auto-merges with USB, seamless failover on unplug)
Connekt.transports.connectLan("ws://192.168.1.10:9527/ws")
```

### 3. TypeScript / Node / Electron (`@connekt/client`)

Zero dependencies (Node 22+ / Browser), with built-in Sidecar lifecycle management:

```ts
import { spawnDaemon, Target } from "@connekt/client/sidecar";

const daemon = await spawnDaemon({ binaryPath: "./connekt-hub" });
const { client } = daemon;

// Multicast to a subset of peers (or Target.ALL)
await client.channel("notice").send([peerA, peerB], "group-sync");

// Request / response RPC
const reply = await client.channel("echo").request(peerA, "ping");

// Zero-copy binary stream with meta
const stream = client.channel("files").openStream(peerA, { mime: "image/png" });
await stream.write(pngBytes);
stream.close();
```

### 4. Python 3.9+ (`connekt`)

Pure standard library (`urllib` + RFC 6455 WebSocket), zero `pip` dependencies:

```python
from connekt import spawn_daemon

with spawn_daemon(binary_path="./connekt-hub") as daemon:
    client = daemon.client

    # Multicast to a subset of peers
    client.channel("notice").send([peer_a, peer_b], "group-sync")

    # Request / response RPC
    reply = client.channel("echo").request(peer_a, "ping")

    # Context-managed binary stream
    with client.channel("files").open_stream(peer_a, {"mime": "image/png"}) as stream:
        stream.write(png_bytes)
```

<details>
<summary><strong>5. Rust / Tauri (embed <code>connekt-core</code> in-process)</strong></summary>

```rust
use connekt_core::{ConnektHub, HubConfig, StreamMeta};
use bytes::Bytes;

// Embed the Hub directly inside a Rust CLI or Tauri app without spawning a sidecar
let hub = ConnektHub::new(HubConfig::default());
hub.send([peer_a, peer_b], "notice", Bytes::from_static(b"sync")).await?;

let meta = StreamMeta::from([("mime".into(), "image/png".into())]);
let mut stream = hub.open_stream(peer_a, "files", meta).await?;
stream.write(png_bytes).await?;
stream.close().await?;
```

</details>

---

## Visual Debugger & Demo

### Built-in Web Debugger

Inspect connected devices, toggle multi-peer subsets, generate live SDK snippets (TS / Python / Rust / cURL), and observe real-time stream throughput or early `STREAM_REJECTED` feedback:

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/assets/web-stream-studio.png" alt="Web Debugger openStream Studio" />
      <br /><sub><strong>API Studio</strong> — <code>openStream()</code> binary streaming &amp; live SDK codegen</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/assets/web-stream-reject.png" alt="Web Debugger live STREAM_REJECTED" />
      <br /><sub><strong>Early Rejection</strong> — receiver rejects by <code>meta</code>, sender notified immediately</sub>
    </td>
  </tr>
</table>

### Android Demo App (`appA` & `appB` side-by-side)

Install both flavors on the same phone to test multi-app routing, App-to-App RPC, USB + LAN failover, and live `onStream()` policy filtering:

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/assets/android-topology.png" alt="Android Live Hub Topology" width="300" />
      <br /><sub><strong>Live Topology</strong> — USB primary + LAN standby failover</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/assets/android-stream.png" alt="Android onStream Meta Filter" width="300" />
      <br /><sub><strong>Interactive Stream Filter</strong> — live <code>meta</code> policy &amp; throughput</sub>
    </td>
  </tr>
</table>

---

## SDK Matrix

| Component | Path | Language | Transport / Interface | External Deps | Primitives | Docs |
| :--- | :--- | :--- | :--- | :---: | :--- | :--- |
| `connekt-core` | `server/connekt-core` | Rust | ADB + usbmuxd + LAN WS + Bonjour | Tokio / Bytes | Multicast, RPC, Stream | [Protocol](docs/protocol.md) |
| `connekt-hub` | `server/connekt-hub` | Rust | Single binary (full or headless) | Bundled | REST + Binary WS Control | [Control API](docs/control-api.md) |
| `connekt-sdk` / `no-op` | `clients/android` | Kotlin | ADB Reverse + LAN WS | Coroutines | Multicast, RPC, Stream | [Android](clients/android/) |
| `Connekt` / `ConnektNoOp` | `clients/ios` | Swift | usbmuxd USB + LAN WS + Bonjour | **0** (Apple SDK) | Multicast, RPC, Stream | [API Contract](docs/api.md) |
| `@connekt/client` | `clients/js` | TypeScript | Control API, H5 Peer & Sidecar | **0** | Multicast, RPC, Stream | [JS/TS README](clients/js/README.md) |
| `connekt` | `clients/python` | Python 3.9+ | Control API + Sidecar | **0** (stdlib) | Multicast, RPC, Stream | [Python README](clients/python/README.md) |

---

## Verification & Repository Layout

Run the full-stack local verification suite (or local release packaging + consumer verification):

```bash
make check          # ./tools/check/check-all.sh
make release-local  # ./tools/release/release-local.sh
```

<details>
<summary><strong>Repository structure</strong></summary>

```text
connekt/
├── Makefile                        # Quick shortcuts (make check / release-local / server)
├── VERSION                         # Single canonical version across all SDKs
├── server/
│   ├── connekt-core/               # Rust core: ADB, usbmuxd, LAN WS, Bonjour, routing & streams
│   └── connekt-hub/                # PC Hub Server & Sidecar binary (full or headless)
├── clients/                        # Pure distributable client SDKs (zero Demo code)
│   ├── android/                    # Android SDK + No-Op (Maven: com.connekt:connekt-sdk*)
│   ├── ios/                        # iOS SwiftPM SDK + No-Op (with PrivacyInfo.xcprivacy)
│   ├── js/                         # Unified JS/TS SDK (@connekt/client: ., ./peer, ./protocol, ./sidecar)
│   └── python/                     # Pure-stdlib Python SDK (connekt)
├── examples/                       # Standalone demos physically isolated from core SDKs
│   ├── android-demo/               # Android App A / B demo (links clients/android via includeBuild)
│   └── web-demo/                   # PC Web Debugger (/) & zero-install H5 companion (/m)
├── docs/                           # Protocol, API contract, Control API, design system & releasing guide
└── tools/
    ├── check/                      # check-all.sh & live Android e2e-device.py
    ├── release/                    # release-local.sh, build-js.mjs & build-python.py
    ├── brand/                      # Single-source-of-truth logo & Lucide icon generator
    └── dev/                        # Local dev helpers (sample video downloader)
```

</details>

---

## Documentation

- **[Unified API Contract](docs/api.md)** — Cross-platform API specification across Android, iOS, Web/H5, JS/TS, Python, and Rust.
- **[Wire Protocol Specification](docs/protocol.md)** — Frame layout, `DATA` multicast, `REQ`/`RESP`, and zero-copy `STREAM_*` state machine.
- **[PC Control API Reference](docs/control-api.md)** — HTTP REST endpoints, WebSocket events, and binary streaming frames.
- **[Releasing Guide](docs/releasing.md)** — Local release staging, consumer verification, and remote registry publishing.
- **[JS / TS SDK Guide](clients/js/README.md)** — Control API, Browser/H5 Peer, and Sidecar usage.
- **[Python SDK Guide](clients/python/README.md)** — Pure-stdlib client and Sidecar usage.
- **[Design System](docs/design-system.md)** — Shared Graphite + Ember palette, typography, and Lucide icon tokens.

---

## License

[MIT](LICENSE)
