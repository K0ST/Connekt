use connekt_core::transport::{
    default_hub_name, spawn_udp_discovery_broadcaster, DEFAULT_LAN_DISCOVERY_PORT,
};
use connekt_core::{AdbConfig, ConnektHub, HubConfig};
use connekt_daemon::{serve, ControlServerConfig, DaemonState};
use clap::Parser;
use std::io::Write;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "connekt-daemon",
    version,
    about = "Cross-language Sidecar daemon & Web Debugger for connekt"
)]
struct Cli {
    /// HTTP / WebSocket Control API & LAN device `/ws` listen address.
    #[arg(long, env = "CONNEKT_LISTEN", default_value = "0.0.0.0:9527")]
    listen: String,

    /// Disable the default ADB reverse transport.
    #[arg(long, default_value_t = false)]
    no_adb: bool,

    /// Disable the LAN WebSocket (`/ws`) device transport.
    #[arg(long, default_value_t = false)]
    no_lan_ws: bool,

    /// Disable UDP broadcast discovery beacons for LAN clients.
    #[arg(long, default_value_t = false)]
    no_udp_discovery: bool,

    /// UDP port used for LAN discovery broadcasts.
    #[arg(long, env = "CONNEKT_DISCOVERY_PORT", default_value_t = DEFAULT_LAN_DISCOVERY_PORT)]
    discovery_port: u16,

    /// Local ADB server TCP address (defaults to 127.0.0.1:${ANDROID_ADB_SERVER_PORT:-5037}).
    #[arg(long, env = "CONNEKT_ADB_SERVER")]
    adb_server: Option<String>,

    /// Device loopback TCP port bound via `adb reverse`.
    #[arg(long, env = "CONNEKT_ADB_REVERSE_PORT", default_value_t = 19527)]
    adb_reverse_port: u16,

    /// Timeout in milliseconds when waiting for a Control API client to reply to an Android REQ.
    #[arg(long, default_value_t = 10_000)]
    control_request_timeout_ms: u64,

    /// Tracing log filter (e.g. info, debug, connekt_core=debug).
    #[arg(long, env = "RUST_LOG", default_value = "info")]
    log_level: String,

    /// Emit a single structured JSON readiness line to stdout (logs go to stderr) for Sidecar integration.
    #[arg(long, default_value_t = false)]
    ready_json: bool,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(cli.log_level.clone()));
    if cli.ready_json {
        // Keep stdout clean for machine-readable JSON readiness output.
        tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_env_filter(env_filter)
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .init();
    }

    let mut builder = ConnektHub::builder().with_config(HubConfig::default());
    if !cli.no_adb {
        let mut adb_cfg = AdbConfig {
            device_reverse_port: cli.adb_reverse_port,
            ..AdbConfig::default()
        };
        if let Some(addr) = cli.adb_server {
            adb_cfg.adb_server_addr = addr;
        }
        builder = builder.with_adb(adb_cfg);
    }

    let hub = builder.start().await?;
    let lan_enabled = !cli.no_lan_ws;

    let server_cfg = ControlServerConfig {
        listen_addr: cli.listen.clone(),
        adb_enabled: !cli.no_adb,
        adb_reverse_port: cli.adb_reverse_port,
        lan_ws_enabled: lan_enabled,
        control_request_timeout: Duration::from_millis(cli.control_request_timeout_ms),
    };

    let state = DaemonState::new(hub.clone(), server_cfg).await;
    let listener = TcpListener::bind(&cli.listen).await?;
    let bound_addr = listener.local_addr()?;

    if lan_enabled {
        hub.set_lan_ws_endpoint(bound_addr.port(), "/ws").await;
    }
    let lan_urls = hub.lan_ws_urls().await;

    let local_host = if bound_addr.ip().is_unspecified() {
        "127.0.0.1".to_string()
    } else {
        bound_addr.ip().to_string()
    };
    let local_base = format!("{local_host}:{}", bound_addr.port());

    let shutdown = CancellationToken::new();
    if lan_enabled && !cli.no_udp_discovery {
        spawn_udp_discovery_broadcaster(
            bound_addr.port(),
            default_hub_name(),
            cli.discovery_port,
            Duration::from_secs(2),
            shutdown.clone(),
        );
    }

    if cli.ready_json {
        let ready = serde_json::json!({
            "event": "ready",
            "version": env!("CARGO_PKG_VERSION"),
            "addr": bound_addr.to_string(),
            "http_url": format!("http://{local_base}"),
            "api_url": format!("http://{local_base}/api/v1"),
            "control_ws_url": format!("ws://{local_base}/api/v1/control"),
            "device_ws_url": format!("ws://{local_base}/ws"),
            "lan_urls": lan_urls,
            "adb_enabled": !cli.no_adb,
            "lan_ws_enabled": lan_enabled,
        });
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "{ready}")?;
        stdout.flush()?;
    }

    info!(
        control_api = %format!("http://{local_base}/api/v1"),
        web_ui = %format!("http://{local_base}/"),
        lan_ws = %format!("ws://{local_base}/ws"),
        lan_urls = ?lan_urls,
        adb_enabled = !cli.no_adb,
        lan_ws_enabled = lan_enabled,
        adb_reverse_port = cli.adb_reverse_port,
        "connekt-daemon started"
    );

    let sig_shutdown = shutdown.clone();
    let sig_hub = hub.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        info!("shutdown signal received; stopping connekt-daemon");
        sig_hub.shutdown();
        sig_shutdown.cancel();
    });

    serve(listener, state, shutdown).await?;
    Ok(())
}
