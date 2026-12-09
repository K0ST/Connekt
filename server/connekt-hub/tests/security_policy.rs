use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use axum::middleware::{self, Next};
use axum::response::Response;
use bytes::Bytes;
use connekt_hub::protocol::{Frame, FrameType, HelloAckHeader, HelloHeader, TransportKind};
use connekt_hub::ConnektHub;
use connekt_runtime::{build_router, serve, ControlServerConfig, DaemonState};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::{Error as WsError, Message as WsMsg};
use tokio_util::sync::CancellationToken;

struct PolicyServer {
    addr: SocketAddr,
    state: Arc<DaemonState>,
    shutdown: CancellationToken,
}

impl PolicyServer {
    /// Starts a real `serve()` instance using actual OS TCP `ConnectInfo<SocketAddr>`.
    async fn start_real(config: ControlServerConfig) -> Self {
        let hub = ConnektHub::builder().start().await.expect("start hub");
        let state = DaemonState::new(hub, config).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().unwrap();
        let shutdown = CancellationToken::new();
        let srv_state = state.clone();
        let srv_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let _ = serve(listener, srv_state, srv_shutdown).await;
        });
        Self {
            addr,
            state,
            shutdown,
        }
    }

    /// Starts `build_router(state)` behind a test-only outer middleware that injects a deterministic
    /// `ConnectInfo<SocketAddr>` so non-loopback IPv4, IPv4-mapped IPv6, and IPv6 loopback clients
    /// are exercised over real HTTP/1.1 & WebSocket connections without needing remote interfaces.
    async fn start_with_simulated_ip(config: ControlServerConfig, peer_addr: SocketAddr) -> Self {
        let hub = ConnektHub::builder().start().await.expect("start hub");
        Self::start_simulated_with_hub(config, peer_addr, hub).await
    }

    async fn start_simulated_with_hub(
        config: ControlServerConfig,
        peer_addr: SocketAddr,
        hub: ConnektHub,
    ) -> Self {
        let state = DaemonState::new(hub, config).await;
        let app = build_router(state.clone()).layer(middleware::from_fn(
            move |mut req: Request<Body>, next: Next| async move {
                req.extensions_mut().insert(ConnectInfo(peer_addr));
                let resp: Response = next.run(req).await;
                resp
            },
        ));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().unwrap();
        let shutdown = CancellationToken::new();
        let srv_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    srv_shutdown.cancelled().await;
                })
                .await;
        });
        Self {
            addr,
            state,
            shutdown,
        }
    }

    fn http_url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    fn ws_url(&self, path: &str) -> String {
        format!("ws://{}{}", self.addr, path)
    }
}

impl Drop for PolicyServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
        self.state.hub.shutdown();
    }
}

async fn connect_ws_with_headers(
    url: &str,
    headers: &[(&str, &str)],
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    WsError,
> {
    let mut req = url.into_client_request().expect("build ws request");
    for (k, v) in headers {
        req.headers_mut().insert(
            HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }
    let (stream, _) = tokio_tungstenite::connect_async(req).await?;
    Ok(stream)
}

fn assert_ws_http_status(err: WsError, expected: u16) {
    match err {
        WsError::Http(resp) => assert_eq!(
            resp.status().as_u16(),
            expected,
            "unexpected WS handshake HTTP status: {}",
            resp.status()
        ),
        other => panic!("expected HTTP {expected} rejection on WS upgrade, got {other:?}"),
    }
}

/// S1 (Default Loopback-Only Control Policy):
/// - Real loopback TCP (`127.0.0.1`), IPv6 loopback (`[::1]`), and IPv4-mapped loopback
///   (`::ffff:127.0.0.1`) can access Control HTTP & WS routes with zero token.
/// - Non-loopback IPv4 (`192.168.1.42`) and IPv4-mapped IPv6 (`::ffff:192.168.1.42`) receive
///   `403 Forbidden` on all Control routes (`/api/v1/*`, `/api/v1/control`).
/// - Device-facing routes (`/ws`, `/sdk/connekt-client.js`) remain
///   open on LAN without any Control token.
#[tokio::test]
async fn default_policy_allows_loopback_and_blocks_non_loopback_control_while_keeping_device_routes_open(
) {
    let http = reqwest::Client::new();

    // 1. Real TCP loopback via `serve()` works out of the box with zero token.
    let real_srv = PolicyServer::start_real(ControlServerConfig::default()).await;
    let health = http
        .get(real_srv.http_url("/api/v1/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(health.status(), 200);

    let mut ws = connect_ws_with_headers(&real_srv.ws_url("/api/v1/control"), &[])
        .await
        .expect("loopback control WS must succeed");
    let first = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(first, WsMsg::Text(_)));

    // 2. Canonical IPv6 loopback (`[::1]`) and IPv4-mapped loopback (`::ffff:127.0.0.1`) allowed.
    for loopback_ip in [
        "[::1]:54321".parse::<SocketAddr>().unwrap(),
        "[::ffff:127.0.0.1]:54321".parse::<SocketAddr>().unwrap(),
    ] {
        let srv =
            PolicyServer::start_with_simulated_ip(ControlServerConfig::default(), loopback_ip)
                .await;
        let resp = http.get(srv.http_url("/api/v1/peers")).send().await.unwrap();
        assert_eq!(resp.status(), 200, "loopback IP {loopback_ip} must be allowed");
    }

    // 3. Non-loopback IPv4 & IPv4-mapped IPv6 rejected on Control routes, allowed on Device routes.
    for lan_ip in [
        "192.168.1.42:54321".parse::<SocketAddr>().unwrap(),
        "[::ffff:192.168.1.42]:54321".parse::<SocketAddr>().unwrap(),
    ] {
        let srv =
            PolicyServer::start_with_simulated_ip(ControlServerConfig::default(), lan_ip).await;

        for path in ["/api/v1/health", "/api/v1/peers", "/api/v1/android-usb"] {
            let resp = http.get(srv.http_url(path)).send().await.unwrap();
            assert_eq!(resp.status(), 403, "{lan_ip} GET {path} must be 403");
            let body: Value = resp.json().await.unwrap();
            assert_eq!(body["ok"], false);
            assert_eq!(body["err_code"], "FORBIDDEN");
        }
        let send_resp = http
            .post(srv.http_url("/api/v1/send"))
            .json(&json!({ "dst": "p", "ch": "c", "payload": "hi" }))
            .send()
            .await
            .unwrap();
        assert_eq!(send_resp.status(), 403);

        let ws_err = connect_ws_with_headers(&srv.ws_url("/api/v1/control"), &[])
            .await
            .expect_err("LAN control WS must be rejected by default");
        assert_ws_http_status(ws_err, 403);

        // Device-facing routes remain OPEN on LAN!
        let sdk_resp = http
            .get(srv.http_url("/sdk/connekt-client.js"))
            .header("Origin", "http://192.168.1.10:9527")
            .send()
            .await
            .unwrap();
        assert_eq!(sdk_resp.status(), 200);

        // Device `/ws` accepts LAN phone/browser WebSocket with a LAN Origin and completes HELLO!
        let mut dev_ws = connect_ws_with_headers(
            &srv.ws_url("/ws"),
            &[("Origin", "http://192.168.1.10:9527")],
        )
        .await
        .expect("LAN device /ws must stay open");
        let hello = Frame::with_json_header(
            FrameType::Hello,
            &HelloHeader {
                peer_id: "lan-phone/app".into(),
                device_id: "lan-phone".into(),
                package_name: "app".into(),
                app_name: "App".into(),
                process_name: "app".into(),
                pid: 1,
                platform: "browser".into(),
                model: "Mobile".into(),
                manufacturer: "Web".into(),
                os_version: "1".into(),
                transport: TransportKind::Lan,
                sdk_version: "0.1.0".into(),
                session_id: "lan-sess-1".into(),
                caps: vec![connekt_hub::protocol::CAP_RELIABLE_FAILOVER.into()],
                last_rx_seq: 0,
                stream_rx_seqs: Default::default(),
            },
            Bytes::new(),
        )
        .unwrap();
        dev_ws
            .send(WsMsg::Binary(hello.encode().unwrap()))
            .await
            .unwrap();
        let ack_msg = tokio::time::timeout(Duration::from_secs(2), dev_ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let WsMsg::Binary(ack_bytes) = ack_msg else {
            panic!("expected binary HELLO_ACK");
        };
        let mut slice: &[u8] = &ack_bytes;
        let ack_frame = connekt_hub::protocol::read_frame(&mut slice, 1024 * 1024)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ack_frame.frame_type, FrameType::HelloAck);
        let ack_hdr: HelloAckHeader = ack_frame.parse_header().unwrap();
        assert_eq!(ack_hdr.accepted_peer_id, "lan-phone/app");
    }
}

/// S1 (`--lan-control` with auto-generated CSPRNG token):
/// - Auto-generates a 64-char hex token when `lan_control = true` and `auth_token = None`.
/// - Loopback clients remain zero-friction (no token required).
/// - Non-loopback clients require Bearer token (`401 Unauthorized` + `WWW-Authenticate: Bearer`
///   when missing/wrong; `?token=` accepted ONLY on `/api/v1/control` and `/`, NEVER on REST).
/// - `/api/v1/health` never leaks `auth_token`.
#[tokio::test]
async fn lan_control_auto_generates_token_protects_lan_and_keeps_loopback_frictionless() {
    let http = reqwest::Client::new();

    // 1. Loopback side with `--lan-control` (auto-token) works without token.
    let loopback_srv = PolicyServer::start_real(ControlServerConfig {
        lan_control: true,
        auth_token: None,
        ..ControlServerConfig::default()
    })
    .await;
    let auto_tok = loopback_srv
        .state
        .config
        .auth_token
        .clone()
        .expect("auto-generated token must be present");
    assert_eq!(auto_tok.len(), 64);
    assert!(!loopback_srv.state.config.require_auth_on_loopback);

    let local_health = http
        .get(loopback_srv.http_url("/api/v1/health"))
        .send()
        .await
        .unwrap();
    assert_eq!(local_health.status(), 200);
    let health_text = local_health.text().await.unwrap();
    assert!(
        !health_text.contains(&auto_tok),
        "/api/v1/health must never expose auth_token"
    );

    // 2. Non-loopback LAN client with auto-generated token.
    let lan_srv = PolicyServer::start_with_simulated_ip(
        ControlServerConfig {
            lan_control: true,
            auth_token: None,
            ..ControlServerConfig::default()
        },
        "192.168.50.99:45000".parse().unwrap(),
    )
    .await;
    let tok = lan_srv.state.config.auth_token.clone().unwrap();

    // Missing token -> 401 + WWW-Authenticate: Bearer.
    let unauth = http
        .get(lan_srv.http_url("/api/v1/peers"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);
    assert_eq!(
        unauth
            .headers()
            .get(reqwest::header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok()),
        Some("Bearer")
    );
    let unauth_json: Value = unauth.json().await.unwrap();
    assert_eq!(unauth_json["err_code"], "UNAUTHORIZED");

    // Wrong Bearer token -> 401.
    let wrong = http
        .get(lan_srv.http_url("/api/v1/peers"))
        .header("Authorization", "Bearer wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);

    // Query `?token=` MUST NOT be accepted on REST `/api/v1/peers` -> 401.
    let query_rest = http
        .get(lan_srv.http_url(&format!("/api/v1/peers?token={tok}")))
        .send()
        .await
        .unwrap();
    assert_eq!(query_rest.status(), 401);

    // Valid Bearer (including case-insensitive `bearer`) -> 200 OK.
    for scheme in ["Bearer", "bearer"] {
        let ok = http
            .get(lan_srv.http_url("/api/v1/peers"))
            .header("Authorization", format!("{scheme} {tok}"))
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), 200);
    }

    // Control WS: missing/wrong token -> 401; Bearer header OR `?token=` -> 101 upgrade.
    let ws_no_tok = connect_ws_with_headers(&lan_srv.ws_url("/api/v1/control"), &[])
        .await
        .expect_err("LAN WS without token must fail");
    assert_ws_http_status(ws_no_tok, 401);

    let ws_bad_tok = connect_ws_with_headers(
        &lan_srv.ws_url("/api/v1/control?token=nope"),
        &[],
    )
    .await
    .expect_err("LAN WS with wrong query token must fail");
    assert_ws_http_status(ws_bad_tok, 401);

    let mut ws_bearer = connect_ws_with_headers(
        &lan_srv.ws_url("/api/v1/control"),
        &[("Authorization", &format!("Bearer {tok}"))],
    )
    .await
    .expect("LAN WS with Bearer header must succeed");
    assert!(matches!(ws_bearer.next().await.unwrap().unwrap(), WsMsg::Text(_)));

    let mut ws_query = connect_ws_with_headers(
        &lan_srv.ws_url(&format!("/api/v1/control?token={tok}")),
        &[],
    )
    .await
    .expect("LAN WS with ?token= must succeed");
    assert!(matches!(ws_query.next().await.unwrap().unwrap(), WsMsg::Text(_)));
}

/// S1 (Explicit `--auth-token` enforces auth on loopback too, and keeps LAN blocked unless `--lan-control`):
#[tokio::test]
async fn explicit_auth_token_enforces_auth_on_loopback_and_still_blocks_lan_without_lan_control() {
    let http = reqwest::Client::new();
    let token = "s3cr3t+tok=1";

    // 1. Loopback server with explicit `auth_token` (and `lan_control = false`).
    let srv = PolicyServer::start_real(ControlServerConfig {
        lan_control: false,
        auth_token: Some(token.to_string()),
        ..ControlServerConfig::default()
    })
    .await;

    let unauth = http.get(srv.http_url("/api/v1/health")).send().await.unwrap();
    assert_eq!(unauth.status(), 401);

    let ok = http
        .get(srv.http_url("/api/v1/health"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);

    // Percent-encoded `?token=` on `/api/v1/control` works on loopback.
    let mut ws = connect_ws_with_headers(
        &srv.ws_url("/api/v1/control?token=s3cr3t%2Btok%3D1"),
        &[],
    )
    .await
    .expect("percent-encoded ?token= must authenticate control WS");
    assert!(matches!(ws.next().await.unwrap().unwrap(), WsMsg::Text(_)));

    // Wrong Authorization header MUST NOT be bypassed by a valid `?token=` query param.
    let bad_hdr_ws = connect_ws_with_headers(
        &srv.ws_url("/api/v1/control?token=s3cr3t%2Btok%3D1"),
        &[("Authorization", "Bearer wrong")],
    )
    .await
    .expect_err("wrong Authorization header must not fall back to ?token=");
    assert_ws_http_status(bad_hdr_ws, 401);

    // 2. Non-loopback client EVEN WITH valid token gets 403 when `lan_control == false`.
    let lan_srv = PolicyServer::start_with_simulated_ip(
        ControlServerConfig {
            lan_control: false,
            auth_token: Some(token.to_string()),
            ..ControlServerConfig::default()
        },
        "10.0.0.5:41234".parse().unwrap(),
    )
    .await;
    let lan_resp = http
        .get(lan_srv.http_url("/api/v1/health"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(lan_resp.status(), 403);
}

/// S3 (Strict HTTP CORS & Control WS `Origin` Enforcement):
/// - Allows absent `Origin`, exact loopback origins (`localhost`, `127.0.0.1`, `[::1]`), and
///   explicitly configured `--allow-origin` entries.
/// - Allowed `OPTIONS` preflights succeed BEFORE token auth and return strict ACAO/Methods/Headers/Vary.
/// - Rejects evil/spoofed/`null`/malformed origins with `403 Forbidden` on GET, simple POST CSRF,
///   OPTIONS preflight, and Control WS `/api/v1/control` pre-upgrade (never emitting ACAO).
/// - Device-facing `/ws` and `/sdk/connekt-client.js` remain open to LAN browser origins.
#[tokio::test]
async fn strict_cors_and_origin_enforcement_on_http_and_control_ws() {
    let http = reqwest::Client::new();
    let token = "cors-test-token";
    let srv = PolicyServer::start_real(ControlServerConfig {
        lan_control: false,
        auth_token: Some(token.to_string()),
        allowed_origins: vec!["http://192.168.50.10:9527".to_string()],
        ..ControlServerConfig::default()
    })
    .await;

    // 1. Allowed origins: loopback variants + configured `--allow-origin`.
    for allowed in [
        "http://localhost:5173",
        "https://127.0.0.1:8443",
        "http://[::1]:9527",
        "http://192.168.50.10:9527",
    ] {
        // OPTIONS preflight succeeds WITHOUT Authorization header!
        let preflight = http
            .request(reqwest::Method::OPTIONS, srv.http_url("/api/v1/send"))
            .header("Origin", allowed)
            .header("Access-Control-Request-Method", "POST")
            .header("Access-Control-Request-Headers", "authorization, content-type")
            .send()
            .await
            .unwrap();
        assert_eq!(preflight.status(), 200, "preflight must succeed for {allowed}");
        assert_eq!(
            preflight
                .headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some(allowed)
        );
        let allow_methods = preflight
            .headers()
            .get("access-control-allow-methods")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(allow_methods.contains("POST") && allow_methods.contains("GET"));
        let allow_headers = preflight
            .headers()
            .get("access-control-allow-headers")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        assert!(allow_headers.contains("authorization") && allow_headers.contains("content-type"));

        // Authenticated GET returns ACAO + Vary: Origin.
        let get_resp = http
            .get(srv.http_url("/api/v1/peers"))
            .header("Origin", allowed)
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(get_resp.status(), 200);
        assert_eq!(
            get_resp
                .headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some(allowed)
        );
        let vary_has_origin = get_resp
            .headers()
            .get_all(reqwest::header::VARY)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| v.to_ascii_lowercase().contains("origin"));
        assert!(vary_has_origin, "response must include Vary: Origin");

        // Control WS upgrade succeeds with allowed Origin.
        let mut ws = connect_ws_with_headers(
            &srv.ws_url(&format!("/api/v1/control?token={token}")),
            &[("Origin", allowed)],
        )
        .await
        .unwrap_or_else(|e| panic!("control WS must allow origin {allowed}: {e:?}"));
        assert!(matches!(ws.next().await.unwrap().unwrap(), WsMsg::Text(_)));
    }

    // 2. Disallowed/spoofed origins rejected with 403 across GET, simple POST CSRF, OPTIONS, and WS!
    for evil in [
        "http://evil.com",
        "http://localhost.evil.com",
        "http://127.0.0.1.evil.com",
        "http://evil.localhost",
        "http://localhost@evil.com",
        "null",
        "ftp://localhost",
        "http://localhost:9527/evil",
        "http://192.168.50.10:8080",
    ] {
        let get_resp = http
            .get(srv.http_url("/api/v1/peers"))
            .header("Origin", evil)
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(get_resp.status(), 403, "GET must reject origin {evil}");
        assert!(
            get_resp.headers().get("access-control-allow-origin").is_none(),
            "rejected origin {evil} must never receive ACAO"
        );

        // Simple POST CSRF (text/plain skips browser preflight!) MUST still be blocked with 403!
        let csrf_post = http
            .post(srv.http_url("/api/v1/send"))
            .header("Origin", evil)
            .header("Content-Type", "text/plain")
            .header("Authorization", format!("Bearer {token}"))
            .body(r#"{"dst":"*","ch":"x","payload":"pwn"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(csrf_post.status(), 403, "simple POST CSRF must reject origin {evil}");
        assert!(csrf_post.headers().get("access-control-allow-origin").is_none());

        // OPTIONS preflight rejected with 403 + no ACAO.
        let preflight = http
            .request(reqwest::Method::OPTIONS, srv.http_url("/api/v1/send"))
            .header("Origin", evil)
            .header("Access-Control-Request-Method", "POST")
            .send()
            .await
            .unwrap();
        assert_eq!(preflight.status(), 403, "OPTIONS preflight must reject origin {evil}");
        assert!(preflight.headers().get("access-control-allow-origin").is_none());

        // Control WS rejected with 403 BEFORE upgrading!
        let ws_err = connect_ws_with_headers(
            &srv.ws_url(&format!("/api/v1/control?token={token}")),
            &[("Origin", evil)],
        )
        .await
        .expect_err("control WS must reject disallowed origin");
        assert_ws_http_status(ws_err, 403);
    }

    // 3. Device `/ws` and `/sdk/connekt-client.js` STILL accept arbitrary LAN browser origins.
    let dev_ws = connect_ws_with_headers(
        &srv.ws_url("/ws"),
        &[("Origin", "http://192.168.50.187:9527")],
    )
    .await;
    assert!(dev_ws.is_ok(), "device /ws must accept LAN browser origin");
}

/// Round 3 E2 (`--lan-control` same-`Host` Origin support):
/// - When `lan_control = true`, an `http`/`https` `Origin` whose canonical `(host, effective_port)`
///   exactly matches the request's single `Host` header is allowed WITHOUT `--allow-origin`, while
///   token auth (`Authorization: Bearer` / WS `?token=`) remains strictly mandatory.
/// - Mismatched host/port, spoofed prefixes, `Origin: null`, non-HTTP schemes, and scheme/port
///   mismatches remain rejected with `403 Forbidden` and no `ACAO`.
/// - When `lan_control = false`, a non-loopback same-`Host` `Origin` is STILL rejected with `403`.
#[tokio::test]
async fn lan_control_allows_exact_same_host_origin_with_mandatory_token_and_rejects_mismatches() {
    let http = reqwest::Client::new();
    let token = "e2-same-host-token";
    let lan_ip: SocketAddr = "192.168.50.99:45000".parse().unwrap();

    // 1. `lan_control = true` with NO `--allow-origin` entries.
    let lan_srv = PolicyServer::start_with_simulated_ip(
        ControlServerConfig {
            lan_control: true,
            auth_token: Some(token.to_string()),
            allowed_origins: Vec::new(),
            ..ControlServerConfig::default()
        },
        lan_ip,
    )
    .await;

    // 1a. Same-Host Origin without token -> 401 Unauthorized (Origin passed; token still required!).
    let no_tok = http
        .get(lan_srv.http_url("/api/v1/peers"))
        .header("Host", "192.168.50.187:9527")
        .header("Origin", "http://192.168.50.187:9527")
        .send()
        .await
        .unwrap();
    assert_eq!(no_tok.status(), 401);

    // 1b. Same-Host Origin + Bearer token -> 200 OK + exact ACAO + Vary: Origin.
    for (host_hdr, origin_hdr) in [
        ("192.168.50.187:9527", "http://192.168.50.187:9527"),
        ("192.168.50.187", "http://192.168.50.187:80"),
        ("192.168.50.187:80", "http://192.168.50.187"),
        ("[fd00::1]:9527", "http://[fd00::1]:9527"),
        ("my-mac.local:9527", "https://MY-MAC.LOCAL:9527"),
    ] {
        let ok = http
            .get(lan_srv.http_url("/api/v1/peers"))
            .header("Host", host_hdr)
            .header("Origin", origin_hdr)
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            ok.status(),
            200,
            "same-Host LAN origin must succeed: Host={host_hdr} Origin={origin_hdr}"
        );
        assert_eq!(
            ok.headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some(origin_hdr)
        );
        let has_vary_origin = ok
            .headers()
            .get_all(reqwest::header::VARY)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| v.to_ascii_lowercase().contains("origin"));
        assert!(has_vary_origin, "response must include Vary: Origin");
    }

    // 1c. OPTIONS preflight for same-Host LAN Origin succeeds before auth.
    let preflight = http
        .request(reqwest::Method::OPTIONS, lan_srv.http_url("/api/v1/send"))
        .header("Host", "192.168.50.187:9527")
        .header("Origin", "http://192.168.50.187:9527")
        .header("Access-Control-Request-Method", "POST")
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), 200);
    assert_eq!(
        preflight
            .headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("http://192.168.50.187:9527")
    );

    // 1d. Control WS with same-Host LAN Origin: 401 without token, 101 with `?token=`.
    let ws_unauth = connect_ws_with_headers(
        &lan_srv.ws_url("/api/v1/control"),
        &[
            ("Host", "192.168.50.187:9527"),
            ("Origin", "http://192.168.50.187:9527"),
        ],
    )
    .await
    .expect_err("LAN control WS without token must fail with 401");
    assert_ws_http_status(ws_unauth, 401);

    let mut ws_ok = connect_ws_with_headers(
        &lan_srv.ws_url(&format!("/api/v1/control?token={token}")),
        &[
            ("Host", "192.168.50.187:9527"),
            ("Origin", "http://192.168.50.187:9527"),
        ],
    )
    .await
    .expect("same-Host LAN control WS with valid token must succeed");
    assert!(matches!(ws_ok.next().await.unwrap().unwrap(), WsMsg::Text(_)));

    // 2. Mismatched or malicious origins MUST STILL be rejected with 403 and zero ACAO!
    for (host_hdr, bad_origin) in [
        ("192.168.50.187:9527", "http://192.168.50.187:9528"),
        ("192.168.50.187:9527", "http://192.168.50.188:9527"),
        ("192.168.50.187:9527", "http://192.168.50.187.evil.com:9527"),
        ("192.168.50.187:9527", "null"),
        ("192.168.50.187:9527", "ws://192.168.50.187:9527"),
        ("192.168.50.187:80", "https://192.168.50.187"),
    ] {
        let resp = http
            .get(lan_srv.http_url("/api/v1/peers"))
            .header("Host", host_hdr)
            .header("Origin", bad_origin)
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            403,
            "mismatched Origin must be 403: Host={host_hdr} Origin={bad_origin}"
        );
        assert!(resp.headers().get("access-control-allow-origin").is_none());

        let ws_err = connect_ws_with_headers(
            &lan_srv.ws_url(&format!("/api/v1/control?token={token}")),
            &[("Host", host_hdr), ("Origin", bad_origin)],
        )
        .await
        .expect_err("mismatched WS Origin must be 403");
        assert_ws_http_status(ws_err, 403);
    }

    // 3. When `lan_control = false`, same-Host non-loopback Origin is STILL 403 Forbidden!
    let loopback_only_srv = PolicyServer::start_real(ControlServerConfig {
        lan_control: false,
        auth_token: Some(token.to_string()),
        allowed_origins: Vec::new(),
        ..ControlServerConfig::default()
    })
    .await;
    let blocked = http
        .get(loopback_only_srv.http_url("/api/v1/peers"))
        .header("Host", "192.168.50.187:9527")
        .header("Origin", "http://192.168.50.187:9527")
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        blocked.status(),
        403,
        "same-Host non-loopback Origin must stay 403 when --lan-control is disabled"
    );
}

#[tokio::test]
async fn paired_hub_keeps_plain_web_and_pairing_management_local() {
    let dir = tempfile::tempdir().unwrap();
    let hub = ConnektHub::builder()
        .with_pairing(connekt_hub::PairingConfig {
            dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .start()
        .await
        .unwrap();
    let config = ControlServerConfig {
        lan_control: true,
        auth_token: Some("control-secret".into()),
        ..Default::default()
    };
    let lan = PolicyServer::start_simulated_with_hub(
        config.clone(),
        "192.168.2.8:9999".parse().unwrap(),
        hub.clone(),
    )
    .await;
    let local =
        PolicyServer::start_simulated_with_hub(config, "127.0.0.1:12345".parse().unwrap(), hub)
            .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (server, allowed) in [(&lan, false), (&local, true)] {
        let peers = client
            .get(server.http_url("/api/v1/pairings"))
            .bearer_auth("control-secret")
            .send()
            .await
            .unwrap();
        let forget = client
            .delete(server.http_url("/api/v1/pairings/missing"))
            .bearer_auth("control-secret")
            .send()
            .await
            .unwrap();
        if allowed {
            assert_eq!(peers.json::<Value>().await.unwrap(), json!({"peers":[]}));
            assert_eq!(
                forget.json::<Value>().await.unwrap(),
                json!({"forgotten":false})
            );
        } else {
            assert_eq!(peers.status(), 403);
            assert_eq!(forget.status(), 403);
        }
        let ws = connect_ws_with_headers(&server.ws_url("/ws"), &[]).await;
        if allowed {
            assert!(ws.is_ok());
        } else {
            assert!(matches!(ws,Err(WsError::Http(resp)) if resp.status()==403));
        }
    }
}

#[tokio::test]
async fn optional_pairing_coexists_with_paired_phones_and_local_management() {
    let dir = tempfile::tempdir().unwrap();
    let hub = ConnektHub::builder()
        .with_pairing(connekt_hub::PairingConfig {
            mode: connekt_hub::PairingMode::Optional,
            dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .start()
        .await
        .unwrap();
    assert!(hub.paired_lan_enabled());
    let lan = PolicyServer::start_simulated_with_hub(
        ControlServerConfig::default(), "192.168.2.8:9999".parse().unwrap(), hub.clone(),
    ).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(client.get(lan.http_url("/api/v1/pairings")).send().await.unwrap().status(), 403);

    let mut first = None;
    for (id, platform, caps, accepted) in [
        ("web:example", "web", json!([]), true),
        ("phone/unpaired", "android", json!([]), true),
        ("phone/forged-cap", "android", json!(["usb_pairing_v1"]), false),
        ("web:second", "web", json!([]), true),
    ] {
        let mut ws = connect_ws_with_headers(&lan.ws_url("/ws"), &[]).await.unwrap();
        let hello = Frame::with_json_header(FrameType::Hello, &json!({
            "peer_id": id, "device_id": id, "package_name": "reader",
            "platform": platform, "transport": "lan", "caps": caps
        }), Bytes::new()).unwrap();
        ws.send(WsMsg::Binary(hello.encode().unwrap())).await.unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(2), ws.next()).await.unwrap();
        if accepted {
            let Some(Ok(WsMsg::Binary(bytes))) = reply else { panic!("expected HELLO_ACK") };
            let ack = Frame::decode_bytes_with_limit(bytes, 1024 * 1024).unwrap();
            assert_eq!(ack.frame_type, FrameType::HelloAck);
            let header: HelloAckHeader = ack.parse_header().unwrap();
            assert_eq!(header.accepted_peer_id, id);
            if first.is_none() { first = Some(ws); }
        } else {
            if let Some(Ok(WsMsg::Binary(bytes))) = reply {
                let ack = Frame::decode_bytes_with_limit(bytes, 1024 * 1024).unwrap();
                let value: Value = ack.parse_header().unwrap();
                assert_eq!(value["connection_error"], "PAIRING_REQUIRED");
            }
        }
    }
    drop(first);
    hub.close().await;
}
