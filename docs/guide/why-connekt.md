# Why Connekt

Connecting a computer to phones and browsers usually means maintaining ADB scripts, `usbmuxd` hacks, Bonjour discovery, reconnect loops, and ad-hoc WebSockets across four languages.

**Connekt replaces that with one local Hub and one channel API.**

<ThemeDiagram name="hero" />

## Built for

- **In-app debuggers & inspectors** — stream logs, inspect UI trees, toggle feature flags, inject mocks.
- **QA & device automation** — drive Android, iOS, and browser tabs from Node.js or Python with correlated RPC.
- **File & binary transfer** — push screenshots, heap dumps, or media chunks with backpressure and early reject.
- **Multi-screen tools** — sync desktop tools, phones, and web tabs through one Hub without managing IPs.

## Key strengths

- **USB by default, optional Wi-Fi handover**: Zero-root ADB reverse (Android) and `usbmuxd` (iOS) out of the box — no iOS Local Network prompt unless you opt into `enableLan = true` for automatic Wi-Fi handover on unplug.
- **Three primitives across five runtimes**: Messages, 1-to-1 Request/Response, and 0-RTT Binary Streams on named channels in Kotlin, Swift, TypeScript, Python, and Rust.
- **Multi-app per device**: Multiple apps on one phone and multiple browser tabs each get their own `peer_id` and communicate through Hub relay. Separate products isolate Hubs with `app_id`.
- **Clean Release builds**: Drop in `connekt-sdk-no-op` (Android) or `ConnektNoOp` (iOS) to strip permissions, threads, and sockets in production.

<ThemeDiagram name="failover" />

## Next steps

- [Getting Started](/guide/getting-started) — install and run your first messages, RPC, and streams.
- [API Reference](/api) — recipient rules, types, and cross-platform matrix.
- [Architecture & Failover](/guide/architecture) — how USB, optional Wi-Fi, and reconnects behave.
