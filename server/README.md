# Connekt Hub for Rust

Use `connekt-hub` in a Rust desktop app. The Hub runs inside your app. Android, iOS and browser apps use the Client SDK to connect to it.

```bash
cargo add connekt-hub
cargo add tokio --features macros,rt-multi-thread,signal
```

```rust
use connekt_hub::ConnektHub;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::create().await?;
    hub.channel("echo")
        .on_request(|request| async move { Ok(request.payload) })
        .await;
    tokio::signal::ctrl_c().await?;
    hub.close().await;
    Ok(())
}
```

USB discovery starts in the background. Follow the [Rust guide](https://connekt.mobra.dev/sdks/rust) to enable Wi-Fi and connect browsers.

## Working on this repository

| Directory | Cargo package | Purpose |
| --- | --- | --- |
| `connekt-core/` | `connekt-hub` | Public Rust SDK |
| `connekt-hub/` | `connekt-runtime` | Internal program bundled with other Hub SDKs and used for demos |

The internal program builds as `connekt-hub`. Only the Rust SDK is published to crates.io. Run these checks from the repository root.

```bash
cargo test --manifest-path server/Cargo.toml --workspace --locked
cargo test --manifest-path server/Cargo.toml -p connekt-runtime --no-default-features --locked
```

For the [Web Demo](http://127.0.0.1:9527/), run `make server`. The smaller `make server-headless` build skips the demo pages. Both builds serve the [PC Control API](https://connekt.mobra.dev/control-api) and the browser module at `/sdk/connekt-client.js`. Only the Hub computer can use the Control API by default. For remote control, enable `--lan-control` and provide the Bearer token with each request.

See the [Security Policy](https://github.com/K0ST/Connekt/blob/main/.github/SECURITY.md) to report a vulnerability.
