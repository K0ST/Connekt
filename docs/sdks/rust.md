# Rust Core Library (`connekt-core`)

Embed the entire Connekt Hub directly inside any async Rust application (`tokio`) with zero GUI or CLI overhead.

## Installation

Use a local checkout for these examples. Replace `/path/to/Connekt` with its location.

```bash
cargo add --path /path/to/Connekt/server/connekt-core
cargo add bytes
cargo add tokio --features full
```

## Quick Start

```rust
use std::time::Duration;
use bytes::Bytes;
use connekt_core::{AdbConfig, ConnektHub, UsbmuxConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::builder()
        .with_adb(AdbConfig::default())
        .with_usbmux(UsbmuxConfig::default())
        .start()
        .await?;

    // Each channel processes messages in order. Keep callbacks short.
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

    // Receive files one chunk at a time.
    hub.channel("files")
        .on_stream(|mut stream| async move {
            let mut total = 0;
            while let Some(chunk) = stream.recv().await {
                match chunk {
                    Ok(bytes) => total += bytes.len(),
                    Err(err) => {
                        eprintln!("Transfer interrupted: {err}");
                        return;
                    }
                }
            }
            println!("Received {total} bytes");
        })
        .await;

    // Give devices time to connect. Press Ctrl+C to stop the Hub.
    tokio::signal::ctrl_c().await?;
    hub.shutdown_and_wait(Duration::from_secs(2)).await;
    Ok(())
}
```

### Sending to several devices

```rust
let notice = hub.channel("notice");
notice.send_to("phone", "hello").await?;
notice.send_to(["phone", "tablet"], "sync").await?;
let count = notice.broadcast("ready").await?;
let reply = hub.channel("echo")
    .request_to("phone", "ping", Duration::from_secs(3)).await?;
```

Replace `"phone"` and `"tablet"` with IDs from `hub.list_peers().await`. The return value counts devices that accepted the message into their queues. Ready devices receive it immediately. Full queues share one `slow_consumer_timeout` (10 seconds by default). Check the returned count if partial delivery matters.

With a single target, a full queue returns `ConnektError::Timeout` after the same wait. Opening a stream also returns this error if no receiver accepted the stream and at least one queue timed out. Requests use the deadline you pass to `request_to`.

Concurrent `write` calls on one stream keep their chunks together. If another write is in progress, `try_write` returns `Ok(false)` and sends no bytes from that call.

## Standalone Binary (`connekt-hub`)

If you prefer an out-of-process Sidecar or want the built-in Web Debugger, download `connekt-hub` or `connekt-hub-headless` from [GitHub Releases](https://github.com/K0ST/Connekt/releases/latest) or build from source:

```bash
make server           # Full Hub + Web Debugger (:9527, loopback-only Control routes by default)
make server-headless  # Pure headless Sidecar (--no-default-features)
```

- **Default security**: Control routes (`/`, `/api/v1/*`, `/api/v1/control`) accept loopback clients only and enforce strict loopback `Origin` checks. Pass `--lan-control` / `--auth-token` / `--allow-origin` for remote LAN Control access (see [PC Control API](/control-api)).
- **Graceful shutdown**: `connekt-hub` traps both `SIGINT` and Unix `SIGTERM`, draining transport tasks (reaping Bonjour `dns-sd`/`avahi-publish-service` child processes and cleaning up `adb reverse` tunnels) within a `2s` window before exiting cleanly with status `0`.
