use connekt_hub::protocol::{
    read_frame, write_frame, Frame, FrameType, HelloAckHeader, HelloHeader, PeerListHeader,
    RouteHeader, DEFAULT_MAX_PAYLOAD_LEN, PEER_BROADCAST, PEER_PC,
};
use connekt_hub::transport::into_tcp_frame_connection;
use connekt_hub::{
    ConnektError, ConnektHub, ConnectionMeta, ErrorCode, HubConfig, TransportKind,
};
use bytes::Bytes;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// Helper representing a simulated Android SDK client connected to `ConnektHub` over TCP.
struct MockPeerClient {
    stream: TcpStream,
    peer_id: String,
    disconnect: CancellationToken,
}

impl MockPeerClient {
    async fn connect(
        hub: &ConnektHub,
        peer_id: &str,
        package_name: &str,
        transport: TransportKind,
        serial: Option<&str>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let connect_fut = TcpStream::connect(addr);
        let accept_fut = listener.accept();
        let (client_res, server_res) = tokio::join!(connect_fut, accept_fut);
        let mut client_stream = client_res.unwrap();
        let (server_stream, remote_addr) = server_res.unwrap();

        let disconnect = CancellationToken::new();
        let meta = ConnectionMeta {
            adb_pairing: false,
            wired_usb: false,
            transport: transport.clone(),
            serial: serial.map(str::to_string),
            remote_addr: Some(remote_addr.to_string()),
        };
        let inbound = into_tcp_frame_connection(server_stream, meta, disconnect.clone());
        hub.accept_connection(inbound).await.unwrap();

        let hello = HelloHeader {
            peer_id: peer_id.to_string(),
            device_id: "dev-test".to_string(),
            package_name: package_name.to_string(),
            app_name: package_name.to_string(),
            process_name: package_name.to_string(),
            pid: 1234,
            platform: "android".to_string(),
            model: "Pixel 8".to_string(),
            manufacturer: "Google".to_string(),
            os_version: "14".to_string(),
            transport,
            sdk_version: "0.1.0".to_string(),
            session_id: String::new(),
            caps: Vec::new(),
            last_rx_seq: 0,
            stream_rx_seqs: Default::default(),
        };
        let hello_frame =
            Frame::with_json_header(FrameType::Hello, &hello, Bytes::new()).unwrap();
        write_frame(&mut client_stream, &hello_frame).await.unwrap();

        let ack_frame = read_frame(&mut client_stream, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .unwrap()
            .expect("expected HELLO_ACK");
        assert_eq!(ack_frame.frame_type, FrameType::HelloAck);
        let ack: HelloAckHeader = ack_frame.parse_header().unwrap();
        assert_eq!(ack.accepted_peer_id, peer_id);

        Self {
            stream: client_stream,
            peer_id: peer_id.to_string(),
            disconnect,
        }
    }

    async fn send_frame(&mut self, frame: &Frame) {
        write_frame(&mut self.stream, frame).await.unwrap();
    }

    async fn recv_frame(&mut self) -> Frame {
        tokio::time::timeout(
            Duration::from_secs(2),
            read_frame(&mut self.stream, DEFAULT_MAX_PAYLOAD_LEN),
        )
        .await
        .expect("timed out reading frame")
        .unwrap()
        .expect("unexpected EOF")
    }

    /// Reads frames until a non-`PEER_LIST` frame arrives.
    async fn recv_non_peer_list(&mut self) -> Frame {
        loop {
            let f = self.recv_frame().await;
            if f.frame_type != FrameType::PeerList {
                return f;
            }
        }
    }
}

#[tokio::test]
async fn channel_targets_one_device_a_subset_or_everyone() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let chat = hub.channel("chat");
    assert_eq!(chat.broadcast("empty").await.unwrap(), 0);

    let mut a = MockPeerClient::connect(&hub, "a", "chat", TransportKind::Lan, None).await;
    let mut b = MockPeerClient::connect(&hub, "b", "chat", TransportKind::Lan, None).await;
    assert_eq!(chat.send_to("a", "one").await.unwrap(), 1);
    assert_eq!(chat.send_to(["a", "b", "a"], "two").await.unwrap(), 2);
    assert_eq!(chat.broadcast("all").await.unwrap(), 2);
    assert_eq!(a.recv_non_peer_list().await.payload, "one");
    for peer in [&mut a, &mut b] {
        assert_eq!(peer.recv_non_peer_list().await.payload, "two");
        let all = peer.recv_non_peer_list().await;
        assert_eq!(all.payload, "all");
        let route: RouteHeader = all.parse_header().unwrap();
        assert_eq!(route.ch, "chat");
        assert_eq!(route.dst, PEER_BROADCAST);
    }
    assert!(matches!(
        chat.request_to(PEER_BROADCAST, "ping", Duration::from_secs(1)).await,
        Err(ConnektError::InvalidArgument(_))
    ));
    hub.shutdown();
}

#[tokio::test]
async fn multi_app_bidirectional_send_request_and_heartbeat() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig::default())
        .start()
        .await
        .unwrap();

    // Register PC message & request handlers.
    let (msg_tx, mut msg_rx) = mpsc::channel(8);
    hub.on_message("log", move |msg| {
        let _ = msg_tx.try_send(msg);
    })
    .await;

    hub.on_request("echo", |req| async move {
        let mut resp = b"pc-echo:".to_vec();
        resp.extend_from_slice(&req.payload);
        Ok(Bytes::from(resp))
    })
    .await;

    // Two apps on the SAME USB phone connect concurrently.
    let mut app1 = MockPeerClient::connect(
        &hub,
        "p1/com.demo.shop",
        "com.demo.shop",
        TransportKind::Adb,
        Some("USB-AAA"),
    )
    .await;
    let mut app2 = MockPeerClient::connect(
        &hub,
        "p1/com.demo.chat",
        "com.demo.chat",
        TransportKind::Adb,
        Some("USB-AAA"),
    )
    .await;

    // Wait briefly for both registrations and check PeerList snapshot.
    let peers = hub.list_peers().await;
    assert_eq!(peers.len(), 2);
    assert!(peers.iter().all(|p| p.serial.as_deref() == Some("USB-AAA")));

    // 1. Heartbeat PING -> PONG.
    app1.send_frame(&Frame::new(FrameType::Ping)).await;
    let pong = app1.recv_non_peer_list().await;
    assert_eq!(pong.frame_type, FrameType::Pong);

    // 2. Peer -> PC unidirectional DATA.
    let data_hdr = RouteHeader {
        src: "spoofed".into(), // Hub must overwrite this with authenticated peer_id.
        dst: PEER_PC.into(),
        dsts: Vec::new(),
        ch: "log".into(),
        meta: Default::default(),
        err_code: None,
        err_msg: None,
    };
    let data_frame =
        Frame::with_json_header(FrameType::Data, &data_hdr, Bytes::from_static(b"line1")).unwrap();
    app1.send_frame(&data_frame).await;

    let received = tokio::time::timeout(Duration::from_secs(2), msg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received.src, "p1/com.demo.shop");
    assert_eq!(received.channel, "log");
    assert_eq!(received.payload, Bytes::from_static(b"line1"));

    // 3. Peer -> PC REQ/RESP (handled & unhandled).
    let req_hdr = RouteHeader {
        src: app1.peer_id.clone(),
        dst: PEER_PC.into(),
        dsts: Vec::new(),
        ch: "echo".into(),
        meta: Default::default(),
        err_code: None,
        err_msg: None,
    };
    app1.send_frame(
        &Frame::with_json_header(FrameType::Req, &req_hdr, Bytes::from_static(b"hi"))
            .unwrap()
            .with_req_id(7),
    )
    .await;
    let resp = app1.recv_non_peer_list().await;
    assert_eq!(resp.frame_type, FrameType::Resp);
    assert_eq!(resp.req_id, 7);
    assert!(!resp.is_error());
    assert_eq!(resp.payload, Bytes::from_static(b"pc-echo:hi"));

    let missing_hdr = RouteHeader {
        src: app1.peer_id.clone(),
        dst: PEER_PC.into(),
        dsts: Vec::new(),
        ch: "unknown_ch".into(),
        meta: Default::default(),
        err_code: None,
        err_msg: None,
    };
    app1.send_frame(
        &Frame::with_json_header(FrameType::Req, &missing_hdr, Bytes::new())
            .unwrap()
            .with_req_id(8),
    )
    .await;
    let err_resp = app1.recv_non_peer_list().await;
    assert_eq!(err_resp.frame_type, FrameType::Resp);
    assert_eq!(err_resp.req_id, 8);
    assert!(err_resp.is_error());
    let err_hdr: RouteHeader = err_resp.parse_header().unwrap();
    assert_eq!(err_hdr.err_code, Some(ErrorCode::NoHandler));

    // 4. PC -> Peer REQ/RESP.
    let hub_clone = hub.clone();
    let req_task = tokio::spawn(async move {
        hub_clone
            .request_to(
                "p1/com.demo.chat",
                "layout",
                Bytes::from_static(b"dump"),
                Duration::from_secs(2),
            )
            .await
    });

    let incoming_req = app2.recv_non_peer_list().await;
    assert_eq!(incoming_req.frame_type, FrameType::Req);
    let in_hdr: RouteHeader = incoming_req.parse_header().unwrap();
    assert_eq!(in_hdr.src, PEER_PC);
    assert_eq!(in_hdr.ch, "layout");
    assert_eq!(incoming_req.payload, Bytes::from_static(b"dump"));

    let reply_hdr = RouteHeader {
        src: app2.peer_id.clone(),
        dst: PEER_PC.into(),
        dsts: Vec::new(),
        ch: "layout".into(),
        meta: Default::default(),
        err_code: None,
        err_msg: None,
    };
    app2.send_frame(
        &Frame::with_json_header(FrameType::Resp, &reply_hdr, Bytes::from_static(b"<tree/>"))
            .unwrap()
            .with_req_id(incoming_req.req_id),
    )
    .await;

    let pc_result = req_task.await.unwrap().unwrap();
    assert_eq!(pc_result, Bytes::from_static(b"<tree/>"));

    hub.shutdown();
}

#[tokio::test]
async fn peer_to_peer_concurrent_requests_avoid_req_id_collision_and_broadcast() {
    let hub = ConnektHub::builder().start().await.unwrap();

    let mut app_a = MockPeerClient::connect(
        &hub,
        "devA/app",
        "com.a",
        TransportKind::Adb,
        Some("AAA"),
    )
    .await;
    let mut app_b = MockPeerClient::connect(
        &hub,
        "devB/app",
        "com.b",
        TransportKind::Lan,
        None,
    )
    .await;
    let mut app_c = MockPeerClient::connect(
        &hub,
        "devC/app",
        "com.c",
        TransportKind::Adb,
        Some("CCC"),
    )
    .await;

    // Both App A and App C send REQ with the EXACT SAME req_id = 1 to App B concurrently.
    let req_a = Frame::with_json_header(
        FrameType::Req,
        &RouteHeader {
            src: app_a.peer_id.clone(),
            dst: app_b.peer_id.clone(),
            dsts: Vec::new(),
            ch: "rpc".into(),
            meta: Default::default(),
        err_code: None,
            err_msg: None,
        },
        Bytes::from_static(b"from-A"),
    )
    .unwrap()
    .with_req_id(1);

    let req_c = Frame::with_json_header(
        FrameType::Req,
        &RouteHeader {
            src: app_c.peer_id.clone(),
            dst: app_b.peer_id.clone(),
            dsts: Vec::new(),
            ch: "rpc".into(),
            meta: Default::default(),
        err_code: None,
            err_msg: None,
        },
        Bytes::from_static(b"from-C"),
    )
    .unwrap()
    .with_req_id(1);

    app_a.send_frame(&req_a).await;
    app_c.send_frame(&req_c).await;

    // App B receives both requests with distinct hub-assigned req_ids and replies to each.
    let r1 = app_b.recv_non_peer_list().await;
    let r2 = app_b.recv_non_peer_list().await;
    assert_ne!(r1.req_id, r2.req_id);

    for r in [r1, r2] {
        let hdr: RouteHeader = r.parse_header().unwrap();
        let mut body = b"reply-to:".to_vec();
        body.extend_from_slice(&r.payload);
        let resp = Frame::with_json_header(
            FrameType::Resp,
            &RouteHeader {
                src: app_b.peer_id.clone(),
                dst: hdr.src,
                dsts: Vec::new(),
                ch: hdr.ch,
                meta: Default::default(),
        err_code: None,
                err_msg: None,
            },
            Bytes::from(body),
        )
        .unwrap()
        .with_req_id(r.req_id);
        app_b.send_frame(&resp).await;
    }

    // Both App A and App C receive their own matching response with their original req_id = 1.
    let resp_a = app_a.recv_non_peer_list().await;
    assert_eq!(resp_a.req_id, 1);
    assert_eq!(resp_a.payload, Bytes::from_static(b"reply-to:from-A"));

    let resp_c = app_c.recv_non_peer_list().await;
    assert_eq!(resp_c.req_id, 1);
    assert_eq!(resp_c.payload, Bytes::from_static(b"reply-to:from-C"));

    // Request to offline peer returns PEER_OFFLINE immediately.
    let req_offline = Frame::with_json_header(
        FrameType::Req,
        &RouteHeader {
            src: app_a.peer_id.clone(),
            dst: "ghost/app".into(),
            dsts: Vec::new(),
            ch: "rpc".into(),
            meta: Default::default(),
        err_code: None,
            err_msg: None,
        },
        Bytes::new(),
    )
    .unwrap()
    .with_req_id(99);
    app_a.send_frame(&req_offline).await;
    let offline_resp = app_a.recv_non_peer_list().await;
    assert_eq!(offline_resp.req_id, 99);
    assert!(offline_resp.is_error());
    let offline_hdr: RouteHeader = offline_resp.parse_header().unwrap();
    assert_eq!(offline_hdr.err_code, Some(ErrorCode::PeerOffline));

    // Broadcast DATA from App A reaches App B and App C.
    let bcast = Frame::with_json_header(
        FrameType::Data,
        &RouteHeader {
            src: app_a.peer_id.clone(),
            dst: PEER_BROADCAST.into(),
            dsts: Vec::new(),
            ch: "sync".into(),
            meta: Default::default(),
        err_code: None,
            err_msg: None,
        },
        Bytes::from_static(b"all-hands"),
    )
    .unwrap();
    app_a.send_frame(&bcast).await;

    let got_b = app_b.recv_non_peer_list().await;
    let got_c = app_c.recv_non_peer_list().await;
    assert_eq!(got_b.payload, Bytes::from_static(b"all-hands"));
    assert_eq!(got_c.payload, Bytes::from_static(b"all-hands"));

    hub.shutdown();
}

#[tokio::test]
async fn multi_link_merge_prefers_adb_and_fails_over_to_lan() {
    let hub = ConnektHub::builder().start().await.unwrap();

    // Same peer_id connects over LAN first; drain its initial PEER_LIST.
    let mut lan_link = MockPeerClient::connect(
        &hub,
        "p1/com.demo.app",
        "com.demo.app",
        TransportKind::Lan,
        None,
    )
    .await;
    let initial_list = lan_link.recv_frame().await;
    assert_eq!(initial_list.frame_type, FrameType::PeerList);
    let initial_peers: PeerListHeader = initial_list.parse_header().unwrap();
    assert_eq!(initial_peers.peers.len(), 1);
    assert_eq!(initial_peers.peers[0].active_transport, TransportKind::Lan);
    assert_eq!(initial_peers.peers[0].serial, None);

    // Then the same peer connects over ADB -> merged and ADB becomes the active transport.
    let mut adb_link = MockPeerClient::connect(
        &hub,
        "p1/com.demo.app",
        "com.demo.app",
        TransportKind::Adb,
        Some("USB-999"),
    )
    .await;

    let peers = hub.list_peers().await;
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].active_transport, TransportKind::Adb);
    assert_eq!(
        peers[0].transports,
        vec![TransportKind::Adb, TransportKind::Lan]
    );
    assert_eq!(peers[0].serial.as_deref(), Some("USB-999"));

    // ADB link (now active) receives the merged PEER_LIST snapshot.
    let merged_list = adb_link.recv_frame().await;
    assert_eq!(merged_list.frame_type, FrameType::PeerList);
    let merged_peers: PeerListHeader = merged_list.parse_header().unwrap();
    assert_eq!(merged_peers.peers[0].active_transport, TransportKind::Adb);
    assert_eq!(merged_peers.peers[0].serial.as_deref(), Some("USB-999"));

    // Send from PC -> must travel over ADB (higher priority).
    hub.send_to("p1/com.demo.app", "test", Bytes::from_static(b"via-adb"))
        .await
        .unwrap();
    let on_adb = adb_link.recv_non_peer_list().await;
    assert_eq!(on_adb.payload, Bytes::from_static(b"via-adb"));

    // Simulate USB unplug -> ADB link disconnects; peer remains online on LAN with serial kept.
    adb_link.disconnect.cancel();
    drop(adb_link);

    // LAN link becomes active again and receives the failover PEER_LIST with remembered serial.
    let failover_list = lan_link.recv_frame().await;
    assert_eq!(failover_list.frame_type, FrameType::PeerList);
    let failover_peers: PeerListHeader = failover_list.parse_header().unwrap();
    assert_eq!(failover_peers.peers.len(), 1);
    assert_eq!(failover_peers.peers[0].active_transport, TransportKind::Lan);
    assert_eq!(failover_peers.peers[0].serial.as_deref(), Some("USB-999"));

    // Subsequent PC send seamlessly travels over LAN.
    hub.send_to("p1/com.demo.app", "test", Bytes::from_static(b"via-lan"))
        .await
        .unwrap();
    let on_lan = lan_link.recv_non_peer_list().await;
    assert_eq!(on_lan.payload, Bytes::from_static(b"via-lan"));

    // Request to offline peer returns PeerOffline error.
    let err = hub
        .request_to("missing", "ch", Bytes::new(), Duration::from_millis(200))
        .await
        .unwrap_err();
    assert!(matches!(err, ConnektError::PeerOffline(_)));

    hub.shutdown();
}

#[tokio::test]
async fn handshake_validation_timeouts_and_same_transport_replacement() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            handshake_timeout: Duration::from_millis(150),
            idle_timeout: Duration::from_millis(400),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    // 1. Silent connection gets closed on handshake timeout.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client_res, server_res) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut silent = client_res.unwrap();
        let (server, _) = server_res.unwrap();
        hub.accept_connection(into_tcp_frame_connection(
            server,
            ConnectionMeta {
                adb_pairing: false,
                wired_usb: false,
                transport: TransportKind::Adb,
                serial: Some("S1".into()),
                remote_addr: None,
            },
            CancellationToken::new(),
        ))
        .await
        .unwrap();

        let eof = tokio::time::timeout(
            Duration::from_secs(1),
            read_frame(&mut silent, DEFAULT_MAX_PAYLOAD_LEN),
        )
        .await
        .expect("silent client should be closed promptly")
        .unwrap();
        assert!(eof.is_none());
    }

    // 2. Non-HELLO first frame is rejected immediately.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client_res, server_res) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut bad = client_res.unwrap();
        let (server, _) = server_res.unwrap();
        hub.accept_connection(into_tcp_frame_connection(
            server,
            ConnectionMeta {
                adb_pairing: false,
                wired_usb: false,
                transport: TransportKind::Lan,
                serial: None,
                remote_addr: None,
            },
            CancellationToken::new(),
        ))
        .await
        .unwrap();

        write_frame(&mut bad, &Frame::new(FrameType::Ping))
            .await
            .unwrap();
        let eof = tokio::time::timeout(
            Duration::from_secs(1),
            read_frame(&mut bad, DEFAULT_MAX_PAYLOAD_LEN),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(eof.is_none());
    }

    // 3. Reserved peer_id ("pc") is rejected on HELLO.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client_res, server_res) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let mut bad = client_res.unwrap();
        let (server, _) = server_res.unwrap();
        hub.accept_connection(into_tcp_frame_connection(
            server,
            ConnectionMeta {
                adb_pairing: false,
                wired_usb: false,
                transport: TransportKind::Lan,
                serial: None,
                remote_addr: None,
            },
            CancellationToken::new(),
        ))
        .await
        .unwrap();

        let bad_hello = HelloHeader {
            peer_id: PEER_PC.into(),
            device_id: "d".into(),
            package_name: "p".into(),
            app_name: "a".into(),
            process_name: "p".into(),
            pid: 1,
            platform: "android".into(),
            model: "m".into(),
            manufacturer: "m".into(),
            os_version: "14".into(),
            transport: TransportKind::Lan,
            sdk_version: "0.1.0".into(),
            session_id: String::new(),
            caps: Vec::new(),
            last_rx_seq: 0,
            stream_rx_seqs: Default::default(),
        };
        write_frame(
            &mut bad,
            &Frame::with_json_header(FrameType::Hello, &bad_hello, Bytes::new()).unwrap(),
        )
        .await
        .unwrap();
        let eof = tokio::time::timeout(
            Duration::from_secs(1),
            read_frame(&mut bad, DEFAULT_MAX_PAYLOAD_LEN),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(eof.is_none());
    }

    // 4. Same-transport reconnect smoothly replaces the old connection without removing the new link.
    let mut old_link =
        MockPeerClient::connect(&hub, "p1/app", "com.app", TransportKind::Adb, Some("S1")).await;
    let mut new_link =
        MockPeerClient::connect(&hub, "p1/app", "com.app", TransportKind::Adb, Some("S1")).await;

    // Old link should be closed by the hub.
    let _ = tokio::time::timeout(Duration::from_secs(1), async {
        while read_frame(&mut old_link.stream, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .ok()
            .flatten()
            .is_some()
        {}
    })
    .await;

    assert_eq!(hub.peer_count().await, 1);
    hub.send_to("p1/app", "ch", Bytes::from_static(b"to-new-link"))
        .await
        .unwrap();
    let got = new_link.recv_non_peer_list().await;
    assert_eq!(got.payload, Bytes::from_static(b"to-new-link"));

    // 5. Idle timeout eventually drops silent peer connection.
    let eof = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match read_frame(&mut new_link.stream, DEFAULT_MAX_PAYLOAD_LEN).await {
                Ok(Some(_)) => continue,
                _ => break,
            }
        }
    })
    .await;
    assert!(eof.is_ok(), "idle peer should be disconnected after idle_timeout");

    hub.shutdown();
}

#[tokio::test]
async fn in_flight_requests_fail_fast_on_disconnect_timeout_and_invalid_req() {
    let hub = ConnektHub::builder().start().await.unwrap();

    // Register a fallback request handler and test dynamic handler removal.
    hub.on_request("temp", |_| async { Ok(Bytes::from_static(b"primary")) })
        .await;
    hub.set_fallback_request_handler(|req| async move {
        let mut out = b"fallback:".to_vec();
        out.extend_from_slice(req.channel.as_bytes());
        Ok(Bytes::from(out))
    })
    .await;

    let mut peer_a =
        MockPeerClient::connect(&hub, "a/app", "com.a", TransportKind::Adb, Some("A")).await;
    let mut peer_b =
        MockPeerClient::connect(&hub, "b/app", "com.b", TransportKind::Adb, Some("B")).await;

    // Primary handler works, then after removal fallback handler takes over.
    let req1 = Frame::with_json_header(
        FrameType::Req,
        &RouteHeader {
            src: peer_a.peer_id.clone(),
            dst: PEER_PC.into(),
            dsts: Vec::new(),
            ch: "temp".into(),
            meta: Default::default(),
        err_code: None,
            err_msg: None,
        },
        Bytes::new(),
    )
    .unwrap()
    .with_req_id(1);
    peer_a.send_frame(&req1).await;
    assert_eq!(
        peer_a.recv_non_peer_list().await.payload,
        Bytes::from_static(b"primary")
    );

    assert!(hub.remove_request_handler("temp").await);
    peer_a.send_frame(&req1.with_req_id(2)).await;
    assert_eq!(
        peer_a.recv_non_peer_list().await.payload,
        Bytes::from_static(b"fallback:temp")
    );

    // REQ with req_id == 0 or dst == "*" returns INVALID_REQUEST.
    let zero_req = Frame::with_json_header(
        FrameType::Req,
        &RouteHeader {
            src: peer_a.peer_id.clone(),
            dst: PEER_PC.into(),
            dsts: Vec::new(),
            ch: "temp".into(),
            meta: Default::default(),
        err_code: None,
            err_msg: None,
        },
        Bytes::new(),
    )
    .unwrap()
    .with_req_id(0);
    peer_a.send_frame(&zero_req).await;
    let zero_resp = peer_a.recv_non_peer_list().await;
    assert!(zero_resp.is_error());
    assert_eq!(
        zero_resp.parse_header::<RouteHeader>().unwrap().err_code,
        Some(ErrorCode::InvalidRequest)
    );

    // PC -> Peer request timeout returns ConnektError::Timeout.
    let timeout_err = hub
        .request_to("b/app", "slow", Bytes::new(), Duration::from_millis(80))
        .await
        .unwrap_err();
    assert!(matches!(timeout_err, ConnektError::Timeout(_)));
    let _ = peer_b.recv_non_peer_list().await; // drain the timed-out REQ on peer_b

    // In-flight PC -> Peer B AND Peer A -> Peer B requests fail FAST when Peer B disconnects!
    let hub_clone = hub.clone();
    let pc_req_task = tokio::spawn(async move {
        hub_clone
            .request_to("b/app", "hang", Bytes::new(), Duration::from_secs(15))
            .await
    });

    let fwd_req = Frame::with_json_header(
        FrameType::Req,
        &RouteHeader {
            src: peer_a.peer_id.clone(),
            dst: peer_b.peer_id.clone(),
            dsts: Vec::new(),
            ch: "hang".into(),
            meta: Default::default(),
        err_code: None,
            err_msg: None,
        },
        Bytes::from_static(b"ping"),
    )
    .unwrap()
    .with_req_id(55);
    peer_a.send_frame(&fwd_req).await;

    // Wait until Peer B has received both requests, then kill Peer B without replying.
    let _ = peer_b.recv_non_peer_list().await;
    let _ = peer_b.recv_non_peer_list().await;
    peer_b.disconnect.cancel();
    drop(peer_b);

    // PC caller fails fast (< 1s, NOT 15s!) with PeerOffline.
    let pc_res = tokio::time::timeout(Duration::from_secs(1), pc_req_task)
        .await
        .expect("PC request should fail fast on peer disconnect")
        .unwrap();
    assert!(matches!(pc_res, Err(ConnektError::PeerOffline(_))));

    // Peer A also receives immediate PEER_OFFLINE error RESP for req_id = 55.
    let peer_a_resp = peer_a.recv_non_peer_list().await;
    assert_eq!(peer_a_resp.req_id, 55);
    assert!(peer_a_resp.is_error());
    assert_eq!(
        peer_a_resp.parse_header::<RouteHeader>().unwrap().err_code,
        Some(ErrorCode::PeerOffline)
    );

    hub.shutdown();
}

#[tokio::test]
async fn embedded_lan_listener_is_reserved_before_start_reports_success() {
    let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = taken.local_addr().unwrap();
    let config = connekt_hub::LanWsConfig {
        listen_addr: addr.to_string(),
        enable_udp_discovery: false,
        ..Default::default()
    };
    let result = ConnektHub::builder()
        .with_lan_ws(config.clone())
        .start()
        .await;
    assert!(
        matches!(result, Err(ConnektError::Io(e)) if e.kind() == std::io::ErrorKind::AddrInUse)
    );
    drop(taken);
    let hub = ConnektHub::builder()
        .with_lan_ws(config)
        .start()
        .await
        .unwrap();
    // Connect immediately, without a sleep or probing loop.
    TcpStream::connect(addr).await.unwrap();
    hub.shutdown_and_wait(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn synchronous_message_handler_preserves_order_without_blocking_rpc() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let (started, mut running) = mpsc::channel(2);
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    hub.on_message("slow", move |msg| {
        let _ = started.try_send(msg.payload.clone());
        if msg.payload == "first" {
            let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(3));
        }
    })
    .await;
    hub.on_request("echo", |req| async move { Ok(req.payload) })
        .await;
    let mut peer = MockPeerClient::connect(&hub, "p/slow", "slow", TransportKind::Lan, None).await;
    let frame = |kind, channel: &str, payload: &'static str| {
        Frame::with_json_header(
            kind,
            &RouteHeader {
                dst: PEER_PC.into(),
                ch: channel.into(),
                ..Default::default()
            },
            Bytes::from_static(payload.as_bytes()),
        )
        .unwrap()
    };
    peer.send_frame(&frame(FrameType::Data, "slow", "first"))
        .await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), running.recv())
            .await
            .unwrap()
            .unwrap(),
        "first"
    );
    peer.send_frame(&frame(FrameType::Data, "slow", "second"))
        .await;
    peer.send_frame(&frame(FrameType::Req, "echo", "ready").with_req_id(42))
        .await;
    let reply = peer.recv_non_peer_list().await;
    assert_eq!(reply.frame_type, FrameType::Resp);
    assert_eq!(reply.payload, "ready");
    assert!(
        running.try_recv().is_err(),
        "second callback must wait for the first"
    );
    release.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), running.recv())
            .await
            .unwrap()
            .unwrap(),
        "second"
    );
    hub.shutdown();
}
