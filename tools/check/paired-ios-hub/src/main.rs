// Local host for tools/check/paired-ios.py. Only the usbmuxd socket is simulated.
use connekt_hub::{ConnektHub, PairingConfig, UsbmuxConfig, UsbmuxTransport};
use std::{env, path::Path, time::Duration};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [app, workspace, port, discovery] = args.as_slice() else {
        return Err("expected app id, scratch directory, USB port and discovery mode".into());
    };
    let dir = Path::new(workspace);
    let port = port.parse()?;
    let usb = UsbmuxTransport::with_fixed_ports(UsbmuxConfig {
        socket_addr: Some(dir.join("mux.sock").to_string_lossy().into_owned()),
        port_range: port..=port,
        probe_interval: Duration::from_millis(100),
        ..UsbmuxConfig::default()
    });
    let hub = ConnektHub::builder()
        .with_app_id(app)
        .with_pairing(PairingConfig {
            dir: Some(dir.join("hub")),
            ..Default::default()
        })
        .with_pairing_discovery(None, discovery == "bonjour")
        .with_transport(usb)
        .start()
        .await?;
    hub.channel("proof")
        .on_request(|request| async move { Ok(request.payload) })
        .await;
    println!(
        "{}",
        hub.paired_lan_port().ok_or("missing paired listener")?
    );
    tokio::signal::ctrl_c().await?;
    hub.close().await;
    Ok(())
}
