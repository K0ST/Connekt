use async_trait::async_trait;
use connekt_core::{
    AdbConfig, AdbTransport, ConnektHub, InboundConnection, LanWsConfig, Transport, TransportKind,
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const TIMEOUT: Duration = Duration::from_secs(5);

/// Stop only this Hub's ADB bridges, leaving the system ADB server and other tools running.
struct TestAdb(CancellationToken);

#[async_trait]
impl Transport for TestAdb {
    fn name(&self) -> &str {
        "adb"
    }

    async fn run(
        self: Box<Self>,
        inbound_tx: mpsc::Sender<InboundConnection>,
        shutdown: CancellationToken,
    ) -> connekt_core::Result<()> {
        let adb = AdbTransport::new(AdbConfig {
            auto_start_server: false,
            ..AdbConfig::default()
        });
        let stop = shutdown.child_token();
        let run = Box::new(adb).run(inbound_tx, stop.clone());
        tokio::pin!(run);
        tokio::select! {
            result = &mut run => result,
            _ = self.0.cancelled() => {
                stop.cancel();
                run.await // Let the transport remove its own reverse mappings.
            }
        }
    }
}

/// Run App A with USB and LAN enabled. Set ANDROID_SERIAL to select a device.
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stop_adb = CancellationToken::new();
    let hub = ConnektHub::builder()
        .with_transport(TestAdb(stop_adb.clone()))
        .with_lan_ws(LanWsConfig {
            // The Hub advertises its bound address through USB and LAN discovery.
            listen_addr: "0.0.0.0:0".into(),
            ..LanWsConfig::default()
        })
        .start()
        .await?;
    let result = verify(&hub, stop_adb).await;
    hub.shutdown_and_wait(TIMEOUT).await;
    result
}

async fn verify(
    hub: &ConnektHub,
    stop_adb: CancellationToken,
) -> Result<(), Box<dyn std::error::Error>> {
    let target = std::env::var("ANDROID_SERIAL")
        .ok()
        .filter(|s| !s.is_empty());
    println!(
        "[MULTILINK-E2E] Waiting for App A over ADB and LAN. LAN URLs: {:?}",
        hub.lan_ws_urls().await
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let merged = loop {
        let peers = hub.list_peers().await;
        if let Some(p) = peers.iter().find(|p| {
            p.package_name == "dev.mobra.connekt.demo.appa"
                && p.serial.as_deref().is_some_and(|s| !s.is_empty())
                && (target.is_none() || p.serial == target)
                && p.active_transport == TransportKind::Adb
                && p.transports.contains(&TransportKind::Adb)
                && p.transports.contains(&TransportKind::Lan)
        }) {
            break p.clone();
        }
        if Instant::now() > deadline {
            return Err(format!(
                "Timed out waiting for dual-link App A on {target:?}. Peers: {:?}",
                peers
                    .iter()
                    .map(|p| (
                        &p.package_name,
                        &p.transports,
                        &p.active_transport,
                        &p.serial
                    ))
                    .collect::<Vec<_>>()
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    println!(
        "[MULTILINK-E2E] PASS 1: peer={} serial={:?} transports={:?} active=adb",
        merged.peer_id, merged.serial, merged.transports
    );

    let reply = hub
        .request_to(&merged.peer_id, "echo", "via-adb-primary", TIMEOUT)
        .await?;
    if reply.as_ref() != b"ConnektDemo-echo:via-adb-primary" {
        return Err(format!("Unexpected ADB echo: {reply:?}").into());
    }
    println!("[MULTILINK-E2E] PASS 2: echo over primary ADB");

    println!("[MULTILINK-E2E] Stopping this Hub's ADB transport...");
    stop_adb.cancel();

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let current = hub.get_peer(&merged.peer_id).await;
        if let Some(p) = &current {
            if p.active_transport == TransportKind::Lan
                && p.transports.contains(&TransportKind::Lan)
                && !p.transports.contains(&TransportKind::Adb)
            {
                if p.serial != merged.serial {
                    return Err(format!("USB serial changed after failover: {:?}", p.serial).into());
                }
                break;
            }
        }
        if Instant::now() > deadline {
            return Err(format!("Timed out waiting for LAN failover. Peer: {current:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    println!("[MULTILINK-E2E] PASS 3: same peer and serial, active=lan, ADB disconnected");

    let reply = hub
        .request_to(&merged.peer_id, "echo", "via-lan-failover", TIMEOUT)
        .await?;
    if reply.as_ref() != b"ConnektDemo-echo:via-lan-failover" {
        return Err(format!("Unexpected LAN echo: {reply:?}").into());
    }
    println!("[MULTILINK-E2E] PASS 4: echo over LAN after ADB stopped");
    println!("[MULTILINK-E2E] ALL MULTI-LINK FAILOVER CHECKS PASSED!");
    Ok(())
}
