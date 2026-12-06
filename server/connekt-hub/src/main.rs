use clap::Parser;
use connekt_core::transport::{
    app_usb_base_port, default_hub_name, spawn_bonjour_for_app, spawn_udp_discovery_for_app,
    BonjourConfig, DEFAULT_LAN_DISCOVERY_PORT, DEFAULT_USBMUX_PORT_END, DEFAULT_USBMUX_PORT_START,
};
use connekt_core::{AdbConfig, AdbTransport, ConnektHub, UsbmuxConfig, UsbmuxTransport};
use connekt_hub::security::{generate_auth_token, parse_origin};
use connekt_hub::{serve, ControlServerConfig, DaemonState};
use std::io::Write;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "connekt-hub",
    version,
    about = "PC Hub Server & Sidecar for Connekt"
)]
struct Cli {
    /// Optional product id. Only matching devices may join this Hub.
    #[arg(long, env = "CONNEKT_APP_ID", default_value = "")]
    app_id: String,

    /// HTTP / WebSocket address (default 0.0.0.0:9527, or an available port with --app-id).
    #[arg(long, env = "CONNEKT_LISTEN")]
    listen: Option<String>,

    /// Disable the default ADB reverse transport.
    #[arg(long, default_value_t = false)]
    no_adb: bool,

    /// Disable the iOS usbmuxd USB transport.
    #[arg(long, default_value_t = false)]
    no_usbmux: bool,

    /// Start of the iOS loopback TCP port range scanned over usbmuxd.
    #[arg(long, env = "CONNEKT_USBMUX_PORT_START")]
    usbmux_port_start: Option<u16>,

    /// Inclusive end of the iOS loopback TCP port range scanned over usbmuxd.
    #[arg(long, env = "CONNEKT_USBMUX_PORT_END")]
    usbmux_port_end: Option<u16>,

    /// Disable the LAN WebSocket (`/ws`) device transport.
    #[arg(long, default_value_t = false)]
    no_lan_ws: bool,

    /// Disable UDP broadcast discovery beacons for LAN clients.
    #[arg(long, default_value_t = false)]
    no_udp_discovery: bool,

    /// Disable Bonjour/mDNS discovery advertising for iOS LAN clients.
    #[arg(long, default_value_t = false)]
    no_bonjour: bool,

    /// UDP port used for LAN discovery broadcasts.
    #[arg(long, env = "CONNEKT_DISCOVERY_PORT", default_value_t = DEFAULT_LAN_DISCOVERY_PORT)]
    discovery_port: u16,

    /// Local ADB server TCP address (defaults to 127.0.0.1:${ANDROID_ADB_SERVER_PORT:-5037}).
    #[arg(long, env = "CONNEKT_ADB_SERVER")]
    adb_server: Option<String>,

    /// Device loopback TCP port bound via `adb reverse`.
    #[arg(long, env = "CONNEKT_ADB_REVERSE_PORT")]
    adb_reverse_port: Option<u16>,

    /// Timeout in milliseconds when waiting for a Control API client to reply to an Android REQ.
    #[arg(long, default_value_t = 10_000)]
    control_request_timeout_ms: u64,

    /// Tracing log filter (e.g. info, debug, connekt_core=debug).
    #[arg(long, env = "RUST_LOG", default_value = "info")]
    log_level: String,

    /// Emit a single structured JSON readiness line to stdout (logs go to stderr) for Sidecar integration.
    #[arg(long, default_value_t = false)]
    ready_json: bool,

    /// Allow non-loopback LAN clients to access Control routes (`/`, `/api/v1/*`, `/api/v1/control`).
    /// Requires Bearer token auth (auto-generates a CSPRNG token if `--auth-token` is omitted).
    #[arg(long, env = "CONNEKT_LAN_CONTROL", default_value_t = false)]
    lan_control: bool,

    /// Bearer token protecting Control routes (`/`, `/api/v1/*`, `/api/v1/control`).
    /// When explicitly provided, enforced on ALL Control requests including loopback.
    #[arg(long, env = "CONNEKT_AUTH_TOKEN")]
    auth_token: Option<String>,

    /// Additional allowed HTTP/WebSocket Origin(s) for Control routes (repeatable or comma-separated
    /// via `CONNEKT_ALLOW_ORIGIN`, e.g. `http://192.168.1.10:9527`).
    #[arg(
        long = "allow-origin",
        env = "CONNEKT_ALLOW_ORIGIN",
        value_delimiter = ','
    )]
    allow_origin: Vec<String>,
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

    let mut allowed_origins = Vec::new();
    for raw in &cli.allow_origin {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        parse_origin(trimmed)
            .map_err(|err| format!("invalid --allow-origin '{trimmed}': {err}"))?;
        allowed_origins.push(trimmed.to_string());
    }

    let (auth_token, require_auth_on_loopback, auto_generated_token) = match cli.auth_token {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
                return Err("--auth-token must be non-empty and contain no whitespace".into());
            }
            (Some(trimmed.to_string()), true, false)
        }
        None if cli.lan_control => {
            let generated = generate_auth_token()?;
            (Some(generated), false, true)
        }
        None => (None, true, false),
    };

    let app_id = cli.app_id.trim();
    let port_base = app_usb_base_port(app_id);
    let adb_reverse_port = cli
        .adb_reverse_port
        .or(port_base)
        .unwrap_or(connekt_core::transport::adb::DEFAULT_DEVICE_REVERSE_PORT);
    let (start, end) = match (port_base, cli.usbmux_port_start, cli.usbmux_port_end) {
        (Some(base), None, None) => (base + 1, base + 10),
        (Some(_), Some(p), None) | (Some(_), None, Some(p)) => (p, p),
        (_, first, last) => (
            first.unwrap_or(DEFAULT_USBMUX_PORT_START),
            last.unwrap_or(DEFAULT_USBMUX_PORT_END),
        ),
    };
    let (usbmux_port_start, usbmux_port_end) = (start.min(end), start.max(end));

    // Own the listener before starting transports. A failed second launch must
    // leave all existing device bridges in the first process untouched.
    let default_listen = if app_id.is_empty() {
        "0.0.0.0:9527"
    } else {
        "0.0.0.0:0"
    };
    let address = cli.listen.as_deref().unwrap_or(default_listen);
    let listener = TcpListener::bind(address)
        .await
        .map_err(|err| format!("cannot start Hub on {address}: {err}"))?;
    let bound_addr = listener.local_addr()?;
    let mut builder = ConnektHub::builder().with_app_id(app_id);
    if !cli.no_adb {
        let mut adb_cfg = AdbConfig {
            device_reverse_port: adb_reverse_port,
            ..AdbConfig::default()
        };
        if let Some(addr) = cli.adb_server {
            adb_cfg.adb_server_addr = addr;
        }
        builder = builder.with_transport(AdbTransport::with_fixed_port(adb_cfg));
    }

    if !cli.no_usbmux {
        builder = builder.with_transport(UsbmuxTransport::with_fixed_ports(UsbmuxConfig {
            port_range: usbmux_port_start..=usbmux_port_end,
            ..UsbmuxConfig::default()
        }));
    }

    let hub = builder.start().await?;
    let lan_enabled = !cli.no_lan_ws;
    let discoverable = lan_enabled && !bound_addr.ip().to_canonical().is_loopback();
    let bonjour_enabled = discoverable && !cli.no_bonjour;

    let server_cfg = ControlServerConfig {
        listen_addr: bound_addr.to_string(),
        adb_enabled: !cli.no_adb,
        adb_reverse_port,
        usbmux_enabled: !cli.no_usbmux,
        usbmux_port_range: (usbmux_port_start, usbmux_port_end),
        lan_ws_enabled: lan_enabled,
        bonjour_enabled,
        control_request_timeout: Duration::from_millis(cli.control_request_timeout_ms),
        lan_control: cli.lan_control,
        auth_token,
        require_auth_on_loopback,
        allowed_origins,
        ..ControlServerConfig::default()
    };

    let state = DaemonState::new(hub.clone(), server_cfg).await;

    if lan_enabled {
        hub.set_lan_ws_listener(bound_addr, "/ws").await;
    }
    let lan_urls = hub.lan_ws_urls().await;

    let mut local_base = bound_addr;
    if bound_addr.ip().is_unspecified() {
        local_base.set_ip(if bound_addr.is_ipv4() {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            std::net::Ipv6Addr::LOCALHOST.into()
        });
    }

    let shutdown = CancellationToken::new();

    // Register OS shutdown signal handlers (SIGINT + Unix SIGTERM) BEFORE spawning child
    // advertisers or emitting `--ready-json`, so an immediate SIGTERM from a Sidecar parent
    // right after readiness can never race past signal registration.
    #[cfg(unix)]
    let mut sigterm_stream =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;

    let sig_shutdown = shutdown.clone();
    let sig_hub = hub.clone();
    tokio::spawn(async move {
        let sig_name = {
            #[cfg(unix)]
            {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => "SIGINT",
                    _ = sigterm_stream.recv() => "SIGTERM",
                }
            }
            #[cfg(not(unix))]
            {
                let _ = tokio::signal::ctrl_c().await;
                "SIGINT"
            }
        };
        info!(signal = sig_name, "shutdown signal received; stopping connekt-hub");
        sig_hub.shutdown();
        sig_shutdown.cancel();
    });

    if discoverable && !cli.no_udp_discovery {
        spawn_udp_discovery_for_app(
            bound_addr,
            "/ws".into(),
            default_hub_name(),
            cli.discovery_port,
            Duration::from_secs(2),
            shutdown.clone(),
            app_id,
        );
    }
    let bonjour_task = if bonjour_enabled {
        Some(spawn_bonjour_for_app(
            BonjourConfig::new(bound_addr.port(), default_hub_name(), lan_urls.clone()),
            shutdown.clone(),
            app_id,
        ))
    } else {
        None
    };

    if cli.ready_json {
        let mut control_ws_url = format!("ws://{local_base}/api/v1/control");
        if !app_id.is_empty() {
            let query = form_urlencoded::Serializer::new(String::new())
                .append_pair("app_id", app_id)
                .finish();
            control_ws_url.push('?');
            control_ws_url.push_str(&query);
        }
        let mut ready = serde_json::json!({
            "event": "ready",
            "app_id": app_id,
            "adb_reverse_port": adb_reverse_port,
            "usbmux_port_range": [usbmux_port_start, usbmux_port_end],
            "version": env!("CARGO_PKG_VERSION"),
            "web_ui": cfg!(feature = "web-ui"),
            "addr": bound_addr.to_string(),
            "http_url": format!("http://{local_base}"),
            "api_url": format!("http://{local_base}/api/v1"),
            "control_ws_url": control_ws_url,
            "device_ws_url": format!("ws://{local_base}/ws"),
            "lan_urls": lan_urls,
            "adb_enabled": !cli.no_adb,
            "usbmux_enabled": !cli.no_usbmux,
            "lan_ws_enabled": lan_enabled,
            "bonjour_enabled": bonjour_enabled,
            "lan_control": state.config.lan_control,
        });
        if let Some(ref token) = state.config.auth_token {
            ready["auth_token"] = serde_json::Value::String(token.clone());
        }
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "{ready}")?;
        stdout.flush()?;
    }

    if auto_generated_token {
        if let Some(ref token) = state.config.auth_token {
            warn!(
                auth_token = %token,
                "LAN Control API enabled with auto-generated bearer token; pass 'Authorization: Bearer <token>' or '?token=<token>' on / and /api/v1/control"
            );
        }
    }

    info!(
        control_api = %format!("http://{local_base}/api/v1"),
        web_ui = %format!("http://{local_base}/"),
        lan_ws = %format!("ws://{local_base}/ws"),
        lan_urls = ?lan_urls,
        adb_enabled = !cli.no_adb,
        lan_ws_enabled = lan_enabled,
        lan_control = state.config.lan_control,
        auth_enabled = state.config.auth_token.is_some(),
        adb_reverse_port,
        app_id,
        "connekt-hub started"
    );

    let serve_res = serve(listener, state, shutdown.clone()).await;

    // Ensure graceful cleanup completes (reaping Bonjour `dns-sd` / `avahi-publish-service`
    // children and removing `adb reverse` tunnels) before process exit.
    hub.shutdown();
    shutdown.cancel();
    let cleanup_timeout = Duration::from_secs(2);
    tokio::join!(
        hub.shutdown_and_wait(cleanup_timeout),
        async {
            if let Some(task) = bonjour_task {
                let _ = tokio::time::timeout(cleanup_timeout, task).await;
            }
        }
    );

    serve_res?;
    Ok(())
}
