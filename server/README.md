# Connekt PC Server (Rust Workspace)

Rust workspace powering the Connekt PC Hub and core routing library:

- **`connekt-core`** ([crates.io](https://crates.io/crates/connekt-core)): Pure async Rust library (zero GUI/CLI dependencies) providing `Transport` / `Connection` abstractions, compact binary wire framing, `PeerRegistry`, `StreamTable`, reliable USB ↔ Wi-Fi failover, and `ConnektHub`.
- **`connekt-hub`** ([GitHub Releases](https://github.com/K0ST/Connekt/releases/latest)): Standalone Hub / Sidecar binary exposing the local HTTP + WebSocket Control API (see [`docs/control-api.md`](../docs/control-api.md)), ADB/usbmuxd USB bridges, LAN `/ws` + UDP/Bonjour discovery, and optional embedded Web Debugger (`--no-default-features` for pure headless Sidecar).

## Quick Start

```bash
# Embed the library in Rust
cargo add connekt-core

# Or run the Hub locally from source
make server           # Full Hub + Web Debugger (:9527)
make server-headless  # Pure headless Sidecar
```

## Security & Control API Defaults

`connekt-hub` binds `--listen 0.0.0.0:9527` by default so LAN mobile/browser peers can connect to device-facing routes (`/ws`, `/sdk/connekt-peer.js`, `/m`, `/demo/renderers.js`), while **Control routes** (`/`, `/api/v1/*`, `/api/v1/control`) are restricted by default:

- **Loopback-only Control access**: By default, Control routes accept loopback clients (`127.0.0.1`, `::1`, `::ffff:127.0.0.1`) only and return `403 Forbidden` to non-loopback clients. Sidecar mode (`--listen 127.0.0.1:0 --no-lan-ws`) works with zero extra flags or tokens.
- **Strict CORS & Control WS `Origin` validation**: Control routes allow absent `Origin` (native CLI/SDK/Sidecar clients), exact loopback origins (`http(s)://localhost`, `127.0.0.1`, `[::1]`), and origins passed via repeatable `--allow-origin <origin>` (`CONNEKT_ALLOW_ORIGIN`). Disallowed or malformed origins (including `Origin: null` from `file://`) return `403 Forbidden`.
- **Opt-in LAN Control (`--lan-control` / `--auth-token`)**:
  - `--lan-control` (`CONNEKT_LAN_CONTROL`): Enables non-loopback Control access protected by mandatory Bearer token auth (`Authorization: Bearer <token>`, or `?token=<token>` on `/` and `/api/v1/control`). If `--auth-token` is omitted, a 256-bit OS CSPRNG hex token is auto-generated, logged at startup, and emitted in `--ready-json` (never exposed on `/api/v1/health`). In `--lan-control` mode, exact same-`Host` browser origins (e.g. opening `http://<lan-ip>:9527/?token=<token>`) are also allowed alongside loopback and `--allow-origin`.
  - `--auth-token <token>` (`CONNEKT_AUTH_TOKEN`): Enforces Bearer token auth on **all** Control requests including loopback (with or without `--lan-control`).
- **USB Transport Trust Precedence**: While a peer is backed by a USB-authenticated session (`adb` or `usbmux`, including across its temporary offline resume grace window), lower-trust (`lan`/`relay`) handshakes with a mismatched `session_id` or legacy non-reliable handshakes are rejected without disrupting the session.

## Graceful Shutdown (Unix `SIGTERM` & `SIGINT`)

`connekt-hub` handles both `SIGINT` and Unix `SIGTERM` (registered before `--ready-json` is emitted), cancelling active listeners and awaiting bounded cleanup (`2s`) to tear down `adb reverse` tunnels and kill/reap Bonjour (`dns-sd` / `avahi-publish-service`) child processes before exiting with code `0`.

## Running Tests

```bash
cargo test --manifest-path server/Cargo.toml --workspace --locked
cargo test --manifest-path server/Cargo.toml -p connekt-hub --no-default-features --locked
cargo build --manifest-path server/Cargo.toml -p connekt-hub --locked
```
