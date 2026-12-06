# Connekt PC Server (Rust Workspace)

Rust workspace powering the Connekt PC Hub and embeddable core routing library:

- **`connekt-core`** ([crates.io](https://crates.io/crates/connekt-core)): Pure async Rust library (`tokio`, zero GUI/CLI dependencies) providing `Transport` / `Connection` abstractions, CK v1 binary wire framing, `PeerRegistry`, `StreamTable`, reliable USB ↔ Wi-Fi failover, and `ConnektHub`.
- **`connekt-hub`** ([GitHub Releases](https://github.com/K0ST/Connekt/releases/latest)): Standalone Hub / Sidecar binary exposing the HTTP + WebSocket Control API, ADB/usbmuxd USB bridges, LAN `/ws` + UDP/Bonjour discovery, and optional embedded Web Debugger (`--no-default-features` for pure headless Sidecar).

## Quick start

```bash
# Run the Hub from this checkout
make server           # Full Hub + Web Debugger (:9527)
make server-headless  # Pure headless Sidecar

# Or embed connekt-core from this checkout in your Rust app
cargo add --path /path/to/Connekt/server/connekt-core
```

See the [Rust Core Library Guide](../docs/sdks/rust.md) to compare USB-only embedded Hubs, embedded Hubs with `with_lan_ws`, and standalone `connekt-hub`.

## Default access rules & shutdown

- **Loopback-only Control by default**: `connekt-hub` listens on `0.0.0.0:9527` (or `0.0.0.0:0` when `--app-id` is set without `--listen`) so LAN mobile/browser peers reach device routes (`/ws`, `/sdk/connekt-peer.js`, `/m`), while Control routes (`/`, `/api/v1/*`, `/api/v1/control`) accept **loopback clients only** with strict `Origin` checks.
- **Remote LAN Control**: Pass `--lan-control` to enable non-loopback Control access (mandatory Bearer auth). Setting `--auth-token` or `--allow-origin` alone does **not** enable remote LAN Control.
- **Bounded shutdown wait**: On `SIGINT` or Unix `SIGTERM`, `connekt-hub` cancels listeners and waits up to a bounded `2s` cleanup timeout for `adb reverse` teardown and Bonjour child reaping before exiting.

For the full access control, authentication, CORS, and `app_id` specification, see [`docs/control-api.md`](../docs/control-api.md). For security boundaries and vulnerability reporting, see [`.github/SECURITY.md`](../.github/SECURITY.md).

## Running tests

```bash
cargo test --manifest-path server/Cargo.toml --workspace --locked
cargo test --manifest-path server/Cargo.toml -p connekt-hub --no-default-features --locked
cargo build --manifest-path server/Cargo.toml -p connekt-hub --locked
```
