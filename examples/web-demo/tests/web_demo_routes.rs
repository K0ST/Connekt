use connekt_hub::{ConnektHub, PairingConfig, PairingMode};
use connekt_runtime::{
    build_router_with_routes, ControlServerConfig, DaemonState,
};
use connekt_web_demo::{demo_control_routes, demo_device_routes};
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

struct DemoTestServer {
    addr: SocketAddr,
    shutdown: CancellationToken,
    hub: ConnektHub,
}

impl DemoTestServer {
    async fn start(cfg: ControlServerConfig) -> Self {
        let hub = ConnektHub::builder()
            .with_pairing(PairingConfig::default())
            .with_pairing_discovery(None, false)
            .start()
            .await
            .unwrap();
        let state = DaemonState::new(hub.clone(), cfg).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shutdown = CancellationToken::new();
        let shut = shutdown.clone();
        let app = build_router_with_routes(
            state,
            Some(demo_control_routes()),
            Some(demo_device_routes()),
        );
        tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                shut.cancelled().await;
            })
            .await;
        });
        Self {
            addr,
            shutdown,
            hub,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }
}

impl Drop for DemoTestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
        self.hub.shutdown();
    }
}

#[tokio::test]
async fn web_demo_serves_debugger_and_companion_and_honors_control_auth() {
    let http = reqwest::Client::new();
    let open = DemoTestServer::start(ControlServerConfig::default()).await;

    let root = http.get(open.url("/")).send().await.unwrap();
    assert_eq!(root.status(), 200);
    assert!(root.text().await.unwrap().contains("Connekt Debugger"));

    let mobile = http.get(open.url("/m")).send().await.unwrap();
    assert_eq!(mobile.status(), 200);
    let mobile_body = mobile.text().await.unwrap();
    assert!(mobile_body.contains("/sdk/connekt-client.js"));
    assert!(mobile_body.contains("/demo/renderers.js"));
    assert!(mobile_body.contains("/demo/file-drop.js"));

    let renderers = http.get(open.url("/demo/renderers.js")).send().await.unwrap();
    assert_eq!(renderers.status(), 200);
    let r_body = renderers.text().await.unwrap();
    assert!(r_body.contains("drawEmberArena") && r_body.contains("drawNeonPong"));

    let file_drop = http.get(open.url("/demo/file-drop.js")).send().await.unwrap();
    assert_eq!(file_drop.status(), 200);
    assert!(file_drop.text().await.unwrap().contains("class FileDropStore"));

    let sdk = http.get(open.url("/sdk/connekt-client.js")).send().await.unwrap();
    assert_eq!(sdk.status(), 200);

    // Extra control routes inherit bearer token protection, while companion routes remain open.
    let token = "demo-auth-secret";
    let protected = DemoTestServer::start(ControlServerConfig {
        auth_token: Some(token.to_string()),
        require_auth_on_loopback: true,
        ..ControlServerConfig::default()
    })
    .await;
    assert_eq!(
        http.get(protected.url("/")).send().await.unwrap().status(),
        401
    );
    assert_eq!(
        http.get(protected.url(&format!("/?token={token}")))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        http.get(protected.url("/m")).send().await.unwrap().status(),
        200
    );
    assert_eq!(protected.hub.pairing_mode(), PairingMode::Required);
}
