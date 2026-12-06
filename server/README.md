# Connekt Hub for Rust

Run [`connekt-hub`](https://github.com/K0ST/Connekt/releases/latest) on your computer, or embed [`connekt-core`](https://crates.io/crates/connekt-core) in a Rust app.

## Quick start

**Run the Hub from source.** From the repository root, run the following command and open [the Web Demo](http://127.0.0.1:9527/).

```bash
make server
```

For a Hub without the Web Demo, use `make server-headless` instead. Both builds support the [PC Control API](../docs/control-api.md).

**Embed the Hub in your app.** Run this in your Rust project, then follow the [Rust guide](../docs/sdks/rust.md) to enable USB or Wi-Fi.

```bash
cargo add connekt-core tokio --features tokio/full
```

## Defaults & security

Phones and browsers can connect over the local network. Only the Hub computer can use the Control API by default. For remote control, enable `--lan-control` and provide the Bearer token with each request.

See the [Security Policy](../.github/SECURITY.md) to report a vulnerability.

## Tests

Run both commands from the repository root.

```bash
cargo test --manifest-path server/Cargo.toml --workspace --locked
cargo test --manifest-path server/Cargo.toml -p connekt-hub --no-default-features --locked
```
