use connekt_core::{AdbConfig, ConnektHub, HubConfig, LanWsConfig, TransportKind};
use bytes::Bytes;
use std::process::Command;
use std::time::{Duration, Instant};

/// Real Android 15 emulator end-to-end test verifying:
/// 1. Same Android App connects over BOTH ADB (`127.0.0.1:19527`) AND LAN WebSocket (`ws://10.0.2.2:19529/ws`).
/// 2. Hub merges both links into ONE peer with `transports = ["adb", "lan"]` and `active_transport = "adb"`.
/// 3. Traffic succeeds over ADB, then ADB reverse is torn down mid-session (simulating USB unplug).
/// 4. Peer seamlessly fails over to `active_transport = "lan"` while retaining its USB serial,
///    and subsequent RPC traffic succeeds over LAN WebSocket!
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let lan_port: u16 = 19529;
    println!("[MULTILINK-E2E] Starting Rust ConnektHub with ADB + LAN WebSocket (:{lan_port})...");

    let hub = ConnektHub::builder()
        .with_config(HubConfig::default())
        .with_adb(AdbConfig {
            auto_start_server: false,
            ..AdbConfig::default()
        })
        .with_lan_ws(LanWsConfig {
            listen_addr: format!("0.0.0.0:{lan_port}"),
            enable_udp_discovery: false,
            ..LanWsConfig::default()
        })
        .start()
        .await?;

    // Wait for `dev.mobra.connekt.demo.appa` to have BOTH `adb` and `lan` active transports merged.
    println!("[MULTILINK-E2E] Waiting for dev.mobra.connekt.demo.appa to connect over BOTH ADB and LAN...");
    let deadline = Instant::now() + Duration::from_secs(30);
    let merged_peer = loop {
        let peers = hub.list_peers().await;
        if let Some(p) = peers.iter().find(|p| {
            p.package_name == "dev.mobra.connekt.demo.appa"
                && p.transports.contains(&TransportKind::Adb)
                && p.transports.contains(&TransportKind::Lan)
        }) {
            break p.clone();
        }
        if Instant::now() > deadline {
            return Err(format!(
                "Timed out waiting for dual-link merge. Online peers: {:?}",
                peers
                    .iter()
                    .map(|p| (&p.peer_id, &p.transports, &p.active_transport, &p.serial))
                    .collect::<Vec<_>>()
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };

    assert_eq!(merged_peer.active_transport, TransportKind::Adb);
    assert!(merged_peer.serial.is_some());
    let serial = merged_peer.serial.clone().unwrap();
    println!(
        "[MULTILINK-E2E] PASS 1: Same app merged cleanly!\n  peer_id={} serial={} transports={:?} active={}",
        merged_peer.peer_id,
        serial,
        merged_peer.transports,
        merged_peer.active_transport.as_str()
    );

    // Verify RPC over active ADB link.
    let resp_adb = hub
        .request(
            &merged_peer.peer_id,
            "echo",
            Bytes::from_static(b"via-adb-primary"),
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(resp_adb.as_ref(), b"appA-echo:via-adb-primary");
    println!(
        "[MULTILINK-E2E] PASS 2: RPC over primary ADB succeeded = '{}'",
        String::from_utf8_lossy(&resp_adb)
    );

    // Simulate complete ADB transport loss by stopping the local ADB server while LAN WS stays up.
    println!("[MULTILINK-E2E] Stopping ADB server (`adb kill-server`) to simulate USB/ADB outage...");
    let _ = Command::new("adb").args(["kill-server"]).output();

    // Wait for failover to `active_transport == Lan` while peer stays online and retains `serial`.
    let failover_deadline = Instant::now() + Duration::from_secs(20);
    let lan_peer = loop {
        if let Some(p) = hub.get_peer(&merged_peer.peer_id).await {
            if p.active_transport == TransportKind::Lan {
                break p;
            }
        }
        if Instant::now() > failover_deadline {
            return Err(format!(
                "Timed out waiting for LAN failover. Current peer state: {:?}",
                hub.get_peer(&merged_peer.peer_id).await
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    assert_eq!(lan_peer.serial.as_deref(), Some(serial.as_str()));
    println!(
        "[MULTILINK-E2E] PASS 3: Seamless failover to LAN WebSocket! transports={:?} active={} remembered_serial={:?}",
        lan_peer.transports,
        lan_peer.active_transport.as_str(),
        lan_peer.serial
    );

    // Verify RPC now succeeds over LAN WebSocket after ADB dropped!
    let resp_lan = hub
        .request(
            &merged_peer.peer_id,
            "echo",
            Bytes::from_static(b"via-lan-failover"),
            Duration::from_secs(5),
        )
        .await?;
    assert_eq!(resp_lan.as_ref(), b"appA-echo:via-lan-failover");
    println!(
        "[MULTILINK-E2E] PASS 4: RPC over LAN WebSocket after failover succeeded = '{}'",
        String::from_utf8_lossy(&resp_lan)
    );

    hub.shutdown();
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Restore local ADB server cleanly.
    let _ = Command::new("adb").args(["start-server"]).output();
    println!("[MULTILINK-E2E] ALL MULTI-LINK FAILOVER CHECKS PASSED!");
    Ok(())
}
