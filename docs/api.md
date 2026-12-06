# Unified API Contract

> This specification defines the shared public API across all six Connekt targets — **Android (Kotlin)**, **iOS (Swift)**, **Browser / H5 (`@connekt/client/peer`)**, **PC TypeScript (`@connekt/client`)**, **Python (`connekt`)**, and **Rust (`connekt-core`)**. Together with [Wire Protocol (CK v1)](./protocol.md) and [PC Control API](./control-api.md), it forms the single source of truth for the project.

---

## 1. Published SDK Packages

| Target | Package / Artifact | Registry | Role |
| :--- | :--- | :--- | :--- |
| **Android (Kotlin)** | `dev.mobra.connekt:connekt-sdk`<br>`dev.mobra.connekt:connekt-sdk-no-op` | Maven Central | Peer SDK (+ Release No-Op) |
| **iOS / macOS (Swift)** | `Connekt` / `ConnektNoOp` (`https://github.com/K0ST/Connekt.git`) | SwiftPM | Peer SDK (+ Release No-Op) |
| **Browser / H5 (TS)** | `@connekt/client/peer` (or `/sdk/connekt-peer.js`) | npm | Peer SDK |
| **PC TypeScript / Node** | `@connekt/client` & `@connekt/client/sidecar` | npm | Control SDK & Sidecar |
| **PC Python 3.9+** | `connekt` | PyPI | Control SDK & Sidecar |
| **PC Rust** | `connekt-core` | crates.io | Embedded Hub Core |
| **PC Hub Binary** | `connekt-hub` & `connekt-hub-headless` | GitHub Releases | Standalone Hub / Sidecar |

---

## 2. Two SDK Roles & Argument Order

1. **Peer SDKs (`Android`, `iOS`, `Browser / H5 @connekt/client/peer`)**
   - Target the PC Hub by default (`Target.PC = "pc"` / `Target.pc`).
   - Argument order puts **data first, optional target `to` second**: `post(data, to)`, `send(data, to)`, `request(data, to, timeoutMs)`. Stream opening takes `openStream(to, meta)`.
   - Provide both a zero-boilerplate singleton (`Connekt`) and multi-instance clients (`ConnektClient` / `ConnektPeer`).
   - **Pre-start listener safety**: Both iOS and H5 singletons lazily initialize their routing tables so calling `Connekt.channel("x").onMessage(...)` before `start()` / `connect()` never drops callbacks.
   - **Privacy-first LAN & reliable failover**: Android and iOS enable USB by default and keep LAN opt-in (`enableLan = false`) so pure USB sessions on iOS never trigger unsolicited Local Network permission prompts. When LAN is enabled, `HOT_STANDBY` + `reliable_failover` (`4 MiB` replay buffer, `800ms` ACK stall failover, `10s` grace window) provides zero-loss unplug failover, USB trust precedence protects tethered sessions, and Android `wss://` enforces TLS hostname verification (API 21+).

2. **Control SDKs (`Rust connekt-core`, `TypeScript @connekt/client`, `Python connekt`)**
   - Run on the Hub side with no implicit `PC` default; therefore **explicit target `to` always comes first**: `send(to, data)`, `request(to, data, timeoutMs)`, `openStream(to, meta)`.
   - TypeScript (`new ConnektClient({ baseUrl, token })` / `client.connect(timeoutMs?)`) and Python (`ConnektClient(base_url, token=...)` / `client.connect(timeout=...)`) propagate Bearer / `?token=` credentials when connecting to an auth-enabled Hub (`--auth-token` / `--lan-control`).

---

## 3. Shared Value Types (100% Semantic Parity)

- **`Target`**: `PC = "pc"`, `ALL = "*"` (Swift: `Target.pc`, `Target.all`).
- **`TransportKind`**: `adb (100)`, `usbmux (100)`, `lan (50)`, `custom (25)`, `relay (10)`.
- **`ErrorCode`**: `PEER_OFFLINE`, `TIMEOUT`, `NO_HANDLER`, `HANDLER_ERROR`, `INVALID_REQUEST`, `INTERNAL_ERROR`, `STREAM_REJECTED`, `STREAM_CANCELLED`. *(HTTP Control middleware additionally returns HTTP `401` `UNAUTHORIZED` and `403` `FORBIDDEN` for missing/invalid tokens, disallowed `Origin`, or non-loopback requests when `--lan-control` is off.)*
- **`Payload`**: Immutable byte container exposing `.bytes`, `.text`, `.size`, `.isEmpty`, JSON helpers, `Payload.of(...)`, and `Payload.EMPTY` (Rust `connekt-core` operates directly on `bytes::Bytes`).
- **`PeerInfo`**: `platform` is `"android" | "ios" | "web"`; `active_transport` is `"adb" | "usbmux" | "lan" | "relay"`.
- **`Subscription`**: Idempotent `cancel()`.

---

## 4. Cross-Platform API Comparison Matrix

| Operation | Android (Kotlin) | iOS (Swift) | H5 Peer (`@connekt/client/peer`) | PC Control (`@connekt/client`) | Python (`connekt`) | Rust (`connekt-core`) |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Start / Connect** | `Connekt.init(ctx)` | `Connekt.start()` | `await Connekt.connect({ onProtocolError? })` | `await client.connect(timeoutMs?)` | `with ConnektClient(url, token=) as c:` | `ConnektHub::builder().start().await` |
| **Channel handle** | `Connekt.channel("x")` | `Connekt.channel("x")` | `Connekt.channel("x")` | `c.channel("x")` | `c.channel("x")` | `hub.channel("x")` |
| **Non-blocking send** | `ch.post("hi")` | `ch.post("hi")` | `ch.post("hi")` | *(use `send`)* | *(use `send`)* | *(use `send`)* |
| **Reliable send** | `ch.send("hi", to)` | `try await ch.send("hi", to:)` | `await ch.send("hi", to)` | `await ch.send(to, "hi")` | `ch.send(to, "hi")` | `ch.send(to, b"hi").await` |
| **Request / Response** | `ch.request("q", to)` | `try await ch.request("q", to:, timeoutMs:)` | `await ch.request("q", to)` | `await ch.request(to, "q")` | `ch.request(to, "q")` | `ch.request(to, b"q", t).await` |
| **Receive messages** | `ch.onMessage { }` | `ch.onMessage { }` | `ch.onMessage(() => {})` | `ch.onMessage(() => {})` | `ch.on_message(fn)` | `ch.on_message(fn).await` |
| **Handle requests** | `ch.onRequest { }` | `ch.onRequest { }` | `ch.onRequest(() => ...)` | `ch.onRequest(() => ...)` | `ch.on_request(fn)` | `ch.on_request(fn).await` |
| **Open stream** | `ch.openStream(to, m)` | `try await ch.openStream(to:, meta:)` | `ch.openStream(to, m)` | `ch.openStream(to, m)` | `ch.open_stream(to, m)` | `ch.open_stream(to, m).await` |
| **Receive stream** | `ch.onStream { }` | `ch.onStream { }` | `ch.onStream(async s => {})` | `ch.onStream(async s => {})` | `ch.on_stream(fn)` | `ch.on_stream(fn).await` |
| **Stop / Close** | `Connekt.stop()` | `Connekt.stop()` | `Connekt.disconnect()` | `c.close()` | `c.close()` | `hub.shutdown_and_wait(t).await` |

> **Retrying a write** — When `tryWrite` or `try_write` returns `false`, no chunks from that call were sent or queued. You can retry the whole write. In JavaScript and Python, a transport failure during transmission ends the stream and raises an error. The receiver may already have part of the data. Start a new stream and discard any incomplete copy. On mobile, use `write` or `writeFrom` for writes larger than the default 2 MiB queue.
