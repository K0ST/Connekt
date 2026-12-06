# Rust Core Library (`connekt-core`)

Embed the Connekt Hub directly inside any async Rust (`tokio`) application, or run the standalone `connekt-hub` binary.

## Three ways to run a Hub in Rust

Calling `ConnektHub::builder().start().await` without adding any transports starts a Hub with **zero external transports** (useful for in-process tests or custom `Transport` adapters). Choose the setup that matches which clients need to connect:

| Setup | Accepted clients | Built-in Control API & `/m` Web UI? |
| :--- | :--- | :--- |
| **1. Embedded USB-only (`with_adb` + `with_usbmux`)** | Android USB & iOS USB only | No |
| **2. Embedded USB + LAN WS (`+ with_lan_ws`)** | Android USB, iOS USB, LAN mobile peers, and browser peers (`ws://<host>:9527/ws`) | No (`connekt-core` does not serve `/`, `/m`, or `/api/v1/*`) |
| **3. Standalone `connekt-hub` binary (`make server` / `make server-headless`)** | USB + LAN device `/ws` + HTTP/WS Control API | Yes (`/` and `/m` in full build; `/sdk/connekt-peer.js` in both) |

## Installation

::: info Version notice
Use a local checkout for these examples (`send_to`, `request_to`, `broadcast`, `with_app_id`). Replace `/path/to/Connekt` with your repository path.
:::

```bash
cargo add --path /path/to/Connekt/server/connekt-core
cargo add bytes
cargo add tokio --features full
```

## Quick start: embedded USB Hub (Android & iOS)

Stop any standalone `connekt-hub` first so both processes do not compete for the same USB ports. This example enables **USB transports only** (`adb` and `usbmux`) and responds to `echo` requests with `rust-echo:<text>`.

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

    // Handle incoming RPC requests from USB-connected mobile peers.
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

    println!("Embedded USB Hub ready. Press Ctrl+C to stop.");
    tokio::signal::ctrl_c().await?;
    hub.shutdown_and_wait(Duration::from_secs(2)).await;
    Ok(())
}
```

## Accepting browser & LAN peers in an embedded Hub

Embedded `connekt-core` does **not** serve the standalone `/m` demo page. To accept browser or LAN mobile peers directly inside your Rust binary, attach `LanWsConfig`:

```rust
use std::time::Duration;
use bytes::Bytes;
use connekt_core::{AdbConfig, ConnektHub, LanWsConfig, UsbmuxConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::builder()
        .with_adb(AdbConfig::default())
        .with_usbmux(UsbmuxConfig::default())
        .with_lan_ws(LanWsConfig::default()) // listens on 0.0.0.0:9527 at /ws
        .start()
        .await?;

    hub.channel("echo")
        .on_request(|req| async move {
            let text = std::str::from_utf8(&req.payload).unwrap_or("");
            Ok(Bytes::from(format!("rust-echo:{text}")))
        })
        .await;

    println!("Embedded USB + LAN Hub listening on ws://127.0.0.1:9527/ws");
    tokio::signal::ctrl_c().await?;
    hub.shutdown_and_wait(Duration::from_secs(2)).await;
    Ok(())
}
```

With that binary running, verify the `rust-echo:ping` response from a browser app or Node.js peer (`@connekt/client/peer`):

```js
import { ConnektPeer } from "@connekt/client/peer";

const peer = new ConnektPeer({ autoReconnect: false, persistIdentity: false });
try {
  await peer.connect("ws://127.0.0.1:9527/ws");
  const reply = await peer.channel("echo").request("ping");
  console.log(reply.text); // rust-echo:ping
} finally {
  peer.disconnect();
}
```

To isolate a product group in an embedded Hub, chain `.with_app_id("demo")` on `ConnektHub::builder()`. See [Multiple Hubs & App IDs](/control-api#separate-products).

## Sending to connected peers

Always filter `hub.list_peers().await` for peers with `!p.transports.is_empty()` so temporarily reconnecting peers are not treated as active links:

```rust
use std::time::Duration;

async fn notify_peers(hub: &connekt_core::ConnektHub) -> connekt_core::Result<()> {
    let online: Vec<String> = hub
        .list_peers()
        .await
        .into_iter()
        .filter(|p| !p.transports.is_empty())
        .map(|p| p.peer_id)
        .collect();

    let notice = hub.channel("notice");
    if let Some(first) = online.first() {
        notice.send_to(first, "hello").await?;
        let reply = hub
            .channel("echo")
            .request_to(first, "ping", Duration::from_secs(3))
            .await?;
        println!("Reply: {}", String::from_utf8_lossy(&reply));
    }
    if online.len() >= 2 {
        let group: Vec<&str> = online.iter().take(2).map(String::as_str).collect();
        notice.send_to(group.as_slice(), "sync").await?;
    }
    let count = notice.broadcast("ready").await?;
    println!("Broadcast queued to {count} peers");
    Ok(())
}
```

- `send_to` and `broadcast` return the count of peer queues that accepted the message. Full queues share one `slow_consumer_timeout` (10 seconds by default).
- With a single target, a full queue returns `ConnektError::Timeout` after `slow_consumer_timeout`. Opening a stream also returns `Timeout` if no receiver accepted it and at least one queue timed out. Requests use the `Duration` passed to `request_to`.
- Concurrent `write` calls on one `OutboundStream` keep each call's chunks contiguous. If another write is in progress, `try_write` returns `Ok(false)` and sends zero bytes.

## Standalone binary (`connekt-hub`)

If you want the HTTP/WS Control API, `/sdk/connekt-peer.js`, or the embedded Web Debugger (`/` and `/m`), run `connekt-hub` or `connekt-hub-headless` from source (or [GitHub Releases](https://github.com/K0ST/Connekt/releases/latest)):

```bash
make server           # Full Hub + Web Debugger (:9527)
make server-headless  # Pure headless Sidecar (--no-default-features)
```

- **Default access rules**: Control routes (`/`, `/api/v1/*`, `/api/v1/control`) accept loopback clients only with strict `Origin` validation. Pass `--lan-control` to allow remote LAN Control clients (Bearer auth is enabled automatically); `--auth-token` or `--allow-origin` alone does **not** enable remote LAN Control access. See [PC Control API](/control-api).
- **Bounded shutdown wait**: On `SIGINT` or Unix `SIGTERM`, `connekt-hub` cancels listeners and waits up to a bounded `2s` timeout for transport cleanup (`adb reverse` removal and Bonjour child reaping) before exiting. That `2s` value is an upper wait limit on shutdown, not a guarantee that slow external processes always finish inside 2 seconds.
