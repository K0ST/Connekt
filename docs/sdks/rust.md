# Rust Core Library (`connekt-core`)

Embed the Connekt Hub directly inside an async Rust (`tokio`) process, or run the standalone `connekt-hub` binary.

```bash
cargo add connekt-core bytes tokio --features tokio/full
```

## Three Hub modes

`ConnektHub::builder().start().await` starts with **zero transports** unless you attach them:

| Mode | Accepted clients | HTTP/WS Control API |
| :--- | :--- | :---: |
| **Embedded USB (`with_adb` + `with_usbmux`)** | Android & iOS USB only | No |
| **Embedded USB + LAN (`+ with_lan_ws`)** | USB + LAN mobile & browser peers (`/ws`) | No |
| **Standalone `connekt-hub`** | USB + LAN `/ws` + HTTP/WS Control API | Yes (`/api/v1/*`, `/sdk/connekt-peer.js`) |

## Quick start (USB + optional LAN WebSocket)

Stop any standalone `connekt-hub` first if both use USB. Drop `.with_lan_ws(...)` for USB-only.

```rust
use std::time::Duration;
use bytes::Bytes;
use connekt_core::{AdbConfig, ConnektHub, LanWsConfig, UsbmuxConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::builder()
        .with_adb(AdbConfig::default())
        .with_usbmux(UsbmuxConfig::default())
        .with_lan_ws(LanWsConfig::default()) // listens on 0.0.0.0:9527/ws
        .start()
        .await?;

    hub.channel("telemetry")
        .on_message(|msg| println!("[{}] {}", msg.src, String::from_utf8_lossy(&msg.payload)))
        .await;

    hub.channel("echo")
        .on_request(|req| async move {
            let text = std::str::from_utf8(&req.payload).unwrap_or("");
            Ok(Bytes::from(format!("rust-echo:{text}")))
        })
        .await;

    hub.channel("files")
        .on_stream(|mut stream| async move {
            let mut total = 0;
            while let Some(Ok(bytes)) = stream.recv().await { total += bytes.len(); }
            println!("Received {total} bytes");
        })
        .await;

    tokio::signal::ctrl_c().await?;
    hub.shutdown_and_wait(Duration::from_secs(2)).await;
    Ok(())
}
```

Test the `echo` handler from a browser or Node peer (`@connekt/client/peer`) against `ws://127.0.0.1:9527/ws` to get `rust-echo:ping`. Chain `.with_app_id("demo")` on the builder for product isolation.

## Sending to peers

```rust
let online: Vec<String> = hub.list_peers().await.into_iter()
    .filter(|p| !p.transports.is_empty())
    .map(|p| p.peer_id)
    .collect();

let notice = hub.channel("notice");
if let Some(first) = online.first() {
    notice.send_to(first, "hello").await?;
    let reply = hub.channel("echo").request_to(first, "ping", Duration::from_secs(3)).await?;
    println!("{}", String::from_utf8_lossy(&reply));
}
let count = notice.broadcast("ready").await?;
```

- `send_to` / `broadcast` return the number of peer queues accepted (full queues share `slow_consumer_timeout`, 10s default).
- Concurrent `write` calls on an `OutboundStream` stay contiguous; `try_write` returns `Ok(false)` without sending if another write is active.

## Standalone binary (`connekt-hub`)

Download from [GitHub Releases](https://github.com/K0ST/Connekt/releases/latest) or run from source (`make server` / `make server-headless`).

- Control routes are loopback-only by default. Pass `--lan-control` for remote LAN Control (Bearer auth); `--auth-token` or `--allow-origin` alone does not open LAN Control. See [PC Control API](/control-api).
- `shutdown_and_wait(2s)` and `connekt-hub`'s `2s` signal drain are bounded wait limits for ADB/Bonjour cleanup before exit.
