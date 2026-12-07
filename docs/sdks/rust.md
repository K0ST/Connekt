# Rust Hub SDK

Your Rust desktop app runs the Hub in its own process. Phones connect as Clients over USB by default. To accept [Web Clients](#enable-wi-fi-and-web-clients), enable the network listener.

## Install

```bash
cargo add connekt-hub
cargo add tokio --features macros,rt-multi-thread,signal
```

## Connect phones over USB

Save this as `src/main.rs` and run `cargo run`.

```rust
use connekt_hub::ConnektHub;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::create().await?;

    hub.channel("chat")
        .on_message(|msg| {
            let text = String::from_utf8_lossy(&msg.payload);
            println!("[{}] {text}", msg.src);
        })
        .await;

    hub.channel("echo")
        .on_request(|req| async move { Ok(req.payload) })
        .await;

    tokio::signal::ctrl_c().await?;
    hub.close().await;
    Ok(())
}
```

`create()` starts USB discovery in the background and returns without waiting for a phone. Android uses ADB and requires USB debugging. For iOS, trust the computer when prompted and make sure the computer can see the device.

Send `ping` on the `echo` channel from an [Android](/sdks/android#get-your-first-reply) or [iOS](/sdks/ios#connect) Client. The Hub replies with `ping`. Messages on `chat` appear in the terminal. Press Ctrl+C to stop.

## Enable Wi-Fi and Web Clients

To accept connections from the local network as well, replace the `create()` line with the following code.

```rust
use connekt_hub::{AdbConfig, LanWsConfig, UsbmuxConfig};

let hub = ConnektHub::builder()
    .with_adb(AdbConfig::default())
    .with_usbmux(UsbmuxConfig::default())
    .with_lan_ws(LanWsConfig::default())
    .start()
    .await?;
```

This listens on all network interfaces at port `9527`. Use a trusted network. A [Web Client](/sdks/web#connect) on the same computer can connect to `ws://127.0.0.1:9527/ws`. On another device, replace `127.0.0.1` with the computer's local IP address. The Rust SDK accepts WebSocket connections directly. Serve your web page from your own app.

## Send to a Client

Choose a `peer_id` from `hub.list_peers().await` with at least one active connection (`!peer.transports.is_empty()`). For a reply, the Client must handle requests on the same channel.

```rust
use std::time::Duration;

async fn send_example(
    hub: &ConnektHub,
    peer_id: &str,
) -> connekt_hub::Result<()> {
    let chat = hub.channel("chat");
    chat.send_to(peer_id, "hello").await?;
    let count = chat.broadcast("ready").await?;
    println!("Queued for {count} clients");

    let reply = hub.channel("echo")
        .request_to(peer_id, "ping", Duration::from_secs(3))
        .await?;
    println!("{}", String::from_utf8_lossy(&reply));
    Ok(())
}
```

`send_to` and `broadcast` return the number of Clients the Hub queued the message for. Use `request_to` when you need the recipient to confirm an action.

## Receive files

Register this handler before waiting for Ctrl+C, then send a file from [Android](/sdks/android#file-streams) or [Swift](/sdks/ios#file-streams). It reads one chunk at a time and prints the total size when the transfer finishes.

```rust
hub.channel("files")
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
```
