pub mod api;
pub mod ws_control;
pub mod ws_device;

use adbcom_core::{AdbcomHub, ErrorCode};
use axum::extract::DefaultBodyLimit;
use axum::response::Html;
use axum::routing::{get, post};
use axum::Router;
use bytes::Bytes;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, Mutex};
use tokio_util::sync::CancellationToken;
use tower_http::cors::{Any, CorsLayer};

const INDEX_HTML: &str = include_str!("web/index.html");

/// Runtime configuration metadata exposed via `/api/v1/health` and used by Control API handlers.
#[derive(Debug, Clone)]
pub struct ControlServerConfig {
    pub listen_addr: String,
    pub adb_enabled: bool,
    pub adb_reverse_port: u16,
    pub lan_ws_enabled: bool,
    /// Timeout when waiting for an external Control API WebSocket client to reply to an Android `REQ`.
    pub control_request_timeout: Duration,
}

impl Default for ControlServerConfig {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0:9527".to_string(),
            adb_enabled: true,
            adb_reverse_port: 19527,
            lan_ws_enabled: true,
            control_request_timeout: Duration::from_secs(10),
        }
    }
}

/// Shared state passed to Axum HTTP and WebSocket handlers.
pub struct DaemonState {
    pub hub: AdbcomHub,
    pub config: ControlServerConfig,
    pub control_client_count: AtomicUsize,
    /// Pending Android-initiated requests waiting for a Control API client `respond` action.
    /// Keyed by `(src_peer_id, req_id)`.
    pub pending_inbound_reqs:
        Mutex<HashMap<(String, u32), oneshot::Sender<Result<Bytes, (ErrorCode, String)>>>>,
}

impl DaemonState {
    /// Creates shared daemon state and installs a fallback request handler on `hub` so
    /// Android-initiated `REQ` frames can be answered by connected Control API WebSocket clients.
    pub async fn new(hub: AdbcomHub, config: ControlServerConfig) -> Arc<Self> {
        let state = Arc::new(Self {
            hub: hub.clone(),
            config,
            control_client_count: AtomicUsize::new(0),
            pending_inbound_reqs: Mutex::new(HashMap::new()),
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

        state
    }
}

/// Maximum HTTP body and WebSocket message size (32 MiB, accommodates 16 MiB base64-encoded frames).
pub const MAX_DAEMON_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

/// Builds the complete Axum [`Router`] with REST API, WebSocket Control API, and embedded Web UI.
pub fn build_router(state: Arc<DaemonState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    Router::new()
        .route("/", get(serve_web_ui))
        .route("/ws", get(ws_device::device_ws_handler))
        .route("/api/v1/health", get(api::health))
        .route("/api/v1/peers", get(api::list_peers))
        .route("/api/v1/send", post(api::send_message))
        .route("/api/v1/request", post(api::send_request))
        .route("/api/v1/control", get(ws_control::ws_handler))
        .layer(DefaultBodyLimit::max(MAX_DAEMON_MESSAGE_BYTES))
        .layer(cors)
        .with_state(state)
}

async fn serve_web_ui() -> Html<&'static str> {
    Html(INDEX_HTML)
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
