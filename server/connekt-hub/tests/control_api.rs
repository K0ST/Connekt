use connekt_hub::protocol::{
    read_frame, write_frame, Frame, FrameType, HelloAckHeader, HelloHeader, RouteHeader,
    DEFAULT_MAX_PAYLOAD_LEN, PEER_PC,
};
use connekt_hub::transport::into_tcp_frame_connection;
use connekt_hub::{ConnektHub, ConnectionMeta, TransportKind};
use connekt_runtime::{serve, ControlServerConfig, DaemonState};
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
        Self::with_hub(ConnektHub::builder().start().await.unwrap()).await
    }

    async fn with_hub(hub: ConnektHub) -> Self {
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
    let client = client_res.unwrap();
    let (server, remote) = server_res.unwrap();

    hub.accept_connection(into_tcp_frame_connection(
        server,
        ConnectionMeta {
            adb_pairing: false,
            wired_usb: false,
            transport: TransportKind::Adb,
            serial: Some("EMU-1".into()),
            remote_addr: Some(remote.to_string()),
        },
        CancellationToken::new(),
    ))
    .await
    .unwrap();

    handshake_mock_peer(client, peer_id, pkg).await
}

async fn handshake_mock_peer<S>(mut client: S, peer_id: &str, pkg: &str) -> S
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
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
        stream_rx_seqs: Default::default(),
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

    // 1. Core runtime does not embed Web Demo UI routes (`/` returns 404).
    let root_resp = http.get(daemon.http_url("/")).send().await.unwrap();
    assert_eq!(root_resp.status(), 404);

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
    assert_eq!(health["reconnecting_peers"], 0);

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
        Some(connekt_hub::ErrorCode::NoHandler)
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
                "channels": ["network", "mock"],
                "request_channels": ["mock"]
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
    let control_id = in_req_json["req_id"].as_u64().unwrap();
    assert_eq!(in_req_json["payload"], "/api/config");

    ws_tx
        .send(WsMsg::Text(
            json!({
                "action": "respond",
                "req_id": control_id,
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
        stream_rx_seqs: Default::default(),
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
    use connekt_hub::ErrorCode;
    use tokio_tungstenite::tungstenite::Message;

    let daemon = TestDaemon::start().await;
    let (ws, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .expect("connect control ws");
    let (mut ws_tx, mut ws_rx) = ws.split();
    let _ = ws_rx.next().await; // initial peer_list

    let mut peer_a = connect_mock_peer(&daemon.hub, "s1/appA", "com.a").await;
    let mut peer_b = connect_mock_peer(&daemon.hub, "s1/appB", "com.b").await;

    // 1. Control client opens multicast stream to [s1/appA, s1/appB] using an ODD stream_id and sends binary chunks!
    ws_tx
        .send(Message::Text(
            json!({
                "action": "stream_open",
                "stream_id": 11,
                "dst": ["s1/appA", "s1/appB"],
                "ch": "ws_files",
                "meta": { "name": "test.bin" }
            })
            .to_string().into(),
        ))
        .await
        .unwrap();

    let mut bin_chunk = Vec::new();
    bin_chunk.extend_from_slice(&11u32.to_be_bytes());
    bin_chunk.extend_from_slice(b"binary-chunk-payload");
    ws_tx.send(Message::Binary(bin_chunk.into())).await.unwrap();
    ws_tx
        .send(Message::Text(
            json!({ "action": "stream_close", "stream_id": 11, "ok": true }).to_string().into(),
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
        .with_stream_id(35),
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
    assert_eq!(rej.stream_id, 35);
    assert!(rej.is_error());
    let rhdr: RouteHeader = rej.parse_header().unwrap();
    assert_eq!(rhdr.err_code, Some(ErrorCode::StreamRejected));
    assert_eq!(rhdr.err_msg.as_deref(), Some("no videos"));
}

#[tokio::test]
async fn runtime_serves_mobile_page_and_browser_client_module() {
    let daemon = TestDaemon::start().await;
    let client = reqwest::Client::new();

    // Browser Client SDK is always served; demo routes are not embedded in connekt-runtime.
    let sdk = client
        .get(daemon.http_url("/sdk/connekt-client.js"))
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
    assert!(sdk_body.contains("export class ConnektClient {"));
    assert!(sdk_body.contains("export const Connekt ="));

    // Legacy or demo routes must never be embedded in the core runtime.
    for blocked in [
        "/sdk/connekt-renderers.js",
        "/m",
        "/demo/file-drop.js",
        "/demo/renderers.js",
    ] {
        let resp = client.get(daemon.http_url(blocked)).send().await.unwrap();
        assert_eq!(resp.status(), 404, "unexpected 200 for {blocked}");
    }
}

/// Bug 06 (Daemon Control API): HTTP REST and WebSocket Control APIs MUST reject both UTF-8 and
/// Base64 payloads whose decoded length exceeds `DEFAULT_MAX_PAYLOAD_LEN` (16 MiB) with
/// `INVALID_REQUEST` / HTTP 400, while accepting exact 16 MiB payloads and keeping the peer alive.
#[tokio::test]
async fn control_api_rejects_oversized_utf8_and_base64_payloads_without_disconnecting_peer() {
    let daemon = TestDaemon::start().await;
    let http = reqwest::Client::new();
    let mut peer = connect_mock_peer(&daemon.hub, "p_lim/app", "app").await;

    // 1. HTTP `/api/v1/send` with 16 MiB + 1 UTF-8 payload -> 400 INVALID_REQUEST.
    let over_utf8 = "a".repeat(DEFAULT_MAX_PAYLOAD_LEN + 1);
    let resp_utf8 = http
        .post(daemon.http_url("/api/v1/send"))
        .json(&json!({
            "dst": "p_lim/app",
            "ch": "lim",
            "payload": over_utf8
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_utf8.status(), reqwest::StatusCode::BAD_REQUEST);
    let body_utf8: Value = resp_utf8.json().await.unwrap();
    assert_eq!(body_utf8["err_code"], "INVALID_REQUEST");

    // 2. HTTP `/api/v1/request` with Base64 encoding of 16 MiB + 1 bytes -> 400 INVALID_REQUEST.
    let over_b64 = BASE64.encode(vec![0xABu8; DEFAULT_MAX_PAYLOAD_LEN + 1]);
    let resp_b64 = http
        .post(daemon.http_url("/api/v1/request"))
        .json(&json!({
            "dst": "p_lim/app",
            "ch": "lim",
            "payload_encoding": "base64",
            "payload": over_b64,
            "timeout_ms": 1000
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_b64.status(), reqwest::StatusCode::BAD_REQUEST);
    let body_b64: Value = resp_b64.json().await.unwrap();
    assert_eq!(body_b64["err_code"], "INVALID_REQUEST");

    // 3. Control WebSocket `send` with oversized Base64 -> `error` event with INVALID_REQUEST.
    let (ws_stream, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .unwrap();
    let (mut ws_tx, mut ws_rx) = ws_stream.split();
    let _initial_peers = ws_rx.next().await.unwrap().unwrap();

    ws_tx
        .send(WsMsg::Text(
            json!({
                "action": "send",
                "dst": "p_lim/app",
                "ch": "lim",
                "payload_encoding": "base64",
                "payload": over_b64
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let ws_err: Value = serde_json::from_str(
        tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .to_text()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(ws_err["event"], "error");
    assert_eq!(ws_err["err_code"], "INVALID_REQUEST");

    // 4. Peer connection is completely unaffected and normal messages still deliver cleanly.
    let ok_send = http
        .post(daemon.http_url("/api/v1/send"))
        .json(&json!({
            "dst": "p_lim/app",
            "ch": "lim",
            "payload": "still-ok"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_send.status(), reqwest::StatusCode::OK);
    let frame = recv_non_peer_list(&mut peer).await;
    assert_eq!(frame.payload, Bytes::from_static(b"still-ok"));
}

/// R1 (Daemon Control WebSocket Strict Parity): Control WS `stream_open` MUST use a non-zero ODD
/// `stream_id`. Zero or EVEN IDs are rejected with `stream_close { ok: false, err_code: INVALID_REQUEST }`
/// without touching any active Hub-originated EVEN inbound stream, and `stream_close` routes strictly
/// by parity (`EVEN = inbound cancel`, `ODD = outbound abort/close`).
#[tokio::test]
async fn ws_control_enforces_strict_stream_id_parity() {
    let daemon = TestDaemon::start().await;
    let mut peer = connect_mock_peer(&daemon.hub, "p_r1/app", "app").await;

    let (ws_stream, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .unwrap();
    let (mut ws_tx, mut ws_rx) = ws_stream.split();
    let _initial_peers = ws_rx.next().await.unwrap().unwrap();

    // Register control client for incoming peer -> PC streams.
    ws_tx
        .send(WsMsg::Text(
            json!({ "action": "register_stream", "ch": "r1_in" })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Peer opens inbound stream to PC (valid ODD stream_id = 1) -> Hub assigns EVEN `in_sid`.
    write_frame(
        &mut peer,
        &Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "p_r1/app".into(),
                dst: PEER_PC.into(),
                ch: "r1_in".into(),
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(1),
    )
    .await
    .unwrap();

    let in_sid: u32 = loop {
        let msg = tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let WsMsg::Text(t) = msg {
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["event"] == "stream_open" && v["ch"] == "r1_in" {
                break v["stream_id"].as_u64().unwrap() as u32;
            }
        }
    };
    assert_eq!(in_sid & 1, 0, "Hub inbound stream_id must be EVEN");

    // 1. Control client sends invalid `stream_open` with 0 and EVEN `in_sid` -> both rejected!
    for bad_sid in [0u32, in_sid, 88u32] {
        ws_tx
            .send(WsMsg::Text(
                json!({
                    "action": "stream_open",
                    "stream_id": bad_sid,
                    "dst": "p_r1/app",
                    "ch": "r1_out"
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();

        let err_ev: Value = loop {
            let msg = tokio::time::timeout(Duration::from_secs(2), ws_rx.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let WsMsg::Text(t) = msg {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["event"] == "stream_close" && v["stream_id"].as_u64() == Some(bad_sid as u64) {
                    break v;
                }
            }
        };
        assert_eq!(err_ev["ok"], false);
        assert_eq!(err_ev["err_code"], "INVALID_REQUEST");
    }

    // 2. Control client opens valid ODD outbound stream (1) and aborts it -> closes outbound ONLY!
    ws_tx
        .send(WsMsg::Text(
            json!({
                "action": "stream_open",
                "stream_id": 1,
                "dst": "p_r1/app",
                "ch": "r1_out"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let peer_down_open = recv_non_peer_list(&mut peer).await;
    assert_eq!(peer_down_open.frame_type, FrameType::StreamOpen);

    ws_tx
        .send(WsMsg::Text(
            json!({
                "action": "stream_close",
                "stream_id": 1,
                "ok": false,
                "err_code": "HANDLER_ERROR",
                "err_msg": "abort outbound only"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    let peer_down_abort = recv_non_peer_list(&mut peer).await;
    assert_eq!(peer_down_abort.frame_type, FrameType::StreamClose);
    assert_eq!(peer_down_abort.stream_id, peer_down_open.stream_id);
    assert!(peer_down_abort.is_error());

    // 3. Inbound EVEN stream `in_sid` is STILL alive: peer sends chunk + clean EOF!
    write_frame(
        &mut peer,
        &Frame {
            version: 1,
            frame_type: FrameType::StreamChunk,
            flags: 0,
            req_id: 0,
            stream_id: 1,
            seq: 0,
            header: Bytes::new(),
            payload: Bytes::from_static(b"inbound-still-alive"),
        },
    )
    .await
    .unwrap();
    write_frame(
        &mut peer,
        &Frame::new(FrameType::StreamClose).with_stream_id(1),
    )
    .await
    .unwrap();

    let mut received = Vec::new();
    let mut saw_clean_eof = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        let msg = tokio::time::timeout(Duration::from_secs(1), ws_rx.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match msg {
            WsMsg::Binary(bin) if bin.len() >= 4 => {
                let sid = u32::from_be_bytes([bin[0], bin[1], bin[2], bin[3]]);
                if sid == in_sid {
                    received.extend_from_slice(&bin[4..]);
                }
            }
            WsMsg::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["event"] == "stream_close" && v["stream_id"].as_u64() == Some(in_sid as u64) {
                    assert_eq!(v["ok"], true);
                    saw_clean_eof = true;
                    break;
                }
            }
            _ => {}
        }
    }
    assert_eq!(received, b"inbound-still-alive");
    assert!(saw_clean_eof);
}

/// Round 3 D4 (Control WS byte budget & slow-client eviction): A Control API WebSocket client
/// that stops reading MUST hit the configured outbound byte budget + send timeout and be
/// disconnected cleanly (`control_client_count` returns to 0), without impacting healthy clients.
#[tokio::test]
async fn slow_control_ws_client_exceeding_byte_budget_is_disconnected_cleanly() {
    use std::sync::atomic::Ordering;

    let hub = ConnektHub::builder().start().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cfg = ControlServerConfig {
        listen_addr: addr.to_string(),
        adb_enabled: false,
        usbmux_enabled: false,
        lan_ws_enabled: false,
        bonjour_enabled: false,
        control_ws_max_queued_bytes: 64 * 1024,
        control_ws_send_timeout: Duration::from_millis(120),
        ..ControlServerConfig::default()
    };
    let state = DaemonState::new(hub.clone(), cfg).await;
    let shutdown = CancellationToken::new();
    let srv_state = state.clone();
    let srv_shutdown = shutdown.clone();
    tokio::spawn(async move {
        let _ = serve(listener, srv_state, srv_shutdown).await;
    });

    let ws_url = format!("ws://{addr}/api/v1/control");

    // 1. Connect a slow Control WS client, read initial `peer_list`, and NEVER read again!
    let (slow_ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let (_slow_tx, mut slow_rx) = slow_ws.split();
    let _initial = slow_rx.next().await.unwrap().unwrap();
    assert_eq!(state.control_client_count.load(Ordering::Relaxed), 1);

    // 2. Push large messages from a mock peer until the stalled WS client fills kernel buffers +
    //    64 KiB outbound byte budget and is evicted after `control_ws_send_timeout` (120 ms).
    let mut peer = connect_mock_peer(&hub, "p_d4/app", "app").await;
    let big_body = Bytes::from(vec![b'X'; 256 * 1024]);
    for _ in 0..64 {
        if state.control_client_count.load(Ordering::Relaxed) == 0 {
            break;
        }
        let frame = Frame::with_json_header(
            FrameType::Data,
            &RouteHeader {
                src: "p_d4/app".into(),
                dst: PEER_PC.into(),
                ch: "flood_d4".into(),
                ..Default::default()
            },
            big_body.clone(),
        )
        .unwrap();
        write_frame(&mut peer, &frame).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    tokio::time::timeout(Duration::from_secs(3), async {
        while state.control_client_count.load(Ordering::Relaxed) > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("stalled slow control WS client must be evicted cleanly");
    drop(slow_rx);

    // 3. A newly connected healthy Control WS client continues operating normally.
    let (healthy_ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let (_h_tx, mut h_rx) = healthy_ws.split();
    let _peers = tokio::time::timeout(Duration::from_secs(2), h_rx.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    write_frame(
        &mut peer,
        &Frame::with_json_header(
            FrameType::Data,
            &RouteHeader {
                src: "p_d4/app".into(),
                dst: PEER_PC.into(),
                ch: "healthy_d4".into(),
                ..Default::default()
            },
            Bytes::from_static(b"still-working"),
        )
        .unwrap(),
    )
    .await
    .unwrap();

    let got_healthy = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let msg = h_rx.next().await.unwrap().unwrap();
            if let WsMsg::Text(t) = msg {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["event"] == "message" && v["ch"] == "healthy_d4" {
                    return v;
                }
            }
        }
    })
    .await
    .expect("healthy control WS client must receive events after slow client eviction");
    assert_eq!(got_healthy["payload"], "still-working");

    shutdown.cancel();
    hub.shutdown();
}

async fn control_event(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
    expected: &str,
) -> Value {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let msg = ws.next().await.unwrap().unwrap();
            let event: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            if event["event"] == expected {
                return event;
            }
        }
    })
    .await
    .unwrap()
}

fn inbound_request_frame() -> Frame {
    Frame::with_json_header(
        FrameType::Req,
        &RouteHeader {
            dst: PEER_PC.into(),
            ch: "echo".into(),
            ..Default::default()
        },
        Bytes::from_static(b"ping"),
    )
    .unwrap()
    .with_req_id(77)
}

#[tokio::test]
async fn stale_control_reply_cannot_complete_reused_device_request_id() {
    let daemon = TestDaemon::start().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .unwrap();
    control_event(&mut ws, "peer_list").await;
    ws.send(WsMsg::Text(
        json!({"action": "subscribe", "request_channels": ["echo"]})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    // The error reply confirms that the preceding subscription was processed.
    ws.send(WsMsg::Text("bad-json".into())).await.unwrap();
    control_event(&mut ws, "error").await;
    let mut old = connect_mock_peer(&daemon.hub, "phone", "app").await;
    write_frame(&mut old, &inbound_request_frame())
        .await
        .unwrap();
    let a = control_event(&mut ws, "request").await;
    let mut new = connect_mock_peer(&daemon.hub, "phone", "app").await;
    write_frame(&mut new, &inbound_request_frame())
        .await
        .unwrap();
    let b = control_event(&mut ws, "request").await;
    assert_ne!(a["req_id"], b["req_id"]);
    for (event, body) in [(&a, "stale"), (&a, "duplicate"), (&b, "fresh")] {
        ws.send(WsMsg::Text(
            json!({
                "action": "respond", "req_id": event["req_id"], "dst": "phone",
                "ch": "echo", "ok": true, "payload": body
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    }
    let reply = recv_non_peer_list(&mut new).await;
    assert_eq!(reply.req_id, 77);
    assert_eq!(reply.payload, "fresh");
}

#[tokio::test]
async fn requests_survive_a_saturated_observer_budget() {
    let daemon = TestDaemon::start().await;
    let _stalled = daemon.hub.subscribe_events();
    let mut peer = connect_mock_peer(&daemon.hub, "phone", "app").await;
    let (mut ws, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .unwrap();
    control_event(&mut ws, "peer_list").await;
    ws.send(WsMsg::Text(
        json!({"action":"subscribe","channels":["echo"],"request_channels":["echo"]})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    // Wait for an error response as a barrier so the filter is active before the flood.
    ws.send(WsMsg::Text("bad-json".into())).await.unwrap();
    control_event(&mut ws, "error").await;
    let data = Frame::with_json_header(
        FrameType::Data,
        &RouteHeader {
            dst: PEER_PC.into(),
            ch: "noise".into(),
            ..Default::default()
        },
        Bytes::from(vec![0; 8 * 1024 * 1024]),
    )
    .unwrap();
    for _ in 0..4 {
        write_frame(&mut peer, &data).await.unwrap();
    }
    write_frame(&mut peer, &inbound_request_frame())
        .await
        .unwrap();
    let req = control_event(&mut ws, "request").await;
    assert_eq!(req["payload"], "ping");
    ws.send(WsMsg::Text(
        json!({
            "action": "respond", "req_id": req["req_id"], "dst": "phone",
            "ch": "echo", "ok": true, "payload": "pong"
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    assert_eq!(recv_non_peer_list(&mut peer).await.payload, "pong");
}

#[tokio::test]
async fn missed_events_trigger_a_new_peer_snapshot() {
    let hub = ConnektHub::builder()
        .with_config(connekt_hub::HubConfig {
            event_channel_capacity: 1,
            ..Default::default()
        })
        .start()
        .await
        .unwrap();
    let daemon = TestDaemon::with_hub(hub).await;
    let (mut ws, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .unwrap();
    assert_eq!(
        control_event(&mut ws, "peer_list").await["peers"],
        json!([])
    );
    let mut peer = connect_mock_peer(&daemon.hub, "phone", "app").await;
    // Each local DATA emits both a message and a traffic event in a single poll.
    let data = Frame::with_json_header(
        FrameType::Data,
        &RouteHeader {
            dst: PEER_PC.into(),
            ch: "noise".into(),
            ..Default::default()
        },
        Bytes::new(),
    )
    .unwrap();
    for _ in 0..4 {
        write_frame(&mut peer, &data).await.unwrap();
    }
    let snapshot = control_event(&mut ws, "peer_list").await;
    assert_eq!(snapshot["peers"][0]["peer_id"], "phone");
}

#[tokio::test]
async fn device_and_control_can_reuse_the_same_odd_id_in_both_directions() {
    let daemon = TestDaemon::start().await;
    let mut peer = connect_mock_peer(&daemon.hub, "p/bidirectional", "app").await;
    let (mut ws, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .unwrap();
    control_event(&mut ws, "peer_list").await;
    ws.send(WsMsg::Text(
        json!({"action":"register_stream", "ch":"up"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    // The two senders may independently pick the same ID. Each receiver
    // should see a Hub-assigned ID and only the intended payload.
    for id in [1u32, 3, 73, u32::MAX] {
        ws.send(WsMsg::Text(
            json!({
                "action":"stream_open", "stream_id": id, "dst": "p/bidirectional", "ch": "down"
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        let download = recv_non_peer_list(&mut peer).await;
        assert_eq!(download.frame_type, FrameType::StreamOpen);
        assert_ne!(download.stream_id, id);
        let upload = Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                dst: PEER_PC.into(),
                ch: "up".into(),
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(id);
        write_frame(&mut peer, &upload).await.unwrap();
        let upstream = control_event(&mut ws, "stream_open").await;
        let upstream_id = upstream["stream_id"].as_u64().unwrap() as u32;
        assert_ne!(upstream_id, id);
        let mut down = id.to_be_bytes().to_vec();
        down.extend_from_slice(b"down");
        ws.send(WsMsg::Binary(down.into())).await.unwrap();
        let chunk = Frame {
            payload: Bytes::from_static(b"up"),
            ..Frame::new(FrameType::StreamChunk).with_stream_id(id)
        };
        write_frame(&mut peer, &chunk).await.unwrap();
        ws.send(WsMsg::Text(
            json!({
                "action":"stream_close","stream_id":id,"ok":true
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        write_frame(
            &mut peer,
            &Frame::new(FrameType::StreamClose).with_stream_id(id),
        )
        .await
        .unwrap();
        let result = recv_non_peer_list(&mut peer).await;
        assert_eq!(result.stream_id, download.stream_id);
        assert_eq!(result.payload, "down");
        let eof = recv_non_peer_list(&mut peer).await;
        assert_eq!(eof.frame_type, FrameType::StreamClose);
        assert_eq!(eof.stream_id, download.stream_id);
        assert!(!eof.is_error());
        let piece = tokio::time::timeout(Duration::from_secs(2), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_data();
        assert_eq!(&piece[..4], &upstream_id.to_be_bytes());
        assert_eq!(&piece[4..], b"up");
        let done = control_event(&mut ws, "stream_close").await;
        assert_eq!(done["stream_id"], upstream_id);
        assert_eq!(done["ok"], true);
    }
    assert_eq!(daemon.hub.active_stream_count().await, 0);
}

#[tokio::test]
async fn disconnected_control_drops_outstanding_device_requests() {
    use std::sync::Arc;

    let hub = ConnektHub::builder().start().await.unwrap();
    let mut peer = connect_mock_peer(&hub, "phone", "app").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/api/v1/control", listener.local_addr().unwrap());
    let state = DaemonState::new(hub.clone(), ControlServerConfig::default()).await;
    let weak = Arc::downgrade(&state);
    let shutdown = CancellationToken::new();
    let server = tokio::spawn(serve(listener, state, shutdown.clone()));
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    control_event(&mut ws, "peer_list").await;
    ws.send(WsMsg::Text(
        json!({"action": "register_stream", "ch": "upload"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    ws.send(WsMsg::Text(
        json!({
            "action": "request", "call_id": "waiting", "dst": "phone",
            "ch": "echo", "timeout_ms": 60_000
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    assert_eq!(
        recv_non_peer_list(&mut peer).await.frame_type,
        FrameType::Req
    );

    let open = Frame::with_json_header(
        FrameType::StreamOpen,
        &RouteHeader {
            dst: PEER_PC.into(),
            ch: "upload".into(),
            ..Default::default()
        },
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(1);
    write_frame(&mut peer, &open).await.unwrap();
    control_event(&mut ws, "stream_open").await;

    // Keep the target online and never answer. Closing the caller should release
    // the request without waiting for its deadline or for the device to disconnect.
    ws.close(None).await.unwrap();
    drop(ws);
    let cancel = recv_non_peer_list(&mut peer).await;
    assert_eq!(cancel.frame_type, FrameType::StreamClose);
    assert_eq!(cancel.stream_id, 1);
    assert!(cancel.is_error());
    assert_eq!(hub.active_stream_count().await, 0);
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(2), async {
        server.await.unwrap().unwrap();
        while weak.strong_count() != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("an abandoned request retained the daemon after disconnect");
    hub.shutdown();
}

async fn stalled_phone(wait_ms: u64) -> (TestDaemon, tokio::io::DuplexStream) {
    let hub = ConnektHub::builder()
        .with_config(connekt_hub::HubConfig {
            bulk_queue_capacity: 1,
            slow_consumer_timeout: Duration::from_millis(wait_ms),
            ..Default::default()
        })
        .start()
        .await
        .unwrap();
    let daemon = TestDaemon::with_hub(hub).await;
    // A small in-memory pipe stalls predictably regardless of OS socket buffers.
    let (client, server) = tokio::io::duplex(4096);
    daemon
        .hub
        .accept_connection(connekt_hub::transport::into_stream_frame_connection(
            server,
            ConnectionMeta {
                adb_pairing: false,
                wired_usb: false,
                transport: TransportKind::Adb,
                serial: Some("EMU-1".into()),
                remote_addr: None,
            },
            CancellationToken::new(),
            None,
        ))
        .await
        .unwrap();
    let peer = handshake_mock_peer(client, "phone", "app").await;
    (daemon, peer)
}

#[tokio::test]
async fn full_device_queue_returns_http_timeout_for_single_send() {
    let (daemon, _peer) = stalled_phone(60).await;
    let payload = "x".repeat(32 * 1024);
    // One frame blocks the writer and the second occupies the only queue slot.
    for _ in 0..2 {
        daemon
            .hub
            .send_to("phone", "fill", payload.clone())
            .await
            .unwrap();
    }
    let response = reqwest::Client::new()
        .post(daemon.http_url("/api/v1/send"))
        .json(&json!({"dst":"phone", "ch":"blocked", "payload":payload}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 504);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["err_code"], "TIMEOUT");
    assert_eq!(body["ok"], false);
}

#[tokio::test]
async fn failed_control_stream_write_reports_only_one_terminal_event() {
    let (daemon, _peer) = stalled_phone(350).await;
    let mut fast = connect_mock_peer(&daemon.hub, "fast", "app").await;
    let (mut ws, _) = tokio_tungstenite::connect_async(daemon.ws_url())
        .await
        .unwrap();
    control_event(&mut ws, "peer_list").await;
    ws.send(WsMsg::Text(
        json!({"action": "stream_open", "stream_id": 1, "dst": "phone", "ch": "files"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();

    // Stop reading at the device. A single large write fills the link and both
    // the write and its remote-close watcher observe the resulting cancellation.
    let mut data = vec![0u8; 4 + 3 * 64 * 1024];
    data[..4].copy_from_slice(&1u32.to_be_bytes());
    ws.send(WsMsg::Binary(data.into())).await.unwrap();
    // The fast upload must drain, including its EOF, while the first is stuck.
    ws.send(WsMsg::Text(
        json!({"action":"stream_open", "stream_id":3, "dst":"fast", "ch":"files"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    for byte in 1..=3 {
        ws.send(WsMsg::Binary(vec![0, 0, 0, 3, byte].into()))
            .await
            .unwrap();
    }
    ws.send(WsMsg::Text(
        json!({"action":"stream_close", "stream_id":3, "ok":true})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    assert_eq!(
        recv_non_peer_list(&mut fast).await.frame_type,
        FrameType::StreamOpen
    );
    for byte in 1..=3 {
        let chunk = recv_non_peer_list(&mut fast).await;
        assert_eq!(chunk.payload.as_ref(), &[byte]);
    }
    let eof = recv_non_peer_list(&mut fast).await;
    assert_eq!(eof.frame_type, FrameType::StreamClose);
    assert!(!eof.is_error());
    assert_eq!(daemon.hub.active_stream_count().await, 1);

    // An unrelated request must be processed before the slow upload times out.
    ws.send(WsMsg::Text(
        json!({"action":"request", "call_id":"probe", "ch":"echo", "dst":"missing"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let first = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let first: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
    assert_eq!(
        first["event"], "request_result",
        "upload blocked RPC: {first}"
    );
    assert_eq!(first["err_code"], "PEER_OFFLINE");
    let event = control_event(&mut ws, "stream_close").await;
    assert_eq!(event["stream_id"], 1);
    assert_eq!(event["ok"], false);
    assert_eq!(event["err_code"], "STREAM_CANCELLED");
    assert_eq!(daemon.hub.active_stream_count().await, 0);
    ws.send(WsMsg::Text("bad-json".into())).await.unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let next: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
    assert_eq!(next["event"], "error", "unexpected duplicate event: {next}");
}

#[tokio::test]
async fn upload_disconnect_preserves_queued_eof_and_cancels_unfinished_streams() {
    let daemon = TestDaemon::start().await;
    let mut peer = connect_mock_peer(&daemon.hub, "phone", "app").await;
    for close in [true, false] {
        let (mut ws, _) = tokio_tungstenite::connect_async(daemon.ws_url())
            .await
            .unwrap();
        control_event(&mut ws, "peer_list").await;
        ws.send(WsMsg::Text(
            json!({"action":"stream_open", "stream_id":1, "dst":"phone", "ch":"files"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let open = recv_non_peer_list(&mut peer).await;
        assert_eq!(open.frame_type, FrameType::StreamOpen);
        if close {
            ws.send(WsMsg::Binary(vec![0, 0, 0, 1, 42].into()))
                .await
                .unwrap();
            ws.send(WsMsg::Text(
                json!({"action":"stream_close", "stream_id":1, "ok":true})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        }
        ws.close(None).await.unwrap();
        if close {
            assert_eq!(recv_non_peer_list(&mut peer).await.payload.as_ref(), &[42]);
        }
        let end = recv_non_peer_list(&mut peer).await;
        assert_eq!(end.stream_id, open.stream_id);
        assert_eq!(end.frame_type, FrameType::StreamClose);
        assert_eq!(end.is_error(), !close);
        assert_eq!(daemon.hub.active_stream_count().await, 0);
    }
}

#[tokio::test]
async fn native_file_receiver_delivers_local_decisions_and_releases_its_channel() {
    let daemon = TestDaemon::start().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(daemon.ws_url()).await.unwrap();
    assert_eq!(control_event(&mut ws, "peer_list").await["native_file_receive"], true);
    let wire = "__connekt.file.v1/photos";
    let mut phone = connect_mock_peer(&daemon.hub, "phone", "app").await;
    for action in [
        json!({"action":"subscribe","request_channels":[wire]}),
        json!({"action":"register_stream","ch":wire,"native_file_receive":true}),
        json!({"action":"registration_status","kind":"stream","ch":wire,"call_id":"ready"}),
    ] {
        ws.send(WsMsg::Text(action.to_string().into())).await.unwrap();
    }
    assert_eq!(control_event(&mut ws, "request_result").await["ok"], true);
    let payload = json!({"op":"offer","id":"file-1","attempt":"a1","name":"test.bin","size":123});
    let request = Frame::with_json_header(FrameType::Req,
        &RouteHeader { dst: PEER_PC.into(), ch: wire.into(), ..Default::default() },
        Bytes::from(payload.to_string())).unwrap().with_req_id(1);
    write_frame(&mut phone, &request).await.unwrap();
    let offer = control_event(&mut ws, "file_offer").await;
    assert_eq!(offer["src"], "phone");
    assert_eq!(offer["ch"], "photos");
    assert_eq!(offer["size"], 123);
    let decision = json!({"action":"file_decide","call_id":offer["call_id"],"reason":"Not now"});
    ws.send(WsMsg::Text(decision.to_string().into())).await.unwrap();
    let result = control_event(&mut ws, "file_receive_result").await;
    assert_eq!(result["err_code"], "STREAM_REJECTED");
    let reply = recv_non_peer_list(&mut phone).await;
    let decoded: Value = serde_json::from_slice(&reply.payload).unwrap();
    assert_eq!(decoded["status"], "rejected");
    ws.send(WsMsg::Text(json!({"action":"unregister_stream","ch":wire}).to_string().into())).await.unwrap();
    ws.send(WsMsg::Text(json!({"action":"registration_status","kind":"stream","ch":wire,"call_id":"gone"}).to_string().into())).await.unwrap();
    assert_eq!(control_event(&mut ws, "request_result").await["ok"], false);
    daemon.hub.channel("photos").on_file(|file| async move { file.reject("declined") }).await.unwrap();
}

#[tokio::test]
async fn native_file_registrations_share_request_ownership_with_other_controllers() {
    type Socket = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;
    const WIRE: &str = "__connekt.file.v1/ownership";

    async fn action(ws: &mut Socket, msg: Value) {
        ws.send(WsMsg::Text(msg.to_string().into())).await.unwrap();
    }
    async fn owns(ws: &mut Socket, kind: &str) -> bool {
        action(ws, json!({"action":"registration_status","call_id":"check","kind":kind,"ch":WIRE})).await;
        control_event(ws, "request_result").await["ok"].as_bool().unwrap()
    }
    async fn register(ws: &mut Socket) -> bool {
        action(ws, json!({"action":"register_stream","ch":WIRE,"native_file_receive":true})).await;
        owns(ws, "stream").await
    }

    let daemon = TestDaemon::start().await;
    let (mut a, _) = tokio_tungstenite::connect_async(daemon.ws_url()).await.unwrap();
    let (mut b, _) = tokio_tungstenite::connect_async(daemon.ws_url()).await.unwrap();
    control_event(&mut a, "peer_list").await;
    control_event(&mut b, "peer_list").await;
    let subscribe = json!({"action":"subscribe","request_channels":[WIRE]});

    // If the embedded Rust app already owns the receiver, a failed registration
    // must release both the stream slot and the provisional request reservation.
    daemon.hub.channel("ownership").on_file(|f| async move { f.reject("Occupied") }).await.unwrap();
    assert!(!register(&mut b).await);
    daemon.hub.remove_file_handler("ownership").await;
    // A's ordinary request registration predates B's native stream registration.
    action(&mut a, subscribe.clone()).await;
    assert!(owns(&mut a, "request").await);
    assert!(!register(&mut b).await);
    assert!(owns(&mut a, "request").await);
    action(&mut a, json!({"action":"subscribe"})).await;
    assert!(!owns(&mut a, "request").await);

    // The SDK may register the stream before updating its request subscription.
    // During that interval another controller must still be refused this channel.
    assert!(register(&mut b).await);
    action(&mut a, subscribe.clone()).await;
    assert!(!owns(&mut a, "request").await);
    action(&mut b, json!({"action":"subscribe","request_channels":[WIRE],"peers":["allowed"]})).await;
    assert!(owns(&mut b, "request").await);

    let mut excluded = connect_mock_peer(&daemon.hub, "excluded", "app").await;
    let offer = json!({"op":"offer","id":"doc","attempt":"1","name":"doc.bin","size":1});
    let request = Frame::with_json_header(FrameType::Req,
        &RouteHeader { dst: PEER_PC.into(), ch: WIRE.into(), ..Default::default() },
        Bytes::from(offer.to_string())).unwrap().with_req_id(1);
    write_frame(&mut excluded, &request).await.unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(2), recv_non_peer_list(&mut excluded)).await.unwrap();
    let response: Value = serde_json::from_slice(&reply.payload).unwrap();
    assert_eq!(response["status"], "rejected");
    assert_eq!(response["reason"], "File receiver is unavailable");

    // Removing only the native stream leaves an explicit request subscription in place.
    action(&mut b, json!({"action":"unregister_stream","ch":WIRE})).await;
    assert!(!owns(&mut b, "stream").await);
    assert!(!register(&mut a).await);
    action(&mut b, json!({"action":"subscribe"})).await;
    assert!(!owns(&mut b, "request").await);
    assert!(register(&mut a).await);

    a.close(None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !register(&mut b).await {
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    action(&mut b, subscribe).await;
    assert!(owns(&mut b, "request").await);
}
