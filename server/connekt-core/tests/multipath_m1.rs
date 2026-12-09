use bytes::Bytes;
use connekt_hub::protocol::{
    read_frame, write_frame, Frame, FrameType, HelloAckHeader, HelloHeader, RouteHeader,
    TransportKind, CAP_MULTIPATH_V1, CAP_PARALLEL_LINKS, CAP_RELIABLE_FAILOVER,
    DEFAULT_MAX_PAYLOAD_LEN, PEER_PC,
};
use connekt_hub::transport::{
    ConnectionMeta, FrameReader, FrameWriter, InboundConnection, StreamFrameReader,
    StreamFrameWriter,
};
use connekt_hub::{ConnektHub, HubConfig};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::DuplexStream;
use tokio_util::sync::CancellationToken;

struct MultipathMockLink {
    stream: DuplexStream,
    disconnect: CancellationToken,
    ack: HelloAckHeader,
}

async fn connect_multipath_link(
    hub: &ConnektHub,
    peer_id: &str,
    session_id: &str,
    transport: TransportKind,
    last_rx_seq: u64,
    stream_rx_seqs: BTreeMap<u32, u64>,
) -> MultipathMockLink {
    let (mut client_side, server_side) = tokio::io::duplex(512 * 1024);
    let (rh, wh) = tokio::io::split(server_side);
    let disconnect = CancellationToken::new();
    let conn = InboundConnection {
        meta: ConnectionMeta {
            adb_pairing: false,
            wired_usb: transport.is_usb(),
            transport: transport.clone(),
            remote_addr: Some(format!("mock-{}", transport.as_str())),
            serial: transport.is_usb().then(|| format!("SER-{peer_id}")),
        },
        reader: Box::new(StreamFrameReader::new(rh, DEFAULT_MAX_PAYLOAD_LEN, None))
            as Box<dyn FrameReader>,
        writer: Box::new(StreamFrameWriter::new(wh)) as Box<dyn FrameWriter>,
        disconnect: disconnect.clone(),
    };
    hub.accept_connection(conn).await.expect("accept conn");

    let hello = HelloHeader {
        peer_id: peer_id.to_string(),
        device_id: format!("dev-{peer_id}"),
        package_name: format!("com.test.{peer_id}"),
        app_name: format!("App {peer_id}"),
        process_name: format!("com.test.{peer_id}"),
        pid: 777,
        platform: "android".into(),
        model: "Pixel 9".into(),
        manufacturer: "Google".into(),
        os_version: "15".into(),
        transport,
        sdk_version: "0.3.0".into(),
        session_id: session_id.to_string(),
        caps: vec![
            CAP_RELIABLE_FAILOVER.to_string(),
            CAP_PARALLEL_LINKS.to_string(),
            CAP_MULTIPATH_V1.to_string(),
        ],
        last_rx_seq,
        stream_rx_seqs,
    };
    let hello_frame =
        Frame::with_json_header(FrameType::Hello, &hello, Bytes::new()).expect("encode hello");
    write_frame(&mut client_side, &hello_frame)
        .await
        .expect("send hello");

    let ack_frame = read_frame(&mut client_side, DEFAULT_MAX_PAYLOAD_LEN)
        .await
        .expect("read ack")
        .expect("HELLO_ACK frame");
    assert_eq!(ack_frame.frame_type, FrameType::HelloAck);
    let ack: HelloAckHeader = ack_frame.parse_header().expect("parse HELLO_ACK");
    assert!(ack.caps.iter().any(|c| c == CAP_MULTIPATH_V1));
    MultipathMockLink {
        stream: client_side,
        disconnect,
        ack,
    }
}

#[tokio::test]
async fn multipath_v1_negotiates_paths_probes_rtt_and_deduplicates_req() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig::default())
        .start()
        .await
        .expect("start hub");

    let req_hits = Arc::new(AtomicUsize::new(0));
    let req_hits_clone = req_hits.clone();
    let _req_sub = hub
        .channel("echo")
        .on_request(move |req| {
            let hits = req_hits_clone.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                Ok(Bytes::from(format!("ok:{}", String::from_utf8_lossy(&req.payload))))
            }
        })
        .await;

    let mut usb = connect_multipath_link(
        &hub,
        "mp/app",
        "sess-mp-1",
        TransportKind::Adb,
        0,
        BTreeMap::new(),
    )
    .await;
    assert!(!usb.ack.resumed);

    let mut lan = connect_multipath_link(
        &hub,
        "mp/app",
        "sess-mp-1",
        TransportKind::Lan,
        0,
        BTreeMap::new(),
    )
    .await;
    assert!(lan.ack.resumed);

    // PeerInfo.connection.paths must report both active paths with physical groups.
    let peer = hub.get_peer("mp/app").await.expect("peer online");
    assert_eq!(peer.connection.paths.len(), 2);
    assert!(peer
        .connection
        .paths
        .iter()
        .any(|p| p.transport == TransportKind::Adb && p.group == "usb" && p.healthy));
    assert!(peer
        .connection
        .paths
        .iter()
        .any(|p| p.transport == TransportKind::Lan && p.group == "lan" && p.healthy));

    // Send a REQ twice with the same req_id (simulating duplicate delivery): handler runs ONCE.
    let route = RouteHeader {
        src: "mp/app".into(),
        dst: PEER_PC.into(),
        dsts: Vec::new(),
        ch: "echo".into(),
        meta: BTreeMap::new(),
        err_code: None,
        err_msg: None,
    };
    let req1 = Frame::with_json_header(FrameType::Req, &route, Bytes::from_static(b"hello"))
        .unwrap()
        .with_req_id(99)
        .with_seq(1);
    let req2 = Frame::with_json_header(FrameType::Req, &route, Bytes::from_static(b"hello"))
        .unwrap()
        .with_req_id(99)
        .with_seq(2);
    write_frame(&mut usb.stream, &req1).await.unwrap();
    write_frame(&mut lan.stream, &req2).await.unwrap();

    // Read RESP (and echo any PING probe back to test RTT telemetry).
    let mut got_resp = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !got_resp && tokio::time::Instant::now() < deadline {
        tokio::select! {
            res = read_frame(&mut usb.stream, DEFAULT_MAX_PAYLOAD_LEN) => {
                if let Ok(Some(f)) = res {
                    match f.frame_type {
                        FrameType::Resp if f.req_id == 99 => {
                            assert_eq!(&f.payload[..], b"ok:hello");
                            got_resp = true;
                        }
                        FrameType::Ping => {
                            let pong = Frame { payload: f.payload, ..Frame::new(FrameType::Pong) };
                            let _ = write_frame(&mut usb.stream, &pong).await;
                        }
                        _ => {}
                    }
                }
            }
            res = read_frame(&mut lan.stream, DEFAULT_MAX_PAYLOAD_LEN) => {
                if let Ok(Some(f)) = res {
                    match f.frame_type {
                        FrameType::Resp if f.req_id == 99 => {
                            assert_eq!(&f.payload[..], b"ok:hello");
                            got_resp = true;
                        }
                        FrameType::Ping => {
                            let pong = Frame { payload: f.payload, ..Frame::new(FrameType::Pong) };
                            let _ = write_frame(&mut lan.stream, &pong).await;
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    assert!(got_resp, "expected RESP for REQ 99");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(req_hits.load(Ordering::SeqCst), 1, "duplicate REQ must be deduplicated");

    hub.shutdown();
}

#[tokio::test]
async fn multipath_v1_stream_failover_and_lane0_isolation() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            ack_stall_timeout: Duration::from_millis(300),
            ..Default::default()
        })
        .start()
        .await
        .expect("start hub");

    let mut usb = connect_multipath_link(
        &hub,
        "mp2/app",
        "sess-mp-2",
        TransportKind::Adb,
        0,
        BTreeMap::new(),
    )
    .await;
    let mut lan = connect_multipath_link(
        &hub,
        "mp2/app",
        "sess-mp-2",
        TransportKind::Lan,
        0,
        BTreeMap::new(),
    )
    .await;

    // Open a stream from PC -> mobile and write 4 chunks + close, then drop USB immediately!
    let stream = hub
        .channel("video")
        .open_stream("mp2/app", BTreeMap::new())
        .await
        .expect("open stream");
    let expected: Vec<u8> = (0..(4 * 32 * 1024)).map(|i| (i % 251) as u8).collect();
    for chunk in expected.chunks(32 * 1024) {
        stream.write(Bytes::copy_from_slice(chunk)).await.unwrap();
    }
    let _ = stream.close().await;

    // Send a Lane 0 DATA frame at the same time.
    hub.channel("ctrl")
        .send_to("mp2/app", Bytes::from_static(b"lane0-msg"))
        .await
        .unwrap();

    // Read the first frame on USB (do NOT ACK), then abruptly drop USB!
    let mut stream_received: BTreeMap<u64, Frame> = BTreeMap::new();
    let mut lane0_received: Option<Bytes> = None;
    let mut target_stream_id: Option<u32> = None;

    let first_usb = tokio::time::timeout(
        Duration::from_secs(2),
        read_frame(&mut usb.stream, DEFAULT_MAX_PAYLOAD_LEN),
    )
    .await
    .unwrap()
    .unwrap();
    if let Some(f) = first_usb {
        match f.frame_type {
            FrameType::StreamOpen | FrameType::StreamChunk | FrameType::StreamClose => {
                target_stream_id = Some(f.stream_id);
                stream_received.insert(f.seq, f);
            }
            FrameType::Data => lane0_received = Some(f.payload),
            _ => {}
        }
    }

    // Abruptly disconnect USB! All unacked stream & Lane 0 frames must replay onto LAN.
    usb.disconnect.cancel();
    drop(usb.stream);

    let mut saw_stream_close = stream_received
        .values()
        .any(|f| f.frame_type == FrameType::StreamClose);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while (!saw_stream_close || lane0_received.is_none()) && tokio::time::Instant::now() < deadline {
        if let Ok(Ok(Some(f))) = tokio::time::timeout(
            Duration::from_millis(500),
            read_frame(&mut lan.stream, DEFAULT_MAX_PAYLOAD_LEN),
        )
        .await
        {
            match f.frame_type {
                FrameType::StreamOpen | FrameType::StreamChunk | FrameType::StreamClose => {
                    target_stream_id = Some(f.stream_id);
                    if f.frame_type == FrameType::StreamClose {
                        saw_stream_close = true;
                    }
                    stream_received.entry(f.seq).or_insert(f);
                }
                FrameType::Data => {
                    lane0_received = Some(f.payload);
                }
                _ => {}
            }
        }
    }

    assert!(saw_stream_close, "stream must complete over LAN after USB drop");
    assert_eq!(lane0_received, Some(Bytes::from_static(b"lane0-msg")));
    assert!(target_stream_id.is_some());

    // Reassemble stream in seq order and verify exact byte-for-byte integrity!
    let mut reassembled = Vec::new();
    for frame in stream_received.values() {
        if frame.frame_type == FrameType::StreamChunk {
            reassembled.extend_from_slice(&frame.payload);
        }
    }
    assert_eq!(reassembled, expected);

    // Send domain-scoped ACK for the closed stream and Lane 0.
    let sid = target_stream_id.unwrap();
    let max_stream_seq = *stream_received.keys().max().unwrap();
    write_frame(&mut lan.stream, &Frame::ack_for_stream(sid, max_stream_seq))
        .await
        .unwrap();
    write_frame(&mut lan.stream, &Frame::ack_for_stream(0, 1))
        .await
        .unwrap();

    // PeerInfo.connection.paths must now show only the surviving LAN path.
    tokio::time::sleep(Duration::from_millis(80)).await;
    let peer = hub.get_peer("mp2/app").await.expect("peer still online on LAN");
    assert_eq!(peer.connection.paths.len(), 1);
    assert_eq!(peer.connection.paths[0].transport, TransportKind::Lan);

    hub.shutdown();
}

#[tokio::test]
async fn saturated_lan_stream_does_not_delay_a_usb_stream_on_the_same_peer() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            ack_stall_timeout: Duration::from_secs(15),
            replay_max_bytes: 4 * 1024 * 1024,
            ..Default::default()
        })
        .start().await.unwrap();
    let peer = "two-streams/app";
    let mut usb = connect_multipath_link(&hub, peer, "two-streams", TransportKind::Adb, 0, BTreeMap::new()).await;
    let _lan = connect_multipath_link(&hub, peer, "two-streams", TransportKind::Lan, 0, BTreeMap::new()).await;
    let pin = |group: &str| BTreeMap::from([("_mp_group".to_owned(), group.to_owned())]);
    let channel = hub.channel("two-streams");
    let slow = channel.open_stream(peer, pin("lan")).await.unwrap();
    let fast = channel.open_stream(peer, pin("usb")).await.unwrap();

    // Without draining LAN, fill its 512 KiB socket, the 64-frame writer queue
    // and the four deferred frames. The pending tail and USB still fit at admission.
    let data = Bytes::from(vec![1; 16 * 1024]);
    tokio::time::timeout(Duration::from_secs(3), async {
        for _ in 0..112 {
            slow.write(data.clone()).await.unwrap();
        }
        fast.write(Bytes::from_static(b"ready")).await.unwrap();
        loop {
            let next = read_frame(&mut usb.stream, DEFAULT_MAX_PAYLOAD_LEN).await.unwrap().unwrap();
            if next.frame_type == FrameType::StreamChunk {
                assert_eq!(next.payload.as_ref(), b"ready");
                break;
            }
        }
    }).await.expect("USB must make progress before LAN drains or its watchdog fires");
    hub.shutdown();
}

#[tokio::test]
async fn wifi_rejoins_while_usb_is_downloading_an_open_stream() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let peer = "active-download/app";
    let session = "active-download";
    let mut usb =
        connect_multipath_link(&hub, peer, session, TransportKind::Adb, 0, BTreeMap::new()).await;
    let lan =
        connect_multipath_link(&hub, peer, session, TransportKind::Lan, 0, BTreeMap::new()).await;
    let pin = |group: &str| BTreeMap::from([("_mp_group".to_owned(), group.to_owned())]);
    let channel = hub.channel("download");
    let stream = channel.open_stream(peer, pin("usb")).await.unwrap();
    stream
        .write(Bytes::from_static(b"before reconnect"))
        .await
        .unwrap();
    async fn progress(link: &mut MultipathMockLink) -> Frame {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let frame = read_frame(&mut link.stream, DEFAULT_MAX_PAYLOAD_LEN)
                    .await
                    .unwrap()
                    .unwrap();
                if frame.frame_type == FrameType::StreamChunk {
                    return frame;
                }
            }
        })
        .await
        .expect("stream chunk did not arrive")
    }
    let first = progress(&mut usb).await;
    assert_eq!(first.payload.as_ref(), b"before reconnect");
    lan.disconnect.cancel();
    drop(lan);
    tokio::time::timeout(Duration::from_secs(3), async {
        while hub
            .get_peer(peer)
            .await
            .unwrap()
            .transports
            .contains(&TransportKind::Lan)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Wi-Fi did not disconnect");
    let cursors = BTreeMap::from([(first.stream_id, first.seq)]);
    let mut rejoined =
        connect_multipath_link(&hub, peer, session, TransportKind::Lan, 0, cursors).await;
    assert!(rejoined.ack.resumed);
    stream
        .write(Bytes::from_static(b"after reconnect"))
        .await
        .unwrap();
    let next = progress(&mut usb).await;
    assert_eq!(next.stream_id, first.stream_id);
    assert_eq!(next.payload.as_ref(), b"after reconnect");
    let on_wifi = channel.open_stream(peer, pin("lan")).await.unwrap();
    on_wifi
        .write(Bytes::from_static(b"restored Wi-Fi"))
        .await
        .unwrap();
    assert_eq!(
        progress(&mut rejoined).await.payload.as_ref(),
        b"restored Wi-Fi"
    );
    hub.shutdown();
}

#[test]
fn scoped_ack_decodes_decimal_resume_keys_and_rejects_invalid_ids() {
    use connekt_hub::protocol::messages::AppHeader;
    let mut json = serde_json::json!({
        "app_id":"example","hub_id":"hub","hub_version":"test","accepted_peer_id":"phone",
        "heartbeat_interval_ms":1000,"stream_rx_seqs":{"1073741830":27,"4294967295":2}
    });
    let decode = |value: &serde_json::Value| {
        serde_json::from_slice::<AppHeader<HelloAckHeader>>(&serde_json::to_vec(value).unwrap())
    };
    assert_eq!(
        decode(&json).unwrap().header.stream_rx_seqs,
        BTreeMap::from([(1073741830, 27), (u32::MAX, 2)])
    );
    for bad in ["-1", "4294967296", "invalid"] {
        json["stream_rx_seqs"] = serde_json::json!({bad:1});
        assert!(decode(&json).is_err());
    }
}
