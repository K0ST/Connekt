# Why Connekt

Building tools that talk between a computer, mobile apps, and browsers usually means stitching together ADB port forwarding scripts, `usbmuxd` tooling, Bonjour/UDP discovery, reconnect loops, and ad-hoc JSON WebSockets across four languages.

**Connekt replaces that plumbing with one local Hub and one channel API.**

<ThemeDiagram name="hero" />

## What Connekt is built for

- **In-app debuggers & inspectors**: Stream network logs, inspect state trees, toggle feature flags, or inject mock responses between a mobile app and a desktop panel.
- **Automated QA & device rigs**: Drive multiple Android phones, iPhones, and browser tabs from Node.js or Python test scripts with correlated requests and typed errors.
- **File & binary transfer**: Stream screenshots, heap dumps, logs, or media frames between desktop tools and mobile apps with early receiver rejection and backpressure.
- **Multi-screen companion apps**: Keep phones, browsers, and desktop apps synchronized through one Hub without manually tracking IP addresses or ports.

## How it helps

### 1. USB by default, optional Wi-Fi handover
- **Android**: Connects automatically through `adb reverse` without root access or manual port-forwarding commands, alongside `adb logcat` and Android Studio.
- **iOS**: Connects over native `usbmuxd` USB loopback without Xcode or `iproxy`.
- **Optional LAN Wi-Fi**: Both mobile SDKs keep `enableLan = false` by default so USB-only debugging never prompts for iOS Local Network permission. When you opt into LAN Wi-Fi on a trusted network and connect to the same Hub, Connekt prefers USB while tethered and hands over to Wi-Fi when you unplug.

<ThemeDiagram name="failover" />

### 2. Three primitives across five runtimes
Every interaction across Kotlin, Swift, TypeScript, Python, and Rust runs on named channels (`channel("...")`) using three primitives:

| Primitive | Targeting | Best for |
| :--- | :--- | :--- |
| **Messages** | Unidirectional · one `peer_id`, a list of IDs, or `broadcast` | Telemetry, logs, live state sync, controller input |
| **Request / Response** | 1-to-1 RPC with timeouts and typed errors | Remote commands, inspector queries, mock injection |
| **Binary Streams** | 0-RTT chunked streams with JSON metadata and `reject()` / `cancel()` | File transfers, media frames, heap/profile dumps |

### 3. Multiple apps per device, routed through the Hub
Multiple apps on the **same physical phone** and multiple browser tabs each receive their own opaque `peer_id`. They share the Hub cleanly and can exchange messages with the computer or with each other via **Hub relay** (all traffic passes through the Hub rather than direct phone-to-phone connections). Separate products on the same machine can isolate their Hubs with an `app_id`.

### 4. Clean separation for release builds
Core SDK libraries contain no demo code. For mobile release builds, Connekt provides `dev.mobra.connekt:connekt-sdk-no-op` (Android) and `ConnektNoOp` (iOS) so you can strip permissions, background threads, and network sockets in production builds.

## Next steps

- Follow [Getting Started](/guide/getting-started) to run your first desktop-to-browser round trip.
- Read [Architecture & Failover](/guide/architecture) to see how USB, optional Wi-Fi, and reconnect windows affect your app.
- Check the [Unified API Contract](/api) for choosing recipients, handling replies, and transferring files.
