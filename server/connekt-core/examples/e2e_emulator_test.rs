use connekt_core::{AdbConfig, ConnektHub, TransportKind};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const APP_A: &str = "dev.mobra.connekt.demo.appa";
const APP_B: &str = "dev.mobra.connekt.demo.appb";
const TIMEOUT: Duration = Duration::from_secs(5);

/// Run both Android demo apps on one device. Set ANDROID_SERIAL to select it.
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let hub = ConnektHub::builder()
        .with_adb(AdbConfig::default())
        .start()
        .await?;
    let result = verify(&hub).await;
    hub.shutdown_and_wait(TIMEOUT).await;
    result
}

async fn verify(hub: &ConnektHub) -> Result<(), Box<dyn std::error::Error>> {
    let target = std::env::var("ANDROID_SERIAL")
        .ok()
        .filter(|s| !s.is_empty());
    println!("[E2E] Waiting for both demo apps on the same ADB device...");
    let deadline = Instant::now() + Duration::from_secs(30);
    let (peer_a, peer_b) = loop {
        // A suspended session can retain both its serial and its last active transport.
        let peers = hub.list_peers().await;
        let online = peers.iter().filter(|p| {
            p.active_transport == TransportKind::Adb
                && p.transports.contains(&TransportKind::Adb)
                && p.serial.as_deref().is_some_and(|s| !s.is_empty())
                && (target.is_none() || p.serial == target)
        });
        if let Some(pair) = online
            .clone()
            .filter(|a| a.package_name == APP_A)
            .find_map(|a| {
                online
                    .clone()
                    .find(|b| b.package_name == APP_B && b.serial == a.serial)
                    .map(|b| (a.clone(), b.clone()))
            })
        {
            break pair;
        }
        if Instant::now() > deadline {
            return Err(format!(
                "Timed out waiting for both demo apps on {target:?}. Active ADB apps: {:?}",
                online
                    .map(|p| (&p.package_name, &p.serial))
                    .collect::<Vec<_>>()
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    };
    println!(
        "[E2E] PASS 1: serial={:?} App A={} App B={}",
        peer_a.serial, peer_a.peer_id, peer_b.peer_id
    );

    let echo = hub
        .request_to(&peer_a.peer_id, "echo", "hello-from-rust-pc", TIMEOUT)
        .await?;
    if echo.as_ref() != b"ConnektDemo-echo:hello-from-rust-pc" {
        return Err(format!("Unexpected App A echo: {echo:?}").into());
    }
    println!("[E2E] PASS 2: App A replied to echo");

    let info = hub
        .request_to(&peer_b.peer_id, "device_info", "", TIMEOUT)
        .await?;
    let info: serde_json::Value = serde_json::from_slice(&info)?;
    if info["package_name"] != APP_B || info["label"] != "appB" {
        return Err(format!("Unexpected App B device_info: {info}").into());
    }
    println!("[E2E] PASS 3: App B device_info = {info}");

    let relay = serde_json::json!({
        "target": peer_b.peer_id,
        "text": "cross-app-hello"
    });
    let reply = hub
        .request_to(&peer_a.peer_id, "relay_test", relay.to_string(), TIMEOUT)
        .await?;
    if reply.as_ref() != b"appB-echo:cross-app-hello" {
        return Err(format!("Unexpected relay reply: {reply:?}").into());
    }
    println!("[E2E] PASS 4: App A -> Hub -> App B request and reply");

    let source = peer_a.peer_id.clone();
    let (log_tx, mut log_rx) = mpsc::channel(1);
    hub.on_message("log", move |msg| {
        if msg.src == source && msg.payload.as_ref() == b"ConnektDemo:realtime-log-payload" {
            let _ = log_tx.try_send(());
        }
    })
    .await;
    let reply = hub
        .request_to(
            &peer_a.peer_id,
            "trigger_log",
            "realtime-log-payload",
            TIMEOUT,
        )
        .await?;
    if reply.as_ref() != b"ok" {
        return Err(format!("Unexpected trigger_log reply: {reply:?}").into());
    }
    tokio::time::timeout(TIMEOUT, log_rx.recv())
        .await
        .map_err(|_| "Timed out waiting for App A's log message")?
        .ok_or("log channel closed")?;
    println!("[E2E] PASS 5: received the expected log from App A");

    // The Hub may also have other devices. Exclude sessions waiting for reconnection.
    let (connected, _) = hub.peer_connection_counts().await;
    let queued = hub.broadcast("notice", "broadcast-to-all").await?;
    if queued != connected || queued < 2 {
        return Err(format!("Broadcast queued for {queued} of {connected} connected apps").into());
    }
    println!("[E2E] PASS 6: broadcast queued for all {queued} connected apps");
    println!("[E2E] ALL REAL EMULATOR END-TO-END CHECKS PASSED!");
    Ok(())
}
