# Rust Hub SDK

Your Rust desktop app runs the Hub in its own process. Phones connect as Clients over USB by default and pair automatically for encrypted Wi-Fi reconnection. To accept unpaired [Web Clients](#enable-wi-fi-and-web-clients) on the local network, enable the LAN WebSocket listener with optional pairing.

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

`ConnektHub::create()` starts USB discovery (ADB, AOA, and iOS `usbmux`) plus the encrypted paired-LAN TLS listener in the background and returns without waiting for a phone. Android ADB requires USB debugging (or use [Android USB accessory mode](#android-usb-accessory-mode) with debugging off). For iOS, trust the computer when prompted.

Send `ping` on the `echo` channel from an [Android](/sdks/android#get-your-first-reply) or [iOS](/sdks/ios#connect) Client. The Hub replies with `ping`, and messages on `chat` appear in the terminal. Press Ctrl+C to stop.

To unregister handlers on a channel later, call `clear_message_handlers().await`, `remove_request_handler().await`, `remove_stream_handler().await`, or `remove_file_handler().await` directly on `hub.channel("...")` (or on `hub`).

## Enable Wi-Fi and Web Clients

To accept unpaired LAN Clients (such as browsers on this computer or a trusted local network) alongside USB and paired mobile TLS connections, configure `LanWsConfig` with `PairingMode::Optional`:

```rust
use connekt_hub::{
    AdbConfig, ConnektHub, LanWsConfig, PairingConfig, PairingMode, UsbmuxConfig,
};

let hub = ConnektHub::builder()
    .with_adb(AdbConfig::default())
    .with_usbmux(UsbmuxConfig::default())
    .with_lan_ws(LanWsConfig::default())
    .with_pairing(PairingConfig {
        mode: PairingMode::Optional,
        ..Default::default()
    })
    .start()
    .await?;
```

Or use `ConnektHub::configure()` to keep the desktop defaults while enabling unpaired LAN on a free port and reading `hub.lan_ws_urls().await`:

```rust
use connekt_hub::{ConnektHub, PairingConfig, PairingMode};

let hub = ConnektHub::configure()
    .with_pairing(PairingConfig {
        mode: PairingMode::Optional,
        ..Default::default()
    })
    .start()
    .await?;
println!("LAN URLs: {:?}", hub.lan_ws_urls().await);
```

Without `PairingMode::Optional`, remote non-loopback plaintext `ws://` connections are rejected with `PAIRING_REQUIRED`. With `LanWsConfig::default()`, the listener binds `0.0.0.0:9527`; a [Web Client](/sdks/web#connect) on this computer connects to `ws://127.0.0.1:9527/ws`, and another device on a trusted LAN uses the computer's local IP address. Paired mobile TLS connections remain active on `hub.paired_lan_urls()`.

### Connection policy {#connection-policy}

By default, a USB Hub pairs mobile apps for encrypted Wi-Fi on their first wired connection. The pairing directory defaults to a deterministic path derived from `app_id`; set `PairingConfig { dir: Some(path), ..Default::default() }` via `.with_pairing(...)` to choose a custom private location. [USB pairing](../guide/architecture.md#usb-pairing)

Use `ConnektHub::configure()` to keep the defaults while changing individual settings. For example, to prefer LAN and keep USB as a hot standby:

```rust
use connekt_hub::{ConnektHub, TransportPath};

let hub = ConnektHub::configure()
    .with_transports([TransportPath::Lan, TransportPath::Usb])
    .start()
    .await?;
```

Read `peer.connection` (including live per-path RTT, jitter, throughput and queue depth in `peer.connection.paths`) on a fresh snapshot from `hub.list_peers().await` or `hub.get_peer(peer_id).await`. See [connection policy](../guide/architecture.md#connection-policy).

### Wireless pairing

For phones without a USB cable, pair over the local network using either a one-time 6-digit code / QR URI or an approval prompt with 6-digit SAS verification:

```rust
use connekt_hub::{ConnektHub, PairingCodeOptions};
use std::time::Duration;

let hub = ConnektHub::create().await?;

// 1) QR code or 6-digit short code (CPace-X25519 PAKE)
let pairing_code = hub.create_pairing_code(PairingCodeOptions {
    ttl: Duration::from_secs(120),
    max_uses: 1,
})?;
println!("Code: {}  QR: {}", pairing_code.code, pairing_code.qr_payload);

// 2) LAN discovery + 6-digit SAS approval
let sub = hub.on_pairing_request(|req| async move {
    println!("Pair {} ({})? SAS: {}", req.info.app_name, req.info.model, req.info.verification_code);
    req.approve(); // or req.reject()
})?;
```

Use `hub.cancel_pairing_code(&pairing_code.id)`, `hub.paired_peers()`, and `hub.forget_peer(peer_id)` to manage active codes and saved devices. Cancel `sub` when you stop accepting approval requests.

## Send to a Client

Choose a `peer_id` from `hub.list_peers().await` with at least one active connection (`!peer.transports.is_empty()`). For a reply, the Client must handle requests on the same channel.

```rust
use connekt_hub::ConnektHub;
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

## Send and receive files

Verified file transfers confirm size and SHA-256 on the receiver before committing. Replace `"phone-a"` with a trusted Client's `peer_id` and register a matching handler on the destination app.

```rust
use connekt_hub::{FileSaveOptions, FileSendOptions};
use std::sync::Arc;

let files = hub.channel("assets");
files.on_file(|file| async move {
    if file.src != "phone-a" {
        return file.reject("Unexpected sender");
    }
    println!("Offer on channel '{}': {}", file.channel(), file.name);
    file.save_to_with("./inbox", FileSaveOptions {
        max_bytes: Some(20 * 1024 * 1024),
        ..Default::default()
    }).await
}).await?;

let mut options = FileSendOptions {
    max_bytes_per_sec: 20 * 1024 * 1024, // 0 = unlimited
    on_progress: Some(Arc::new(|p| {
        println!(
            "{} {:?} {}/{:?} (resumed {}, {} segments)",
            p.peer_id, p.stage, p.bytes, p.total_bytes, p.resumed_bytes, p.segments.len()
        );
    })),
    ..Default::default()
};
options.meta.insert("projectId".into(), "10086".into());
let receipt = files.send_file_to_with("phone-a", "./poster.png", options).await?;
println!("{} {}", receipt.name, receipt.sha256);
```

Key behaviors:

- **Single, group, or broadcast:** `send_file_to` / `send_file_to_with` returns `FileReceipt` for one peer ID and `Vec<FileResult>` for a slice/collection of peer IDs. `broadcast_file` / `broadcast_file_with` sends to all online Clients. Check each `FileResult.status`; keep the original on `FileStatus::Unconfirmed`.
- **Save targets & atomic publish:** `file.save_to(dir)` and `file.save_to_with(dir, opts)` create missing directories and pick a numbered name (`photo (1).png`) on collision unless an explicit `FileSaveOptions.name` is set. `file.save_as(path)` and `file.save_as_with(path, opts)` save to an exact unused file path and fail if it already exists. Publication is atomic and no-clobber across modern filesystems including APFS, ext4, NTFS and exFAT.
- **Progress & multipath/resume:** `FileProgress.total_bytes` is `Option<u64>` (`None` when the sender could not declare a size), `stage` uses `FileStage::Sending` for active transfer in both send and receive directions, and `by_path` / `segments` report per-path throughput and merged byte intervals. Native transfers >= 2 MiB aggregate healthy USB + Wi-Fi paths automatically (including dynamic USB hot-plug join), and transfers >= 256 KiB persist leased resume checkpoints in the destination's SDK-owned `.connekt-file-state/` directory. `FileSendOptions` implements `Debug` and `Clone`.
- **Cleanup:** Call `files.remove_file_handler().await` (or `hub.remove_file_handler("assets").await`) to stop receiving.

See [file transfers](../file-transfer.md) for multipath, resume, progress segments and cancellation, and [desktop storage](../guide/storage-and-webviews.md#desktop-hubs) for permissions and errors.

### Raw streams

Use `open_stream` and `on_stream` for live data such as video or arbitrary byte streams that do not need file offer negotiation:

```rust
hub.channel("video")
    .on_stream(|mut stream| async move {
        let mut total = 0;
        while let Some(chunk) = stream.recv().await {
            match chunk {
                Ok(bytes) => total += bytes.len(),
                Err(err) => {
                    eprintln!("Stream failed: {err}");
                    return;
                }
            }
        }
        println!("Received {total} bytes");
    })
    .await;
```

## Custom transports

Register custom drivers with `ConnektHub::builder().with_transport(my_transport)`:

- Implement `Transport::kind()` returning `Some(TransportKind::Custom("my_link".into()))` and optionally override `Transport::physical_group()` (1–64 ASCII `[A-Za-z0-9._-]`) to group drivers that share physical bandwidth (namespaced as `"custom:<group>"` in `PathInfo.group` and file scheduling; defaults to `"custom"`).
- **Policy rule:** Custom transports cannot be combined with `.with_transports(...)`, because `with_transports` restricts the Hub to built-in `usb` and `lan` paths and rejects custom listeners with `ConnektError::InvalidArgument` at startup.
- Keep `ConnectionMeta.wired_usb = false` on custom adapters; only built-in physical USB transports verify a cable and bootstrap USB pairing.

## Android USB accessory mode

Connect an Android phone over USB with debugging turned off by configuring `with_android_usb(AndroidUsbConfig { ... })`, listing attached candidates with `hub.android_usb_devices().await?`, and connecting a user-selected device with `hub.connect_android_usb(&device.id).await?`. See [Android USB setup and examples](../guide/android-usb.md).
