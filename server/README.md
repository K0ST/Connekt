# Connekt PC Server (Rust Workspace)

- **`connekt-core`** ([crates.io](https://crates.io/crates/connekt-core)): Async Rust library (`tokio`) providing CK v1 wire framing, `PeerRegistry`, reliable USB ↔ Wi-Fi failover, and embeddable `ConnektHub`.
- **`connekt-hub`** ([GitHub Releases](https://github.com/K0ST/Connekt/releases/latest)): Standalone Hub / Sidecar exposing HTTP/WS Control API, ADB/usbmuxd USB bridges, LAN `/ws` + discovery, and optional Web Debugger (`--no-default-features` for headless).

## Quick start

```bash
cargo add connekt-core   # embed in Rust
make server              # run full Hub + Web Debugger (:9527)
make server-headless     # run headless Sidecar
```

## Defaults & security

- Control routes (`/`, `/api/v1/*`, `/api/v1/control`) are loopback-only by default; device routes (`/ws`, `/m`, `/sdk/connekt-peer.js`) stay open on LAN.
- Pass `--lan-control` to enable remote LAN Control (Bearer auth); `--auth-token` or `--allow-origin` alone keeps Control loopback-only.
- On `SIGINT` / `SIGTERM`, `connekt-hub` cancels listeners and waits up to a bounded `2s` cleanup timeout for ADB/Bonjour teardown before exiting.

See [Rust Guide](../docs/sdks/rust.md), [PC Control API](../docs/control-api.md), and [Security Policy](../.github/SECURITY.md).

## Tests

```bash
cargo test --manifest-path server/Cargo.toml --workspace --locked
cargo test --manifest-path server/Cargo.toml -p connekt-hub --no-default-features --locked
```
