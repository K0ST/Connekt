# Rust SDK

Use `connekt-core` to run a Hub inside your Rust app. If you only need the Hub executable, [download the standalone Hub](#standalone-binary-connekt-hub).

## Install

Run this in your Rust project.

```bash
cargo add connekt-core tokio --features tokio/full
```

## Three Hub modes

| Setup | How devices connect | Web Demo and [PC Control API](/control-api) |
| :--- | :--- | :--- |
| Embedded USB | Android and iPhone via USB | No |
| Embedded USB + LAN | USB, Wi-Fi and browsers | No |
| Standalone `connekt-hub` | USB, Wi-Fi and browsers | Yes |

## Quick start (USB + optional LAN WebSocket)

Stop any standalone Hub using the same devices or port. Save this as `src/main.rs` and run `cargo run`. For USB only, remove the `.with_lan_ws(...)` line.

```rust
use std::time::Duration;
use connekt_core::{AdbConfig, ConnektHub, LanWsConfig, UsbmuxConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::builder()
        .with_adb(AdbConfig::default())
        .with_usbmux(UsbmuxConfig::default())
        .with_lan_ws(LanWsConfig::default())
        .start()
        .await?;

    hub.channel("chat")
        .on_message(|msg| {
            let text = String::from_utf8_lossy(&msg.payload);
            println!("[{}] {text}", msg.src);
        })
        .await;

    hub.channel("echo")
        .on_request(|req| async move { Ok(req.payload) })
        .await;

    hub.channel("file_drop")
        .on_stream(|mut stream| async move {
            let mut total = 0;
            while let Some(chunk) = stream.recv().await {
                match chunk {
                    Ok(bytes) => total += bytes.len(),
                    Err(err) => {
                        eprintln!("Transfer failed: {err}");
                        return;
                    }
                }
            }
            println!("Received {total} bytes");
        })
        .await;

    tokio::signal::ctrl_c().await?;
    hub.shutdown_and_wait(Duration::from_secs(2)).await;
    Ok(())
}
```

Send `ping` on the `echo` channel from a connected [Android](/sdks/android) or [iOS](/sdks/ios) app. The app should receive `ping` back. A browser on the same computer can connect to `ws://127.0.0.1:9527/ws` using the [browser SDK](/sdks/typescript#browser-peer).

The example prints `chat` messages and reports the size of each completed `file_drop` transfer. Press Ctrl+C to stop.

## Sending to peers

Choose a `peer_id` from `hub.list_peers().await` with at least one active connection (`!peer.transports.is_empty()`). For a reply, the recipient must handle requests on the same channel.

```rust
async fn send_example(
    hub: &ConnektHub,
    peer_id: &str,
) -> connekt_core::Result<()> {
    let chat = hub.channel("chat");
    chat.send_to(peer_id, "hello").await?;
    let count = chat.broadcast("ready").await?;
    println!("Queued for {count} peers");

    let reply = hub.channel("echo")
        .request_to(peer_id, "ping", Duration::from_secs(3))
        .await?;
    println!("{}", String::from_utf8_lossy(&reply));
    Ok(())
}
```

`send_to` and `broadcast` return the number of peers the Hub queued the message for. Use `request_to` when you need the recipient to confirm an action.

## Standalone binary (`connekt-hub`)

Follow the [demo instructions](/guide/demos#build-run) to try the standalone Hub. From the repository root, run `make server` for the full Hub or `make server-headless` to skip the Web Demo.
