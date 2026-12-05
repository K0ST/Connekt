use connekt_core::{AdbConfig, ConnektHub, HubConfig};
use bytes::Bytes;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Real end-to-end verification against a live Android emulator/device running both
/// `dev.mobra.connekt.demo.appa` and `dev.mobra.connekt.demo.appb` over the real ADB server (`127.0.0.1:5037`).
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("[E2E] Starting Rust ConnektHub with real AdbTransport (127.0.0.1:5037)...");
    let hub = ConnektHub::builder()
        .with_config(HubConfig::default())
        .with_adb(AdbConfig::default())
        .start()
        .await?;

    let (log_tx, mut log_rx) = mpsc::channel::<String>(16);
    hub.on_message("log", move |msg| {
        let text = String::from_utf8_lossy(&msg.payload).to_string();
        println!("[E2E] PC received DATA on 'log' from {}: {}", msg.src, text);
        let _ = log_tx.try_send(format!("{}|{}", msg.src, text));
    })
    .await;

    // 1. Wait up to 30s for BOTH demo apps (`dev.mobra.connekt.demo.appa` and `dev.mobra.connekt.demo.appb`) to connect.
    println!("[E2E] Waiting for both dev.mobra.connekt.demo.appa and dev.mobra.connekt.demo.appb to come online...");
    let deadline = Instant::now() + Duration::from_secs(30);
    let (peer_a, peer_b) = loop {
        let peers = hub.list_peers().await;
        let a = peers
            .iter()
            .find(|p| p.package_name == "dev.mobra.connekt.demo.appa")
            .cloned();
        let b = peers
            .iter()
            .find(|p| p.package_name == "dev.mobra.connekt.demo.appb")
            .cloned();
        if let (Some(a), Some(b)) = (a, b) {
            break (a, b);
        }
        if Instant::now() > deadline {
            return Err(format!(
                "Timed out waiting for both demo apps. Currently online: {:?}",
                peers
                    .iter()
                    .map(|p| (&p.peer_id, &p.package_name, &p.serial))
                    .collect::<Vec<_>>()
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    };

    println!(
        "[E2E] PASS 1: Both apps online on SAME device!\n  App A: peer_id={} serial={:?} model={} os={} transport={}\n  App B: peer_id={} serial={:?} model={} os={} transport={}",
        peer_a.peer_id,
        peer_a.serial,
        peer_a.model,
        peer_a.os_version,
        peer_a.active_transport.as_str(),
        peer_b.peer_id,
        peer_b.serial,
        peer_b.model,
        peer_b.os_version,
        peer_b.active_transport.as_str()
    );
    assert!(peer_a.serial.is_some(), "App A should have USB serial");
    assert_eq!(peer_a.serial, peer_b.serial, "Both apps must share same emulator serial");

    // 2. Test PC -> App A request/response (`echo`).
    let resp_a = hub
        .request(
            &peer_a.peer_id,
            "echo",
            Bytes::from_static(b"hello-from-rust-pc"),
            Duration::from_secs(5),
        )
        .await?;
    let resp_a_str = String::from_utf8(resp_a.to_vec())?;
    assert_eq!(resp_a_str, "appA-echo:hello-from-rust-pc");
    println!("[E2E] PASS 2: PC -> App A request/response = '{resp_a_str}'");

    // 3. Test PC -> App B request/response (`device_info`).
    let info_b = hub
        .request(&peer_b.peer_id, "device_info", Bytes::new(), Duration::from_secs(5))
        .await?;
    let info_b_str = String::from_utf8(info_b.to_vec())?;
    let info_json: serde_json::Value = serde_json::from_str(&info_b_str)?;
    assert_eq!(info_json["package_name"], "dev.mobra.connekt.demo.appb");
    assert_eq!(info_json["label"], "appB");
    println!("[E2E] PASS 3: PC -> App B device_info = {info_b_str}");

    // 4. Test App A -> PC Hub -> App B peer-to-peer request/response!
    let relay_payload = serde_json::json!({
        "target": peer_b.peer_id,
        "text": "cross-app-hello"
    })
    .to_string();
    let relay_resp = hub
        .request(
            &peer_a.peer_id,
            "relay_test",
            Bytes::from(relay_payload),
            Duration::from_secs(5),
        )
        .await?;
    let relay_str = String::from_utf8(relay_resp.to_vec())?;
    assert_eq!(relay_str, "appB-echo:cross-app-hello");
    println!("[E2E] PASS 4: App A -> PC Hub -> App B peer-to-peer RPC = '{relay_str}'");

    // 5. Test App A -> PC unidirectional DATA push on channel `log`.
    let trig_resp = hub
        .request(
            &peer_a.peer_id,
            "trigger_log",
            Bytes::from_static(b"realtime-log-payload"),
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(trig_resp.as_ref(), b"ok");
    let got_log = tokio::time::timeout(Duration::from_secs(5), log_rx.recv())
        .await?
        .ok_or("log channel closed")?;
    assert_eq!(
        got_log,
        format!("{}|appA:realtime-log-payload", peer_a.peer_id)
    );
    println!("[E2E] PASS 5: App A -> PC unidirectional DATA push verified = '{got_log}'");

    // 6. Test PC broadcast DATA to `*`.
    let delivered = hub
        .send("*", "notice", Bytes::from_static(b"broadcast-to-all"))
        .await?;
    assert_eq!(delivered, 2);
    println!("[E2E] PASS 6: PC broadcast DATA delivered to {delivered} peers");

    hub.shutdown();
    // Give shutdown cleanup a brief moment to remove reverse rules cleanly.
    tokio::time::sleep(Duration::from_millis(300)).await;
    println!("[E2E] ALL REAL EMULATOR END-TO-END CHECKS PASSED!");
    Ok(())
}
