pub mod api;
pub mod cli;
pub mod security;
pub mod ws_control;
pub mod ws_device;

pub use cli::run_cli;

use axum::extract::DefaultBodyLimit;
use axum::http::{header, HeaderValue, Method};
use axum::middleware;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::Router;
use connekt_hub::{
    ConnektHub, ErrorCode, InboundStream, DEFAULT_USBMUX_PORT_END, DEFAULT_USBMUX_PORT_START,
};
use security::{generate_auth_token, ControlSecurityPolicy};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, RwLock};
use tokio_util::sync::CancellationToken;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

const CLIENT_SDK_JS: &str = include_str!("../assets/connekt-client.js");

/// Default maximum total queued outbound bytes per Control API WebSocket client (16 MiB).
pub const DEFAULT_CONTROL_WS_MAX_QUEUED_BYTES: usize = 16 * 1024 * 1024;
/// Default timeout waiting to enqueue/flush outbound Control API WebSocket frames before
/// disconnecting a stalled client and reclaiming its buffered memory.
pub const DEFAULT_CONTROL_WS_SEND_TIMEOUT: Duration = Duration::from_secs(5);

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
    /// Maximum total queued outbound bytes per Control API WebSocket client before backpressure/eviction.
    pub control_ws_max_queued_bytes: usize,
    /// Maximum wait to enqueue/write on a stalled Control API WebSocket client before disconnecting it.
    pub control_ws_send_timeout: Duration,
    /// Allow non-loopback clients to access Control routes (`/`, `/api/v1/*`, `/api/v1/control`).
    /// When `true`, Bearer token authentication is mandatory for non-loopback clients (and a CSPRNG
    /// token is auto-generated if `auth_token` is `None`).
    pub lan_control: bool,
    /// Optional Bearer token protecting Control routes.
    pub auth_token: Option<String>,
    /// When `auth_token` is `Some`, whether loopback clients must also present the token.
    /// Defaults to `true` (explicit `--auth-token`); set to `false` when auto-generating a token
    /// purely for `--lan-control` so local loopback clients remain zero-friction.
    pub require_auth_on_loopback: bool,
    /// Additional allowed HTTP/WebSocket `Origin` values beyond loopback (`localhost`/`127.0.0.1`/`[::1]`).
    pub allowed_origins: Vec<String>,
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
            control_ws_max_queued_bytes: DEFAULT_CONTROL_WS_MAX_QUEUED_BYTES,
            control_ws_send_timeout: DEFAULT_CONTROL_WS_SEND_TIMEOUT,
            lan_control: false,
            auth_token: None,
            require_auth_on_loopback: true,
            allowed_origins: Vec::new(),
        }
    }
}

/// One receiver per channel. New registrations cannot displace a live owner.
#[derive(Default)]
struct StreamHandlers(HashMap<String, (u64, mpsc::Sender<InboundStream>)>);

impl StreamHandlers {
    fn register(&mut self, ch: String, id: u64, tx: mpsc::Sender<InboundStream>) -> bool {
        if self
            .0
            .get(&ch)
            .is_some_and(|(owner, current)| *owner != id && !current.is_closed())
        {
            return false;
        }
        self.0.insert(ch, (id, tx));
        true
    }

    fn remove_handler(&mut self, ch: &str, id: u64) {
        if self.0.get(ch).is_some_and(|(owner, _)| *owner == id) {
            self.0.remove(ch);
        }
    }

    fn receiver(&self, ch: &str) -> Option<mpsc::Sender<InboundStream>> {
        self.0.get(ch).map(|(_, tx)| tx.clone())
    }
}

/// Shared state passed to Axum HTTP and WebSocket handlers.
pub struct DaemonState {
    pub hub: ConnektHub,
    pub config: ControlServerConfig,
    pub security: ControlSecurityPolicy,
    pub control_client_count: AtomicUsize,
    pub next_control_client_id: AtomicU64,
    requests: ws_control::ControlRequests,
    /// Control API clients that registered `on_stream` handlers keyed by channel name.
    control_stream_handlers: RwLock<StreamHandlers>,
    /// Bridge forwarding wireless approval pairing requests to loopback Control WS clients.
    pub(crate) pairing_approvals: ws_control::PairingApprovalBridge,
}

impl DaemonState {
    /// Creates shared daemon state and installs fallback request/stream handlers on `hub` so
    /// Android-initiated `REQ` and `STREAM_OPEN` frames can be handled by Control API WS clients.
    pub async fn new(hub: ConnektHub, mut config: ControlServerConfig) -> Arc<Self> {
        if config
            .auth_token
            .as_deref()
            .is_some_and(|t| t.trim().is_empty())
        {
            config.auth_token = None;
        }
        if config.lan_control && config.auth_token.is_none() {
            config.auth_token = Some(
                generate_auth_token()
                    .expect("OS CSPRNG failed while generating --lan-control bearer token"),
            );
            config.require_auth_on_loopback = false;
        }
        let security = ControlSecurityPolicy::from_raw_origins(&config.allowed_origins);

        let state = Arc::new(Self {
            hub: hub.clone(),
            config,
            security,
            control_client_count: AtomicUsize::new(0),
            next_control_client_id: AtomicU64::new(1),
            requests: ws_control::ControlRequests::default(),
            control_stream_handlers: RwLock::new(StreamHandlers::default()),
            pairing_approvals: ws_control::PairingApprovalBridge::default(),
        });

        let weak_state = Arc::downgrade(&state);
        hub.set_fallback_request_handler(move |req| {
            let weak_state = weak_state.clone();
            async move {
                let Some(state) = weak_state.upgrade() else {
                    return Err((ErrorCode::InternalError, "daemon shut down".to_string()));
                };
                state
                    .requests
                    .dispatch(req, state.config.control_request_timeout)
                    .await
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
                    map.receiver(stream.channel())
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

#[derive(serde::Deserialize)]
struct AppScope {
    #[serde(default)]
    app_id: Option<String>,
}

async fn check_app_scope(
    axum::extract::State(state): axum::extract::State<Arc<DaemonState>>,
    axum::extract::Query(scope): axum::extract::Query<AppScope>,
    req: axum::extract::Request,
    next: middleware::Next,
) -> axum::response::Response {
    // A health probe can discover the scope. All data endpoints require an exact match.
    if (req.uri().path() != "/api/v1/health" || scope.app_id.is_some())
        && scope.app_id.as_deref().unwrap_or_default().trim() != state.hub.app_id()
    {
        return (
            axum::http::StatusCode::CONFLICT,
            [("x-connekt-error", "APP_ID_MISMATCH")],
            axum::Json(serde_json::json!({
                "err_code": "APP_ID_MISMATCH",
                "err_msg": "The app ID does not match this Hub"
            })),
        )
            .into_response();
    }
    next.run(req).await
}

/// Builds the complete Axum [`Router`] with REST API, WebSocket Control API, and browser Client SDK.
///
/// Security boundary:
/// - **Control routes** (`/api/v1/health`, `/api/v1/peers`, `/api/v1/send`, `/api/v1/request`,
///   `/api/v1/control`, plus any `extra_control` routes) are protected by loopback-by-default IP enforcement (`--lan-control` opt-in),
///   strict `Origin`/CORS allowlisting (loopback + `--allow-origin`), and Bearer token auth.
/// - **Device-facing routes** (`/ws`, `/sdk/connekt-client.js`, plus any `extra_device` routes) remain
///   accessible on the LAN without a Control token so mobile/browser peers connect seamlessly.
pub fn build_router_with_routes(
    state: Arc<DaemonState>,
    extra_control: Option<Router<Arc<DaemonState>>>,
    extra_device: Option<Router<Arc<DaemonState>>>,
) -> Router {
    let cors_policy = state.security.clone();
    let lan_control = state.config.lan_control;
    let control_cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin: &HeaderValue, req| {
            origin.to_str().is_ok_and(|s| {
                cors_policy.is_origin_allowed_for_headers(s, lan_control, &req.headers)
            })
        }))
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::OPTIONS])
        .expose_headers([header::HeaderName::from_static("x-connekt-error")])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);

    let mut control_router = Router::new()
        .route("/api/v1/health", get(api::health))
        .route("/api/v1/android-usb", get(api::android_usb_devices).post(api::connect_android_usb))
        .route("/api/v1/pairings", get(api::list_pairings))
        .route("/api/v1/pairings/{peer_id}", axum::routing::delete(api::forget_pairing))
        .route("/api/v1/pairing/codes", post(api::create_pairing_code))
        .route(
            "/api/v1/pairing/codes/{id}",
            axum::routing::delete(api::cancel_pairing_code),
        )
        .route(
            "/api/v1/pairing/requests/{id}/approve",
            post(api::approve_pairing_request),
        )
        .route(
            "/api/v1/pairing/requests/{id}/reject",
            post(api::reject_pairing_request),
        )
        .route("/api/v1/peers", get(api::list_peers))
        .route("/api/v1/send", post(api::send_message))
        .route("/api/v1/request", post(api::send_request))
        .route("/api/v1/control", get(ws_control::ws_handler))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            check_app_scope,
        ));

    if let Some(extra) = extra_control {
        control_router = control_router.merge(extra);
    }

    // Middleware execution order (outer -> inner):
    // 1. IP + Origin gate (rejects non-loopback unless --lan-control, and rejects disallowed Origins)
    // 2. Strict CorsLayer (handles allowed OPTIONS preflights and attaches ACAO/Vary headers)
    // 3. Bearer token auth gate (runs after CORS preflight so browser preflights succeed)
    let control_router = control_router
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security::control_auth_middleware,
        ))
        .layer(control_cors)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security::control_ip_and_origin_middleware,
        ));

    let device_cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::OPTIONS])
        .allow_headers(Any);

    let mut device_router = Router::new()
        .route("/sdk/connekt-client.js", get(serve_client_sdk_js))
        .route("/ws", get(ws_device::device_ws_handler));

    if let Some(extra) = extra_device {
        device_router = device_router.merge(extra);
    }

    let device_router = device_router.layer(device_cors);

    control_router
        .merge(device_router)
        .layer(DefaultBodyLimit::max(MAX_DAEMON_MESSAGE_BYTES))
        .with_state(state)
}

/// Builds the core SDK runtime [`Router`] without external companion UI routes.
pub fn build_router(state: Arc<DaemonState>) -> Router {
    build_router_with_routes(state, None, None)
}

async fn serve_client_sdk_js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        CLIENT_SDK_JS,
    )
}

/// Binds a TCP listener and serves the Control API, optionally with extra Control and Device routes.
pub async fn serve_with_routes(
    listener: TcpListener,
    state: Arc<DaemonState>,
    extra_control: Option<Router<Arc<DaemonState>>>,
    extra_device: Option<Router<Arc<DaemonState>>>,
    shutdown: CancellationToken,
) -> std::io::Result<SocketAddr> {
    let local_addr = listener.local_addr()?;
    let app = build_router_with_routes(state, extra_control, extra_device);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown.cancelled().await;
    })
    .await?;
    Ok(local_addr)
}

/// Binds a TCP listener on `addr` and serves the Control API until `shutdown` is cancelled.
pub async fn serve(
    listener: TcpListener,
    state: Arc<DaemonState>,
    shutdown: CancellationToken,
) -> std::io::Result<SocketAddr> {
    serve_with_routes(listener, state, None, None, shutdown).await
}
