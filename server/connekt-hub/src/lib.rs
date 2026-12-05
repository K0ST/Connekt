pub mod api;
pub mod ws_control;
pub mod ws_device;

use connekt_core::{
    ConnektHub, ErrorCode, InboundStream, DEFAULT_USBMUX_PORT_END, DEFAULT_USBMUX_PORT_START,
};
use axum::extract::DefaultBodyLimit;
use axum::http::header;
#[cfg(feature = "web-ui")]
use axum::response::Html;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use bytes::Bytes;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use tower_http::cors::{Any, CorsLayer};

const PEER_SDK_JS: &str = include_str!("../assets/connekt-peer.js");
#[cfg(feature = "web-ui")]
const INDEX_HTML: &str = include_str!("../../../examples/web-demo/index.html");
#[cfg(feature = "web-ui")]
const MOBILE_HTML: &str = include_str!("../../../examples/web-demo/mobile.html");
#[cfg(feature = "web-ui")]
const DEMO_RENDERERS_JS: &str = include_str!("../../../examples/web-demo/demo-renderers.js");

/// Runtime configuration metadata exposed via `/api/v1/health` and used by Control API handlers.
#[derive(Debug, Clone)]
pub struct ControlServerConfig {
    pub listen_addr: String,
    pub adb_enabled: bool,
    pub adb_reverse_port: u16,
    pub usbmux_enabled: bool,
    pub usbmux_port_range: (u16, u16),
    pub lan_ws_enabled: bool,
    pub bonjour_enabled: bool,
    /// Timeout when waiting for an external Control API WebSocket client to reply to an Android `REQ`.
    pub control_request_timeout: Duration,
}

impl Default for ControlServerConfig {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0:9527".to_string(),
            adb_enabled: true,
            adb_reverse_port: 19527,
            usbmux_enabled: true,
            usbmux_port_range: (DEFAULT_USBMUX_PORT_START, DEFAULT_USBMUX_PORT_END),
            lan_ws_enabled: true,
            bonjour_enabled: true,
            control_request_timeout: Duration::from_secs(10),
        }
    }
}

/// Shared state passed to Axum HTTP and WebSocket handlers.
pub struct DaemonState {
    pub hub: ConnektHub,
    pub config: ControlServerConfig,
    pub control_client_count: AtomicUsize,
    pub next_control_client_id: AtomicU64,
    /// Pending Android-initiated requests waiting for a Control API client `respond` action.
    /// Keyed by `(src_peer_id, req_id)`.
    pub pending_inbound_reqs:
        Mutex<HashMap<(String, u32), oneshot::Sender<Result<Bytes, (ErrorCode, String)>>>>,
    /// Control API clients that registered `on_stream` handlers keyed by channel name.
    pub control_stream_handlers: RwLock<HashMap<String, (u64, mpsc::Sender<InboundStream>)>>,
}

impl DaemonState {
    /// Creates shared daemon state and installs fallback request/stream handlers on `hub` so
    /// Android-initiated `REQ` and `STREAM_OPEN` frames can be handled by Control API WS clients.
    pub async fn new(hub: ConnektHub, config: ControlServerConfig) -> Arc<Self> {
        let state = Arc::new(Self {
            hub: hub.clone(),
            config,
            control_client_count: AtomicUsize::new(0),
            next_control_client_id: AtomicU64::new(1),
            pending_inbound_reqs: Mutex::new(HashMap::new()),
            control_stream_handlers: RwLock::new(HashMap::new()),
        });

        let weak_state = Arc::downgrade(&state);
        hub.set_fallback_request_handler(move |req| {
            let weak_state = weak_state.clone();
            async move {
                let Some(state) = weak_state.upgrade() else {
                    return Err((ErrorCode::InternalError, "daemon shut down".to_string()));
                };
                if state.control_client_count.load(Ordering::Relaxed) == 0 {
                    return Err((
                        ErrorCode::NoHandler,
                        format!(
                            "no handler registered for channel '{}' and no control clients connected",
                            req.channel
                        ),
                    ));
                }

                let key = (req.src.clone(), req.req_id);
                let (tx, rx) = oneshot::channel();
                state.pending_inbound_reqs.lock().await.insert(key.clone(), tx);

                let timeout = state.config.control_request_timeout;
                match tokio::time::timeout(timeout, rx).await {
                    Ok(Ok(result)) => result,
                    Ok(Err(_)) => Err((
                        ErrorCode::InternalError,
                        "control responder dropped without replying".to_string(),
                    )),
                    Err(_) => {
                        state.pending_inbound_reqs.lock().await.remove(&key);
                        Err((
                            ErrorCode::Timeout,
                            format!("control client did not respond within {timeout:?}"),
                        ))
                    }
                }
            }
        })
        .await;

        let weak_stream_state = Arc::downgrade(&state);
        hub.set_fallback_stream_handler(move |stream| {
            let weak_stream_state = weak_stream_state.clone();
            async move {
                let Some(state) = weak_stream_state.upgrade() else {
                    stream
                        .terminate_with_code(ErrorCode::InternalError, "daemon shut down")
                        .await;
                    return;
                };
                let target = {
                    let map = state.control_stream_handlers.read().await;
                    map.get(stream.channel()).map(|(_, tx)| tx.clone())
                };
                let Some(tx) = target else {
                    let ch = stream.channel().to_string();
                    stream
                        .terminate_with_code(
                            ErrorCode::NoHandler,
                            format!("no stream handler registered for channel '{ch}'"),
                        )
                        .await;
                    return;
                };
                if let Err(mpsc::error::SendError(returned)) = tx.send(stream).await {
                    returned
                        .terminate_with_code(
                            ErrorCode::NoHandler,
                            "control stream handler disconnected",
                        )
                        .await;
                }
            }
        })
        .await;

        state
    }
}

/// Maximum HTTP body and WebSocket message size (32 MiB, accommodates 16 MiB base64-encoded frames).
pub const MAX_DAEMON_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

/// Builds the complete Axum [`Router`] with REST API, WebSocket Control API, browser Peer SDK,
/// and (when the `web-ui` Cargo feature is enabled) the embedded Web Debugger and Demo Companion.
pub fn build_router(state: Arc<DaemonState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let router = Router::new()
        .route("/sdk/connekt-peer.js", get(serve_peer_sdk_js))
        .route("/ws", get(ws_device::device_ws_handler))
        .route("/api/v1/health", get(api::health))
        .route("/api/v1/peers", get(api::list_peers))
        .route("/api/v1/send", post(api::send_message))
        .route("/api/v1/request", post(api::send_request))
        .route("/api/v1/control", get(ws_control::ws_handler));

    #[cfg(feature = "web-ui")]
    let router = router
        .route("/", get(serve_web_ui))
        .route("/m", get(serve_mobile_h5))
        .route("/demo/renderers.js", get(serve_demo_renderers_js));

    router
        .layer(DefaultBodyLimit::max(MAX_DAEMON_MESSAGE_BYTES))
        .layer(cors)
        .with_state(state)
}

#[cfg(feature = "web-ui")]
async fn serve_web_ui() -> Html<&'static str> {
    Html(INDEX_HTML)
}

#[cfg(feature = "web-ui")]
async fn serve_mobile_h5() -> Html<&'static str> {
    Html(MOBILE_HTML)
}

async fn serve_peer_sdk_js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        PEER_SDK_JS,
    )
}

#[cfg(feature = "web-ui")]
async fn serve_demo_renderers_js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        DEMO_RENDERERS_JS,
    )
}

/// Binds a TCP listener on `addr` and serves the Control API until `shutdown` is cancelled.
pub async fn serve(
    listener: TcpListener,
    state: Arc<DaemonState>,
    shutdown: CancellationToken,
) -> std::io::Result<SocketAddr> {
    let local_addr = listener.local_addr()?;
    let app = build_router(state);
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.cancelled().await;
        })
        .await?;
    Ok(local_addr)
}
