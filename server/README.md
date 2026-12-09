# Connekt Hub for Rust

Embed a Connekt Hub inside a Rust desktop application to exchange messages, RPC requests, binary streams, and verified files with Android, iOS, macOS, and browser Clients over USB and encrypted Wi-Fi.

Building `connekt-hub` requires **Rust 1.89** or later.

## Quick start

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

`ConnektHub::create()` starts ADB, Android USB Accessory (AOA), iOS `usbmux`, and the paired LAN TLS listener in the background with USB preferred. See the [Rust Hub guide](https://connekt.mobra.dev/sdks/rust) for full examples.

## Connection policy, pairing and transports

Use `ConnektHub::builder()` to customize transports, pairing, Android USB mode, or custom transport drivers:

```rust
use connekt_hub::{
    AndroidUsbConfig, AndroidUsbMode, ConnektHub, PairingCodeOptions, PairingConfig,
    PairingMode, TransportPath,
};

let hub = ConnektHub::builder()
    .with_transports([TransportPath::Lan, TransportPath::Usb])
    .with_pairing(PairingConfig {
        mode: PairingMode::Required,
        ..Default::default()
    })
    .with_android_usb(AndroidUsbConfig {
        mode: AndroidUsbMode::Auto,
        ..Default::default()
    })
    .start()
    .await?;

// Generate a one-time 6-digit wireless pairing code and QR URI:
let code = hub.create_pairing_code(PairingCodeOptions::default())?;
println!("Code: {}  QR: {}", code.code, code.qr_payload);

// Or handle wireless approval requests (compare verification_code on both screens):
let sub = hub.on_pairing_request(|req| async move {
    println!("Pairing request from {} ({})", req.info.app_name, req.info.verification_code);
    req.approve();
})?;
```

- **Connection policy (`with_transports`)**: Pass `[TransportPath::Usb]` for verified wired USB only, `[TransportPath::Lan]` for LAN only, or list both in priority order (`[TransportPath::Lan, TransportPath::Usb]` prefers Wi-Fi while keeping a verified cable as backup).
- **USB and wireless pairing**: Mobile Clients connected over wired USB enroll pinned-TLS credentials automatically. For cable-free pairing, use `hub.create_pairing_code(...)` or `hub.on_pairing_request(...)`. To also accept unpaired Web or LAN Clients on a trusted network, configure `PairingMode::Optional` and `.with_lan_ws(LanWsConfig::default())`. See [USB and wireless pairing](https://connekt.mobra.dev/guide/architecture#usb-pairing).
- **Android USB Accessory (AOA)**: Configure `with_android_usb(...)` and inspect or connect attached devices with `hub.android_usb_devices().await?` and `hub.connect_android_usb(&id).await?`. See [Android USB (ADB & AOA)](https://connekt.mobra.dev/guide/android-usb).
- **Custom transports**: Plug in any custom `Transport` implementation with `ConnektHub::builder().with_transport(my_transport)`. See [Multipath and failover](https://connekt.mobra.dev/guide/architecture#multipath-and-failover).

## Verified file transfers and multipath

Send and receive files with end-to-end SHA-256 verification, automatic multipath USB + Wi-Fi aggregation, checkpoint resume, and per-transfer rate caps. Each destination must register a receiver on the same channel.

```rust
use connekt_hub::{FileSaveOptions, FileSendOptions};

let assets = hub.channel("assets");

// Receive files into a local directory with a 20 MiB cap:
assets.on_file(|file| async move {
    if file.src != "phone-a" || !file.meta.contains_key("captureId") {
        return file.reject("Unexpected sender or missing capture ID");
    }
    file.save_to_with(
        "./inbox",
        FileSaveOptions {
            max_bytes: Some(20 * 1024 * 1024),
            ..Default::default()
        },
    )
    .await
})
.await?;

// Send to one Client or a list of Clients, with metadata and optional throttling:
let mut options = FileSendOptions::default();
options.meta.insert("captureId".into(), "shot-42".into());
options.max_bytes_per_sec = 10 * 1024 * 1024; // 0 = unlimited

let receipt = assets.send_file_to_with("phone-a", "./poster.png", options).await?;
let results = assets.send_file_to(["phone-a", "phone-b"], "./poster.png").await?;
```

- **Single, group, and broadcast sends**: A single send returns a verified `FileReceipt`. Multi-peer sends and `assets.broadcast_file(path).await?` return a `Vec<FileResult>` with each peer's `peer_id` and `FileStatus`. Keep the original file on `FileStatus::Unconfirmed`.
- **Metadata (`FileSendOptions.meta`)**: String keys and values up to 8 KiB of compact UTF-8 JSON, visible to the receiver in `file.meta` before accepting bytes. Treat metadata as untrusted input and always choose local paths yourself.
- **Collision handling and exact paths**: `file.save_to(dir)` creates missing directories and appends a numbered suffix on name conflicts (such as `photo (1).png`). Use `file.save_as(path)` (or set `FileSaveOptions.name`) to require an exact unused destination without overwriting.
- **Multipath aggregation and resume**: Large files automatically stripe across active USB and paired Wi-Fi paths (with dynamic link join when a cable plugs in) and resume from verified checkpoints after interruption. Inspect per-path throughput and segments in `FileProgress`. See [Multipath and resume](https://connekt.mobra.dev/file-transfer#multipath-and-resume) and [Progress and segments](https://connekt.mobra.dev/file-transfer#progress-and-segments).
- **Atomic disk publication**: Files stage privately and publish atomically without overwriting existing targets via exclusive no-clobber persistence (`persist_noclobber` using `renameatx_np` on macOS, `renameat2` on Linux, exclusive moves on Windows, and safe cross-device staging fallback across filesystems including exFAT).
- **Storage errors**: Inspect `ConnektError::FileTransfer(reason)` for `PERMISSION_DENIED`, `INSUFFICIENT_STORAGE`, `DESTINATION_UNAVAILABLE`, or `STORAGE_UNSUPPORTED`; local receiver paths are never exposed over the wire.

See [Rust file transfers](https://connekt.mobra.dev/sdks/rust#send-and-receive-files), [File transfers](https://connekt.mobra.dev/file-transfer), and [Storage, permissions and WebViews](https://connekt.mobra.dev/guide/storage-and-webviews).

## Repository layout

This section is for contributors working inside the Connekt repository.

| Directory | Cargo package | Purpose |
| --- | --- | --- |
| `connekt-core/` | `connekt-hub` | Public Rust SDK published to crates.io |
| `connekt-hub/` | `connekt-runtime` | Internal headless runtime bundled with the Node.js and Python Hub SDKs |

Run workspace tests from the repository root:

```bash
cargo test --manifest-path server/Cargo.toml --workspace --locked
```

For the interactive Web Demo, run `make server` (`connekt-web-demo` in `examples/web-demo/`). The pure headless `make server-headless` binary (`connekt-runtime`) serves the [PC Control API](https://connekt.mobra.dev/control-api) and browser client module with no demo routes. Control API access is loopback-only by default; pass `--lan-control` and a Bearer token for remote control.

See the [Security Policy](https://github.com/K0ST/Connekt/blob/main/.github/SECURITY.md) to report a vulnerability.
