# Rust Core Library (`connekt-core`)

Embed the entire Connekt Hub directly inside any async Rust application (`tokio`) with zero GUI or CLI overhead.

## Installation (crates.io)

```bash
cargo add connekt-core
```

## Quick Start

```rust
use std::time::Duration;
use bytes::Bytes;
use connekt_core::{AdbConfig, ConnektHub, StreamMeta, UsbmuxConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::builder()
        .with_adb(AdbConfig::default())
        .with_usbmux(UsbmuxConfig::default())
        .start()
        .await?;

    // Subscribe to incoming messages (synchronous callback; never blocks router)
    hub.channel("telemetry")
        .on_message(|msg| {
            let text = std::str::from_utf8(&msg.payload).unwrap_or("<binary>");
            println!("[{}] {}", msg.src, text);
        })
        .await;

    // Handle incoming RPC requests from mobile / web peers
    hub.channel("echo")
        .on_request(|req| async move {
            let text = std::str::from_utf8(&req.payload).unwrap_or("");
            Ok(Bytes::from(format!("rust-echo:{text}")))
        })
        .await;

    // List connected peers
    let peers = hub.list_peers().await;
    if let Some(peer) = peers.first() {
        // 1. Multicast / unicast message
        hub.channel("notice").send(&peer.peer_id, "sync").await?;

        // 2. Request / Response
        let resp = hub
            .channel("ping")
            .request(&peer.peer_id, "hello", Duration::from_secs(5))
            .await?;
        println!("Reply: {}", std::str::from_utf8(&resp).unwrap_or("<binary>"));

        // 3. Binary Stream
        let meta = StreamMeta::from([("mime".into(), "image/png".into())]);
        let stream = hub.channel("files").open_stream(&peer.peer_id, meta).await?;
        stream.write(png_bytes).await?;
        stream.close().await?;
    }

    hub.shutdown_and_wait(Duration::from_secs(2)).await;
    Ok(())
}
```

## Standalone Binary (`connekt-hub`)

If you prefer an out-of-process Sidecar or want the built-in Web Debugger, download `connekt-hub` or `connekt-hub-headless` from [GitHub Releases](https://github.com/K0ST/Connekt/releases/latest) or build from source:

```bash
make server           # Full Hub + Web Debugger (:9527, loopback-only Control routes by default)
make server-headless  # Pure headless Sidecar (--no-default-features)
```

- **Default security**: Control routes (`/`, `/api/v1/*`, `/api/v1/control`) accept loopback clients only and enforce strict loopback `Origin` checks. Pass `--lan-control` / `--auth-token` / `--allow-origin` for remote LAN Control access (see [PC Control API](/control-api)).
- **Graceful shutdown**: `connekt-hub` traps both `SIGINT` and Unix `SIGTERM`, draining transport tasks (reaping Bonjour `dns-sd`/`avahi-publish-service` child processes and cleaning up `adb reverse` tunnels) within a `2s` window before exiting cleanly with status `0`.
