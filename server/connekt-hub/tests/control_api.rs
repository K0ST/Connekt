use connekt_core::protocol::{
    read_frame, write_frame, Frame, FrameType, HelloAckHeader, HelloHeader, RouteHeader,
    DEFAULT_MAX_PAYLOAD_LEN, PEER_PC,
};
use connekt_core::transport::into_tcp_frame_connection;
use connekt_core::{ConnektHub, ConnectionMeta, TransportKind};
use connekt_hub::{serve, ControlServerConfig, DaemonState};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_util::sync::CancellationToken;

struct TestDaemon {
    addr: SocketAddr,
    hub: ConnektHub,
    shutdown: CancellationToken,
}

impl TestDaemon {
    async fn start() -> Self {
        let hub = ConnektHub::builder().start().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let cfg = ControlServerConfig {
            listen_addr: addr.to_string(),
            adb_enabled: false,
            adb_reverse_port: 19527,
            usbmux_enabled: false,
            lan_ws_enabled: true,
            bonjour_enabled: false,
            control_request_timeout: Duration::from_secs(2),
            ..ControlServerConfig::default()
        };
        let state = DaemonState::new(hub.clone(), cfg).await;
        let shutdown = CancellationToken::new();
        let srv_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let _ = serve(listener, state, srv_shutdown).await;
        });

        Self {
            addr,
            hub,
            shutdown,
        }
    }

    fn http_url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    fn ws_url(&self) -> String {
        format!("ws://{}/api/v1/control", self.addr)
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        self.hub.shutdown();
        self.shutdown.cancel();
    }
}

async fn connect_mock_peer(hub: &ConnektHub, peer_id: &str, pkg: &str) -> TcpStream {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (client_res, server_res) = tokio::join!(TcpStream::connect(addr), listener.accept());
    let mut client = client_res.unwrap();
    let (server, remote) = server_res.unwrap();

    hub.accept_connection(into_tcp_frame_connection(
        server,
        ConnectionMeta {
            transport: TransportKind::Adb,
            serial: Some("EMU-1".into()),
            remote_addr: Some(remote.to_string()),
        },
        CancellationToken::new(),
    ))
    .await
    .unwrap();

    let hello = HelloHeader {
        peer_id: peer_id.into(),
        device_id: "dev-1".into(),
        package_name: pkg.into(),
        app_name: pkg.into(),
        process_name: pkg.into(),
        pid: 100,
        platform: "android".into(),
        model: "Pixel 9".into(),
        manufacturer: "Google".into(),
        os_version: "15".into(),
        transport: TransportKind::Adb,
        sdk_version: "0.1.0".into(),
        session_id: String::new(),
        caps: Vec::new(),
        last_rx_seq: 0,
    };
    write_frame(
        &mut client,
        &Frame::with_json_header(FrameType::Hello, &hello, Bytes::new()).unwrap(),
    )
    .await
    .unwrap();

    let ack = read_frame(&mut client, DEFAULT_MAX_PAYLOAD_LEN)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ack.frame_type, FrameType::HelloAck);
    let parsed: HelloAckHeader = ack.parse_header().unwrap();
    assert_eq!(parsed.accepted_peer_id, peer_id);

    client
}

async fn recv_non_peer_list(stream: &mut TcpStream) -> Frame {
    recv_non_peer_list_timeout(stream, Duration::from_secs(5)).await
}

async fn recv_non_peer_list_timeout(stream: &mut TcpStream, timeout: Duration) -> Frame {
    loop {
        let f = tokio::time::timeout(timeout, read_frame(stream, DEFAULT_MAX_PAYLOAD_LEN))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if f.frame_type != FrameType::PeerList {
            return f;
        }
    }
}

#[tokio::test]
async fn http_rest_health_peers_send_request_and_binary_base64() {
    let daemon = TestDaemon::start().await;
    let http = reqwest::Client::new();

    // 1. Embedded Web UI is served on `/` when `web-ui` feature is enabled (404 in headless builds).
    let root_resp = http.get(daemon.http_url("/")).send().await.unwrap();
    #[cfg(feature = "web-ui")]
    {
        assert_eq!(root_resp.status(), 200);
        let html = root_resp.text().await.unwrap();
        assert!(html.contains("Connekt Debugger"));
    }
    #[cfg(not(feature = "web-ui"))]
    {
        assert_eq!(root_resp.status(), 404);
    }

    // 2. Health endpoint reports status and 0 online peers initially.
    let health: Value = http
        .get(daemon.http_url("/api/v1/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["status"], "ok");
    assert_eq!(health["online_peers"], 0);

    // Connect a mock Android peer.
    let mut peer = connect_mock_peer(&daemon.hub, "p1/com.demo.a", "com.demo.a").await;

    // 3. Peers endpoint lists the connected peer.
    let peers_resp: Value = http
        .get(daemon.http_url("/api/v1/peers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(peers_resp["peers"].as_array().unwrap().len(), 1);
    assert_eq!(peers_resp["peers"][0]["peer_id"], "p1/com.demo.a");

    // 4. POST /api/v1/send with UTF-8 payload.
    let send_res: Value = http
        .post(daemon.http_url("/api/v1/send"))
        .json(&json!({
            "dst": "p1/com.demo.a",
            "ch": "cmd",
            "payload": "hello-http"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(send_res["ok"], true);
    assert_eq!(send_res["delivered_count"], 1);
    let f = recv_non_peer_list(&mut peer).await;
    assert_eq!(f.payload, Bytes::from_static(b"hello-http"));

    // 5. POST /api/v1/request with non-UTF-8 binary payload encoded as base64.
    let raw_bin: &[u8] = &[0x00, 0xFF, 0xFE, 0x10, 0x20];
    let http_clone = http.clone();
    let req_url = daemon.http_url("/api/v1/request");
    let rpc_task = tokio::spawn(async move {
        http_clone
            .post(req_url)
            .json(&json!({
                "dst": "p1/com.demo.a",
                "ch": "bin",
                "payload_encoding": "base64",
                "payload": BASE64.encode(raw_bin),
                "timeout_ms": 3000
            }))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    });

    let in_req = recv_non_peer_list(&mut peer).await;
    assert_eq!(in_req.frame_type, FrameType::Req);
    assert_eq!(in_req.payload.as_ref(), raw_bin);

    // Reply with raw non-UTF-8 binary bytes -> HTTP API must auto-encode as base64.
    let reply_bin: &[u8] = &[0x80, 0x81, 0x82];
    let resp_frame = Frame::with_json_header(
        FrameType::Resp,
        &RouteHeader {
            src: "p1/com.demo.a".into(),
            dst: PEER_PC.into(),
            dsts: Vec::new(),
            ch: "bin".into(),
            meta: Default::default(),
            err_code: None,
            err_msg: None,
        },
        Bytes::copy_from_slice(reply_bin),
    )
    .unwrap()
    .with_req_id(in_req.req_id);
    write_frame(&mut peer, &resp_frame).await.unwrap();

    let rpc_json = rpc_task.await.unwrap();
    assert_eq!(rpc_json["ok"], true);
    assert_eq!(rpc_json["payload_encoding"], "base64");
    assert_eq!(rpc_json["payload"], BASE64.encode(reply_bin));

    // Check that 4 MiB binary payloads transfer cleanly through `/api/v1/request` (verifies 32 MiB limit).
    let large_bin = vec![0xABu8; 4 * 1024 * 1024];
    let http_large = http.clone();
    let req_url_large = daemon.http_url("/api/v1/request");
    let large_b64 = BASE64.encode(&large_bin);
    let large_task = tokio::spawn(async move {
        let resp = http_large
            .post(req_url_large)
            .json(&json!({
                "dst": "p1/com.demo.a",
                "ch": "bench_sink",
                "payload_encoding": "base64",
                "payload": large_b64,
                "timeout_ms": 10000
            }))
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        assert_eq!(status, reqwest::StatusCode::OK, "unexpected status {status}: {text}");
        serde_json::from_str::<Value>(&text).unwrap()
    });
    let got_large = recv_non_peer_list_timeout(&mut peer, Duration::from_secs(10)).await;
    assert_eq!(got_large.payload.len(), 4 * 1024 * 1024);
    write_frame(
        &mut peer,
        &Frame::with_json_header(
            FrameType::Resp,
            &RouteHeader {
                src: "p1/com.demo.a".into(),
                dst: PEER_PC.into(),
                dsts: Vec::new(),
                ch: "bench_sink".into(),
                meta: Default::default(),
            err_code: None,
                err_msg: None,
            },
            Bytes::from_static(b"4MiB-ok"),
        )
        .unwrap()
        .with_req_id(got_large.req_id),
    )
    .await
    .unwrap();
    let large_res = large_task.await.unwrap();
    assert_eq!(large_res["ok"], true);
    assert_eq!(large_res["payload"], "4MiB-ok");

    // 6. Invalid base64 returns 400 with INVALID_REQUEST; offline peer returns 404 PEER_OFFLINE.
    let bad_b64 = http
        .post(daemon.http_url("/api/v1/send"))
        .json(&json!({
            "dst": "p1/com.demo.a",
            "ch": "bin",
            "payload_encoding": "base64",
            "payload": "!!!not-valid-base64!!!"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_b64.status(), reqwest::StatusCode::BAD_REQUEST);

    let offline = http
        .post(daemon.http_url("/api/v1/send"))
        .json(&json!({
            "dst": "ghost/app",
            "ch": "cmd",
            "payload": "hi"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(offline.status(), reqwest::StatusCode::NOT_FOUND);
    let offline_json: Value = offline.json().await.unwrap();
    assert_eq!(offline_json["err_code"], "PEER_OFFLINE");

    // 7. Android REQ to PC with NO control clients connected gets NO_HANDLER immediately.
    let orphan_req = Frame::with_json_header(
        FrameType::Req,
        &RouteHeader {
            src: "p1/com.demo.a".into(),
            dst: PEER_PC.into(),
            dsts: Vec::new(),
            ch: "unhandled".into(),
            meta: Default::default(),
            err_code: None,
            err_msg: None,
        },
        Bytes::new(),
    )
    .unwrap()
    .with_req_id(77);
    write_frame(&mut peer, &orphan_req).await.unwrap();
    let orphan_resp = recv_non_peer_list(&mut peer).await;
    assert!(orphan_resp.is_error());
    assert_eq!(
        orphan_resp.parse_header::<RouteHeader>().unwrap().err_code,
        Some(connekt_core::ErrorCode::NoHandler)
    );
}

#[tokio::test]
async fn ws_control_subscription_filtering_bidirectional_rpc_and_errors() {
    let daemon = TestDaemon::start().await;

    // Connect external Control API WebSocket client.
    let (ws_stream, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .unwrap();
    let (mut ws_tx, mut ws_rx) = ws_stream.split();

    // 1. Initial `peer_list` snapshot arrives immediately.
    let first = ws_rx.next().await.unwrap().unwrap();
    let first_json: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
    assert_eq!(first_json["event"], "peer_list");
    assert_eq!(first_json["peers"].as_array().unwrap().len(), 0);

    // 2. Subscribe only to channel `network` and `mock`.
    ws_tx
        .send(WsMsg::Text(
            json!({
                "action": "subscribe",
                "channels": ["network", "mock"]
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    // Connect a mock Android peer -> WS receives `peer_online`.
    let mut peer = connect_mock_peer(&daemon.hub, "p2/com.shop", "com.shop").await;
    let online_msg = tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let online_json: Value = serde_json::from_str(online_msg.to_text().unwrap()).unwrap();
    assert_eq!(online_json["event"], "peer_online");
    assert_eq!(online_json["peer"]["peer_id"], "p2/com.shop");

    // 3. Peer sends DATA on `ignored_ch` (filtered out) then on `network` (delivered!).
    write_frame(
        &mut peer,
        &Frame::with_json_header(
            FrameType::Data,
            &RouteHeader {
                src: "p2/com.shop".into(),
                dst: PEER_PC.into(),
                dsts: Vec::new(),
                ch: "ignored_ch".into(),
                meta: Default::default(),
            err_code: None,
                err_msg: None,
            },
            Bytes::from_static(b"skip-me"),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    write_frame(
        &mut peer,
        &Frame::with_json_header(
            FrameType::Data,
            &RouteHeader {
                src: "p2/com.shop".into(),
                dst: PEER_PC.into(),
                dsts: Vec::new(),
                ch: "network".into(),
                meta: Default::default(),
            err_code: None,
                err_msg: None,
            },
            Bytes::from_static(b"GET /users 200"),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    let ev_msg = tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ev_json: Value = serde_json::from_str(ev_msg.to_text().unwrap()).unwrap();
    assert_eq!(ev_json["event"], "message");
    assert_eq!(ev_json["ch"], "network");
    assert_eq!(ev_json["payload"], "GET /users 200");

    // 4. Control client initiates `request` over WS -> Android replies -> WS gets `request_result`.
    ws_tx
        .send(WsMsg::Text(
            json!({
                "action": "request",
                "call_id": "call-42",
                "dst": "p2/com.shop",
                "ch": "layout",
                "payload": "dump",
                "timeout_ms": 3000
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    let peer_req = recv_non_peer_list(&mut peer).await;
    assert_eq!(peer_req.frame_type, FrameType::Req);
    write_frame(
        &mut peer,
        &Frame::with_json_header(
            FrameType::Resp,
            &RouteHeader {
                src: "p2/com.shop".into(),
                dst: PEER_PC.into(),
                dsts: Vec::new(),
                ch: "layout".into(),
                meta: Default::default(),
            err_code: None,
                err_msg: None,
            },
            Bytes::from_static(b"<root/>"),
        )
        .unwrap()
        .with_req_id(peer_req.req_id),
    )
    .await
    .unwrap();

    let res_msg = tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let res_json: Value = serde_json::from_str(res_msg.to_text().unwrap()).unwrap();
    assert_eq!(res_json["event"], "request_result");
    assert_eq!(res_json["call_id"], "call-42");
    assert_eq!(res_json["ok"], true);
    assert_eq!(res_json["payload"], "<root/>");

    // 5. Android initiates REQ to PC -> Control WS client receives `request` and answers via `respond`!
    write_frame(
        &mut peer,
        &Frame::with_json_header(
            FrameType::Req,
            &RouteHeader {
                src: "p2/com.shop".into(),
                dst: PEER_PC.into(),
                dsts: Vec::new(),
                ch: "mock".into(),
                meta: Default::default(),
            err_code: None,
                err_msg: None,
            },
            Bytes::from_static(b"/api/config"),
        )
        .unwrap()
        .with_req_id(88),
    )
    .await
    .unwrap();

    let in_req_msg = tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let in_req_json: Value = serde_json::from_str(in_req_msg.to_text().unwrap()).unwrap();
    assert_eq!(in_req_json["event"], "request");
    assert_eq!(in_req_json["req_id"], 88);
    assert_eq!(in_req_json["payload"], "/api/config");

    ws_tx
        .send(WsMsg::Text(
            json!({
                "action": "respond",
                "req_id": 88,
                "dst": "p2/com.shop",
                "ch": "mock",
                "ok": true,
                "payload": "{\"env\":\"staging\"}"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    let peer_resp = recv_non_peer_list(&mut peer).await;
    assert_eq!(peer_resp.frame_type, FrameType::Resp);
    assert_eq!(peer_resp.req_id, 88);
    assert!(!peer_resp.is_error());
    assert_eq!(peer_resp.payload, Bytes::from_static(b"{\"env\":\"staging\"}"));

    // 6. Invalid JSON over WS returns a structured `error` event without dropping the socket.
    ws_tx
        .send(WsMsg::Text("{bad-json".into()))
        .await
        .unwrap();
    let err_msg = tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let err_json: Value = serde_json::from_str(err_msg.to_text().unwrap()).unwrap();
    assert_eq!(err_json["event"], "error");
    assert_eq!(err_json["err_code"], "INVALID_REQUEST");
}

#[tokio::test]
async fn daemon_unified_port_accepts_lan_device_ws_and_serves_control_api() {
    let daemon = TestDaemon::start().await;
    let http = reqwest::Client::new();

    // Connect a simulated Android LAN device to `/ws` on the exact same port as `/api/v1/*`.
    let device_ws_url = format!("ws://{}/ws", daemon.addr);
    let (mut dev_ws, _) = tokio_tungstenite::connect_async(&device_ws_url)
        .await
        .unwrap();

    let hello = HelloHeader {
        peer_id: "lan1/com.wifi.app".into(),
        device_id: "dev-wifi".into(),
        package_name: "com.wifi.app".into(),
        app_name: "WiFi App".into(),
        process_name: "com.wifi.app".into(),
        pid: 777,
        platform: "android".into(),
        model: "Pixel 9".into(),
        manufacturer: "Google".into(),
        os_version: "15".into(),
        transport: TransportKind::Lan,
        sdk_version: "0.1.0".into(),
        session_id: String::new(),
        caps: Vec::new(),
        last_rx_seq: 0,
    };
    let hello_bytes = Frame::with_json_header(FrameType::Hello, &hello, Bytes::new())
        .unwrap()
        .encode()
        .unwrap();
    dev_ws.send(WsMsg::Binary(hello_bytes)).await.unwrap();

    // Read HELLO_ACK over WebSocket binary frame.
    let ack_msg = tokio::time::timeout(Duration::from_secs(2), dev_ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ack_frame = match ack_msg {
        WsMsg::Binary(b) => Frame::decode(&b).unwrap(),
        other => panic!("expected Binary HELLO_ACK, got {other:?}"),
    };
    assert_eq!(ack_frame.frame_type, FrameType::HelloAck);

    // Verify peer appears in `/api/v1/peers` with `active_transport == "lan"`.
    let peers_resp: Value = http
        .get(daemon.http_url("/api/v1/peers"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(peers_resp["peers"].as_array().unwrap().len(), 1);
    assert_eq!(peers_resp["peers"][0]["peer_id"], "lan1/com.wifi.app");
    assert_eq!(peers_resp["peers"][0]["active_transport"], "lan");

    // Send a REST `/api/v1/send` -> arrives on the LAN WebSocket device!
    let send_res: Value = http
        .post(daemon.http_url("/api/v1/send"))
        .json(&json!({
            "dst": "lan1/com.wifi.app",
            "ch": "wifi_ch",
            "payload": "over-lan-ws"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(send_res["ok"], true);

    loop {
        let next = tokio::time::timeout(Duration::from_secs(2), dev_ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let WsMsg::Binary(b) = next {
            let f = Frame::decode(&b).unwrap();
            if f.frame_type == FrameType::Data {
                assert_eq!(f.payload, Bytes::from_static(b"over-lan-ws"));
                break;
            }
        }
    }
}

#[tokio::test]
async fn ws_control_opt_in_traffic_telemetry_captures_all_routes() {
    let daemon = TestDaemon::start().await;
    let (ws_stream, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .unwrap();
    let (mut ws_tx, mut ws_rx) = ws_stream.split();

    // Consume initial peer_list.
    let _ = ws_rx.next().await.unwrap().unwrap();

    // Opt in to live traffic telemetry.
    ws_tx
        .send(WsMsg::Text(
            json!({
                "action": "subscribe",
                "include_traffic": true
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    let mut peer_a = connect_mock_peer(&daemon.hub, "dev1/com.app.a", "com.app.a").await;
    let mut peer_b = connect_mock_peer(&daemon.hub, "dev1/com.app.b", "com.app.b").await;

    // Peer A -> Peer B DATA relay should emit a traffic event with src=A, dst=B.
    write_frame(
        &mut peer_a,
        &Frame::with_json_header(
            FrameType::Data,
            &RouteHeader {
                src: "dev1/com.app.a".into(),
                dst: "dev1/com.app.b".into(),
                dsts: Vec::new(),
                ch: "relay_ping".into(),
                meta: Default::default(),
            err_code: None,
                err_msg: None,
            },
            Bytes::from_static(b"hello-b"),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    let got_on_b = recv_non_peer_list(&mut peer_b).await;
    assert_eq!(got_on_b.payload, Bytes::from_static(b"hello-b"));

    // Read events until we observe the Peer A -> Peer B traffic event.
    let mut saw_relay = false;
    for _ in 0..8 {
        let msg = tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let val: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
        if val["event"] == "traffic" && val["ch"] == "relay_ping" {
            assert_eq!(val["kind"], "data");
            assert_eq!(val["src"], "dev1/com.app.a");
            assert_eq!(val["dst"], "dev1/com.app.b");
            assert_eq!(val["bytes"], 7);
            assert_eq!(val["ok"], true);
            assert_eq!(val["transport"], "adb");
            saw_relay = true;
            break;
        }
    }
    assert!(saw_relay, "expected opt-in traffic event for peer-to-peer relay");
}

#[tokio::test]
async fn multicast_send_fans_out_only_to_selected_subset_from_pc_and_peer() {
    let daemon = TestDaemon::start().await;
    let http = reqwest::Client::new();
    let (ws_stream, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .unwrap();
    let (mut ws_tx, mut ws_rx) = ws_stream.split();
    let _ = ws_rx.next().await.unwrap().unwrap();
    ws_tx
        .send(WsMsg::Text(
            json!({ "action": "subscribe", "include_traffic": true })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();

    let mut peer_a = connect_mock_peer(&daemon.hub, "d1/appA", "com.a").await;
    let mut peer_b = connect_mock_peer(&daemon.hub, "d1/appB", "com.b").await;
    let mut peer_c = connect_mock_peer(&daemon.hub, "d1/appC", "com.c").await;

    // 1. PC HTTP REST multicast to [appA, appB] (excluding appC), with duplicates deduplicated.
    let res: Value = http
        .post(daemon.http_url("/api/v1/send"))
        .json(&json!({
            "dst": ["d1/appA", "d1/appB", "d1/appA"],
            "ch": "group_sync",
            "payload": "subset-only"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(res["ok"], true);
    assert_eq!(res["delivered_count"], 2);

    let got_a = recv_non_peer_list(&mut peer_a).await;
    let got_b = recv_non_peer_list(&mut peer_b).await;
    assert_eq!(got_a.payload, Bytes::from_static(b"subset-only"));
    assert_eq!(got_b.payload, Bytes::from_static(b"subset-only"));
    // Peer C must NOT receive the multicast frame.
    let got_c = tokio::time::timeout(
        Duration::from_millis(200),
        read_frame(&mut peer_c, DEFAULT_MAX_PAYLOAD_LEN),
    )
    .await;
    if let Ok(Ok(Some(f))) = got_c {
        assert_eq!(f.frame_type, FrameType::PeerList);
    }

    // 2. Peer A sends ONE multicast DATA frame targeting [appC, pc] (excluding appB).
    write_frame(
        &mut peer_a,
        &Frame::with_json_header(
            FrameType::Data,
            &RouteHeader {
                src: "d1/appA".into(),
                dst: String::new(),
                dsts: vec!["d1/appC".into(), PEER_PC.into(), "d1/appA".into()],
                ch: "peer_multi".into(),
                meta: Default::default(),
            err_code: None,
                err_msg: None,
            },
            Bytes::from_static(b"from-a-to-c-and-pc"),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    let c_got = recv_non_peer_list(&mut peer_c).await;
    assert_eq!(c_got.payload, Bytes::from_static(b"from-a-to-c-and-pc"));

    // Verify WS Control client receives BOTH the `message` (delivered to pc) AND `traffic` with `dsts`.
    let mut saw_pc_msg = false;
    let mut saw_traffic_dsts = false;
    for _ in 0..16 {
        let ev = tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let v: Value = serde_json::from_str(ev.to_text().unwrap()).unwrap();
        if v["event"] == "message" && v["ch"] == "peer_multi" {
            assert_eq!(v["payload"], "from-a-to-c-and-pc");
            saw_pc_msg = true;
        }
        if v["event"] == "traffic" && v["ch"] == "peer_multi" {
            let dsts = v["dsts"].as_array().unwrap();
            assert_eq!(dsts.len(), 2);
            saw_traffic_dsts = true;
        }
        if saw_pc_msg && saw_traffic_dsts {
            break;
        }
    }
    assert!(saw_pc_msg, "expected PC delivery for peer multicast including pc");
    assert!(saw_traffic_dsts, "expected traffic telemetry with dsts array");
}

#[tokio::test]
async fn ws_control_binary_streaming_multicast_and_early_reject() {
    use connekt_core::ErrorCode;
    use tokio_tungstenite::tungstenite::Message;

    let daemon = TestDaemon::start().await;
    let (ws, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .expect("connect control ws");
    let (mut ws_tx, mut ws_rx) = ws.split();
    let _ = ws_rx.next().await; // initial peer_list

    let mut peer_a = connect_mock_peer(&daemon.hub, "s1/appA", "com.a").await;
    let mut peer_b = connect_mock_peer(&daemon.hub, "s1/appB", "com.b").await;

    // 1. Control client opens multicast stream to [s1/appA, s1/appB] and sends binary chunks!
    ws_tx
        .send(Message::Text(
            json!({
                "action": "stream_open",
                "stream_id": 10,
                "dst": ["s1/appA", "s1/appB"],
                "ch": "ws_files",
                "meta": { "name": "test.bin" }
            })
            .to_string().into(),
        ))
        .await
        .unwrap();

    let mut bin_chunk = Vec::new();
    bin_chunk.extend_from_slice(&10u32.to_be_bytes());
    bin_chunk.extend_from_slice(b"binary-chunk-payload");
    ws_tx.send(Message::Binary(bin_chunk.into())).await.unwrap();
    ws_tx
        .send(Message::Text(
            json!({ "action": "stream_close", "stream_id": 10, "ok": true }).to_string().into(),
        ))
        .await
        .unwrap();

    for peer in [&mut peer_a, &mut peer_b] {
        let open = recv_non_peer_list(peer).await;
        assert_eq!(open.frame_type, FrameType::StreamOpen);
        let hdr: RouteHeader = open.parse_header().unwrap();
        assert_eq!(hdr.meta.get("name").map(String::as_str), Some("test.bin"));
        let chunk = recv_non_peer_list(peer).await;
        assert_eq!(chunk.frame_type, FrameType::StreamChunk);
        assert!(chunk.header.is_empty());
        assert_eq!(chunk.payload, Bytes::from_static(b"binary-chunk-payload"));
        let close = recv_non_peer_list(peer).await;
        assert_eq!(close.frame_type, FrameType::StreamClose);
        assert!(!close.is_error());
    }

    // 2. Control client registers `on_stream` for "ws_upload" and receives binary chunks, then rejects a bad meta stream!
    ws_tx
        .send(Message::Text(
            json!({ "action": "register_stream", "ch": "ws_upload" }).to_string().into(),
        ))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;

    let mut good_meta = std::collections::BTreeMap::new();
    good_meta.insert("mime".into(), "image/png".into());
    write_frame(
        &mut peer_a,
        &Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "s1/appA".into(),
                dst: PEER_PC.into(),
                ch: "ws_upload".into(),
                meta: good_meta,
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(33),
    )
    .await
    .unwrap();
    write_frame(
        &mut peer_a,
        &Frame {
            version: 1,
            frame_type: FrameType::StreamChunk,
            flags: 0,
            req_id: 0,
            stream_id: 33,
            seq: 0,
            header: Bytes::new(),
            payload: Bytes::from_static(b"png-bytes"),
        },
    )
    .await
    .unwrap();
    write_frame(
        &mut peer_a,
        &Frame::new(FrameType::StreamClose).with_stream_id(33),
    )
    .await
    .unwrap();

    let mut opened_sid = 0u32;
    let mut got_bin = Vec::new();
    let mut got_eof = false;
    for _ in 0..16 {
        let msg = tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match msg {
            Message::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["event"] == "stream_open" {
                    assert_eq!(v["ch"], "ws_upload");
                    assert_eq!(v["meta"]["mime"], "image/png");
                    opened_sid = v["stream_id"].as_u64().unwrap() as u32;
                } else if v["event"] == "stream_close"
                    && v["stream_id"].as_u64() == Some(opened_sid as u64)
                {
                    assert_eq!(v["ok"], true);
                    got_eof = true;
                    break;
                }
            }
            Message::Binary(b) => {
                let sid = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
                assert_eq!(sid, opened_sid);
                got_bin.extend_from_slice(&b[4..]);
            }
            _ => {}
        }
    }
    assert_eq!(got_bin, b"png-bytes");
    assert!(got_eof);

    // 2b. Bad meta stream -> Control client sends StreamClose(STREAM_REJECTED) -> Peer A receives STREAM_REJECTED!
    let mut bad_meta = std::collections::BTreeMap::new();
    bad_meta.insert("mime".into(), "video/mp4".into());
    write_frame(
        &mut peer_a,
        &Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "s1/appA".into(),
                dst: PEER_PC.into(),
                ch: "ws_upload".into(),
                meta: bad_meta,
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(34),
    )
    .await
    .unwrap();

    let mut bad_sid = 0u32;
    for _ in 0..10 {
        let msg = tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(t) = msg {
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["event"] == "stream_open" && v["meta"]["mime"] == "video/mp4" {
                bad_sid = v["stream_id"].as_u64().unwrap() as u32;
                break;
            }
        }
    }
    assert_ne!(bad_sid, 0);
    ws_tx
        .send(Message::Text(
            json!({
                "action": "stream_close",
                "stream_id": bad_sid,
                "ok": false,
                "err_code": "STREAM_REJECTED",
                "err_msg": "no videos"
            })
            .to_string().into(),
        ))
        .await
        .unwrap();

    let rej = recv_non_peer_list(&mut peer_a).await;
    assert_eq!(rej.frame_type, FrameType::StreamClose);
    assert_eq!(rej.stream_id, 34);
    assert!(rej.is_error());
    let rhdr: RouteHeader = rej.parse_header().unwrap();
    assert_eq!(rhdr.err_code, Some(ErrorCode::StreamRejected));
    assert_eq!(rhdr.err_msg.as_deref(), Some("no videos"));
}

#[tokio::test]
async fn daemon_serves_mobile_h5_peer_and_browser_sdk_module() {
    let daemon = TestDaemon::start().await;
    let client = reqwest::Client::new();

    // Pure Browser Peer SDK is always served (even in headless builds).
    let sdk = client
        .get(daemon.http_url("/sdk/connekt-peer.js"))
        .send()
        .await
        .unwrap();
    assert_eq!(sdk.status(), 200);
    let ct = sdk
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.contains("javascript"), "unexpected content-type: {ct}");
    let sdk_body = sdk.text().await.unwrap();
    assert!(sdk_body.contains("ConnektPeer"));

    // Legacy polluted path `/sdk/connekt-renderers.js` must never exist.
    let legacy_renderers = client
        .get(daemon.http_url("/sdk/connekt-renderers.js"))
        .send()
        .await
        .unwrap();
    assert_eq!(legacy_renderers.status(), 404);

    let mobile = client.get(daemon.http_url("/m")).send().await.unwrap();
    let renderers = client
        .get(daemon.http_url("/demo/renderers.js"))
        .send()
        .await
        .unwrap();

    #[cfg(feature = "web-ui")]
    {
        assert_eq!(mobile.status(), 200);
        let mobile_body = mobile.text().await.unwrap();
        assert!(mobile_body.contains("/sdk/connekt-peer.js"));
        assert!(mobile_body.contains("/demo/renderers.js"));

        assert_eq!(renderers.status(), 200);
        let r_body = renderers.text().await.unwrap();
        assert!(r_body.contains("drawEmberArena") && r_body.contains("drawNeonPong"));
    }

    #[cfg(not(feature = "web-ui"))]
    {
        assert_eq!(mobile.status(), 404);
        assert_eq!(renderers.status(), 404);
    }
}
