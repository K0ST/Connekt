# Connekt PC Server (Rust Workspace)

Rust workspace powering the Connekt PC Hub and core routing library:

- **`connekt-core`** ([crates.io](https://crates.io/crates/connekt-core)): Pure async Rust library (zero GUI/CLI dependencies) providing `Transport` / `Connection` abstractions, compact binary wire framing, `PeerRegistry`, `StreamTable`, and `ConnektHub`.
- **`connekt-hub`** ([GitHub Releases](https://github.com/K0ST/Connekt/releases/latest)): Standalone Hub / Sidecar binary exposing the local HTTP + WebSocket Control API (see [`docs/control-api.md`](../docs/control-api.md)), ADB/usbmuxd USB bridges, LAN `/ws` + UDP/Bonjour discovery, and optional embedded Web Debugger (`--no-default-features` for pure headless Sidecar).

## Quick Start

```bash
# Embed the library in Rust
cargo add connekt-core

# Or run the Hub locally from source
make server           # Full Hub + Web Debugger (:9527)
make server-headless  # Pure headless Sidecar
```
