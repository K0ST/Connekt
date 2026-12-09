#!/usr/bin/env bash
# Use the archive that would be uploaded, outside the SDK's Cargo workspace.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
consumer="$(mktemp -d "${TMPDIR:-/tmp}/connekt-rust-consumer.XXXXXX")"
trap 'rm -rf "$consumer"' EXIT
mkdir -p "$consumer/sdk" "$consumer/app/src"
tar -xzf "${1:?Expected a packaged connekt-hub .crate}" -C "$consumer/sdk" --strip-components=1
cp "$consumer/sdk/Cargo.lock" "$consumer/app/Cargo.lock"
cat > "$consumer/app/Cargo.toml" <<'EOF'
[package]
name = "consumer"
version = "0.0.0"
edition = "2021"
publish = false

[dependencies]
connekt-hub = { path = "../sdk" }
tokio = { version = "1", features = ["macros", "rt"] }
EOF
cat > "$consumer/app/src/main.rs" <<'EOF'
use connekt_hub::{ConnektHub, FileSaveOptions, FileSendOptions, LanWsConfig, PairingConfig, TransportPath};
use std::time::Duration;

#[tokio::main(flavor = "current_thread")]
async fn main() -> connekt_hub::Result<()> {
    let hub = ConnektHub::configure()
        .with_transports([TransportPath::Lan])
        .with_pairing(PairingConfig {
            dir: Some(std::env::args_os().nth(1).expect("private test directory").into()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .with_lan_ws(LanWsConfig {
            listen_addr: "127.0.0.1:0".into(),
            enable_udp_discovery: false,
            ..Default::default()
        })
        .start().await?;
    assert_eq!(hub.transport_names(), ["lan_ws"]);
    assert!(hub.paired_lan_enabled());
    assert!(hub.paired_peers().is_empty());
    assert!(!hub.forget_peer("unknown-client")?);
    let files = hub.channel("files");
    files.on_file(|file| async move {
        if file.src != "expected" { return file.reject("Unexpected sender"); }
        file.save_to_with("inbox", FileSaveOptions {
            max_bytes: Some(1024),
            ..Default::default()
        }).await
    }).await?;
    let mut options = FileSendOptions::default();
    options.meta.insert("source".into(), "test".into());
    assert!(files.broadcast_file_with("no-recipients", options).await?.is_empty());
    hub.shutdown_and_wait(Duration::from_secs(2)).await;
    Ok(())
}
EOF
# cargo package has already verified the crate and populated the dependency cache.
cargo run --offline --manifest-path "$consumer/app/Cargo.toml" \
    --target-dir "$ROOT_DIR/server/target" -- "$consumer/pairings"
echo "OK: External Rust app used the packaged crate, USB pairing settings, connection policy and file API."
