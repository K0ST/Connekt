# Unified API Contract

> This specification defines the shared public API across all six Connekt targets — **Android (Kotlin)**, **iOS (Swift)**, **Browser / H5 (`@connekt/client/peer`)**, **PC TypeScript (`@connekt/client`)**, **Python (`connekt`)**, and **Rust (`connekt-core`)**. Together with [Wire Protocol (CK v1)](./protocol.md) and [PC Control API](./control-api.md), it forms the single source of truth for the project.

---

## 1. Repository Layout & Published Artifacts

```text
connekt/
├── Package.swift                  # Root SwiftPM entry point (https://github.com/K0ST/Connekt.git)
├── server/
│   ├── connekt-core/              # Rust Hub library (crates.io: connekt-core)
│   └── connekt-hub/               # PC Hub / Sidecar binaries (GitHub Releases)
├── clients/
│   ├── android/                   # Maven Central: dev.mobra.connekt:connekt-sdk & connekt-sdk-no-op
│   │   ├── connekt-sdk/           # Android Peer SDK (Kotlin: dev.mobra.connekt)
│   │   └── connekt-sdk-no-op/     # Android Release No-Op stub (100% API mirror)
│   ├── ios/                       # SwiftPM: Connekt & ConnektNoOp
│   │   ├── Package.swift          # Local development Swift Package
│   │   ├── Sources/Connekt/       # iOS Peer SDK (Swift, zero dependencies + PrivacyInfo)
│   │   ├── Sources/ConnektNoOp/   # iOS Release No-Op stub (100% API mirror)
│   │   └── Tests/                 # ConnektTests + ConnektNoOpTests contract suites
│   ├── js/                        # npm: @connekt/client
│   │   └── src/
│   │       ├── common.ts          # Shared value types (Target / Payload / Error / PeerInfo)
│   │       ├── index.ts           # PC Control SDK (@connekt/client)
│   │       ├── peer.ts            # Browser / H5 Peer SDK (@connekt/client/peer)
│   │       └── sidecar.ts         # Node Sidecar supervisor (@connekt/client/sidecar)
│   └── python/                    # PyPI: connekt (Python Control SDK + Sidecar)
├── examples/                      # Isolated demos (android-demo / ios-demo / web-demo)
├── docs/
│   ├── api.md                     # This document: Cross-platform API contract
│   ├── protocol.md                # CK v1 binary wire protocol
│   ├── control-api.md             # Hub HTTP + Control WebSocket API
│   ├── releasing.md               # Release & verification guide
│   └── design-system.md           # Visual & brand specification
└── tools/
    ├── check/check-all.sh         # Full cross-platform verification suite
    ├── release/release-local.sh   # Local packaging & isolated consumer tests
    └── brand/                     # Brand icon & asset generator
```

---

## 2. Two SDK Roles & Argument Order

1. **Peer SDKs (`Android`, `iOS`, `Browser / H5 @connekt/client/peer`)**
   - Target the PC Hub by default (`Target.PC = "pc"` / `Target.pc`).
   - Argument order puts **data first, optional target `to` second**: `post(data, to)`, `send(data, to)`, `request(data, to, timeoutMs)`. Stream opening takes `openStream(to, meta)`.
   - Provide both a zero-boilerplate singleton (`Connekt`) and multi-instance clients (`ConnektClient` / `ConnektPeer`).
   - **Pre-start listener safety**: Both iOS and H5 singletons lazily initialize their routing tables so calling `Connekt.channel("x").onMessage(...)` before `start()` / `connect()` never drops callbacks.
   - **Privacy-first LAN default**: Android and iOS enable USB by default and keep LAN opt-in (`enableLan = false`) so pure USB sessions on iOS never trigger unsolicited Local Network permission prompts. When LAN is enabled, `HOT_STANDBY` provides seamless unplug failover.

2. **Control SDKs (`Rust connekt-core`, `TypeScript @connekt/client`, `Python connekt`)**
   - Run on the Hub side with no implicit `PC` default; therefore **explicit target `to` always comes first**: `send(to, data)`, `request(to, data, timeoutMs)`, `openStream(to, meta)`.

---

## 3. Shared Value Types (100% Semantic Parity)

- **`Target`**: `PC = "pc"`, `ALL = "*"` (Swift: `Target.pc`, `Target.all`).
- **`TransportKind`**: `adb (100)`, `usbmux (100)`, `lan (50)`, `custom (25)`, `relay (10)`.
- **`ErrorCode`**: `PEER_OFFLINE`, `TIMEOUT`, `NO_HANDLER`, `HANDLER_ERROR`, `INVALID_REQUEST`, `INTERNAL_ERROR`, `STREAM_REJECTED`, `STREAM_CANCELLED`.
- **`Payload`**: Immutable byte container exposing `.bytes`, `.text`, `.size`, `.isEmpty`, JSON helpers, `Payload.of(...)`, and `Payload.EMPTY`.
- **`PeerInfo`**: `platform` is `"android" | "ios" | "web"`; `active_transport` is `"adb" | "usbmux" | "lan" | "relay"`.
- **`Subscription`**: Idempotent `cancel()`.

---

## 4. Cross-Platform API Comparison Matrix

| Operation | Android (Kotlin) | iOS (Swift) | H5 Peer (`@connekt/client/peer`) | PC Control (`@connekt/client`) | Python (`connekt`) | Rust (`connekt-core`) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Start / Connect** | `Connekt.init(ctx)` | `Connekt.start()` | `await Connekt.connect()` | `await ConnektClient.connect()` | `with ConnektClient() as c:` | `ConnektHub::builder().start().await` |
| **Channel handle** | `Connekt.channel("x")` | `Connekt.channel("x")` | `Connekt.channel("x")` | `c.channel("x")` | `c.channel("x")` | `hub.channel("x")` |
| **Non-blocking send** | `ch.post("hi")` | `ch.post("hi")` | `ch.post("hi")` | *(use `send`)* | *(use `send`)* | *(use `send`)* |
| **Reliable send** | `ch.send("hi", to)` | `try await ch.send("hi", to:)` | `await ch.send("hi", to)` | `await ch.send(to, "hi")` | `ch.send(to, "hi")` | `ch.send(to, b"hi").await` |
| **Request / Response** | `ch.request("q", to)` | `try await ch.request("q", to:)` | `await ch.request("q", to)` | `await ch.request(to, "q")` | `ch.request(to, "q")` | `ch.request(to, b"q", t).await` |
| **Receive messages** | `ch.onMessage { }` | `ch.onMessage { }` | `ch.onMessage(() => {})` | `ch.onMessage(() => {})` | `ch.on_message(fn)` | `ch.on_message(fn).await` |
| **Handle requests** | `ch.onRequest { }` | `ch.onRequest { }` | `ch.onRequest(() => ...)` | `ch.onRequest(() => ...)` | `ch.on_request(fn)` | `ch.on_request(fn).await` |
| **Open stream** | `ch.openStream(to, m)` | `try await ch.openStream(to:, meta:)` | `ch.openStream(to, m)` | `ch.openStream(to, m)` | `ch.open_stream(to, m)` | `ch.open_stream(to, m).await` |
| **Receive stream** | `ch.onStream { }` | `ch.onStream { }` | `ch.onStream(async s => {})` | `ch.onStream(async s => {})` | `ch.on_stream(fn)` | `ch.on_stream(fn).await` |
| **Stop / Close** | `Connekt.stop()` | `Connekt.stop()` | `Connekt.disconnect()` | `c.close()` | `c.close()` | `hub.shutdown()` |
