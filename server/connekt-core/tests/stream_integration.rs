use connekt_core::protocol::{read_frame, write_frame, DEFAULT_MAX_PAYLOAD_LEN};
use connekt_core::{
    ConnektError, ConnektHub, ConnectionMeta, ErrorCode, Frame, FrameReader, FrameType, FrameWriter,
    HelloHeader, HubConfig, InboundConnection, RouteHeader, StreamMeta, TransportKind,
    DEFAULT_STREAM_CHUNK_SIZE, PEER_PC,
};
use bytes::Bytes;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio_util::sync::CancellationToken;

struct DuplexReader<R>(R);
struct DuplexWriter<W>(W);

#[async_trait::async_trait]
impl<R: AsyncRead + Unpin + Send + 'static> FrameReader for DuplexReader<R> {
    async fn read_frame(&mut self) -> connekt_core::Result<Option<Frame>> {
        read_frame(&mut self.0, DEFAULT_MAX_PAYLOAD_LEN).await
    }
}

#[async_trait::async_trait]
impl<W: AsyncWrite + Unpin + Send + 'static> FrameWriter for DuplexWriter<W> {
    async fn write_frame(&mut self, frame: &Frame) -> connekt_core::Result<()> {
        write_frame(&mut self.0, frame).await
    }

    async fn close(&mut self) -> connekt_core::Result<()> {
        Ok(())
    }
}

struct MockPeer {
    peer_id: String,
    stream: DuplexStream,
}

impl MockPeer {
    async fn connect(hub: &ConnektHub, peer_id: &str) -> Self {
        let (hub_side, mut client_side) = tokio::io::duplex(256 * 1024);
        let (r, w) = tokio::io::split(hub_side);
        let conn = InboundConnection {
            meta: ConnectionMeta {
                transport: TransportKind::Adb,
                serial: Some(format!("ser-{peer_id}")),
                remote_addr: None,
            },
            reader: Box::new(DuplexReader(r)),
            writer: Box::new(DuplexWriter(w)),
            disconnect: CancellationToken::new(),
        };
        hub.accept_connection(conn).await.expect("accept conn");

        let hello = HelloHeader {
            peer_id: peer_id.to_string(),
            device_id: format!("dev-{peer_id}"),
            package_name: format!("com.test.{peer_id}"),
            app_name: format!("App {peer_id}"),
            process_name: format!("com.test.{peer_id}"),
            pid: 100,
            platform: "android".into(),
            model: "Pixel".into(),
            manufacturer: "Google".into(),
            os_version: "15".into(),
            transport: TransportKind::Adb,
            sdk_version: "0.1.0".into(),
            session_id: String::new(),
            caps: Vec::new(),
            last_rx_seq: 0,
        };
        let hello_frame =
            Frame::with_json_header(FrameType::Hello, &hello, Bytes::new()).expect("hello");
        write_frame(&mut client_side, &hello_frame).await.expect("send hello");

        let ack = read_frame(&mut client_side, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .expect("read ack")
            .expect("ack frame");
        assert_eq!(ack.frame_type, FrameType::HelloAck);

        Self {
            peer_id: peer_id.to_string(),
            stream: client_side,
        }
    }

    async fn write_frame(&mut self, frame: &Frame) {
        write_frame(&mut self.stream, frame)
            .await
            .expect("peer write frame");
    }

    async fn read_non_peerlist(&mut self) -> Frame {
        loop {
            let f = read_frame(&mut self.stream, DEFAULT_MAX_PAYLOAD_LEN)
                .await
                .expect("peer read")
                .expect("unexpected EOF");
            if f.frame_type != FrameType::PeerList {
                return f;
            }
        }
    }

    async fn try_read_non_peerlist(&mut self, wait: Duration) -> Option<Frame> {
        let deadline = Instant::now() + wait;
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return None;
            }
            match tokio::time::timeout(rem, read_frame(&mut self.stream, DEFAULT_MAX_PAYLOAD_LEN)).await {
                Ok(Ok(Some(f))) if f.frame_type == FrameType::PeerList => continue,
                Ok(Ok(Some(f))) => return Some(f),
                _ => return None,
            }
        }
    }
}

fn deterministic_bytes(len: usize, seed: u8) -> Bytes {
    let mut buf = Vec::with_capacity(len);
    let mut x = seed;
    for i in 0..len {
        x = x.wrapping_mul(31).wrapping_add((i & 0xFF) as u8).wrapping_add(17);
        buf.push(x);
    }
    Bytes::from(buf)
}

async fn wait_active_streams_zero(hub: &ConnektHub) {
    for _ in 0..50 {
        if hub.active_stream_count().await == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        hub.active_stream_count().await,
        0,
        "stream table leaked active entries"
    );
}

#[tokio::test]
async fn pc_to_peer_and_peer_to_pc_auto_chunking_meta_and_zero_json_chunks() {
    let hub = ConnektHub::builder().start().await.expect("start hub");
    let mut peer = MockPeer::connect(&hub, "dev1/appA").await;

    // 1. PC -> Peer: 300 KiB payload should auto-slice into 5 chunks (<= 64 KiB) with zero JSON headers.
    let expected_down = deterministic_bytes(300 * 1024, 7);
    let mut meta = StreamMeta::new();
    meta.insert("name".into(), "dump.bin".into());
    meta.insert("mime".into(), "application/octet-stream".into());

    let out = hub
        .channel("files")
        .open_stream("dev1/appA", meta.clone())
        .await
        .expect("open_stream");

    let send_data = expected_down.clone();
    let writer_task = tokio::spawn(async move {
        out.write(send_data).await.expect("write 300 KiB");
        out.close().await.expect("close");
    });

    let open = peer.read_non_peerlist().await;
    assert_eq!(open.frame_type, FrameType::StreamOpen);
    assert_ne!(open.stream_id, 0);
    let open_hdr: RouteHeader = open.parse_header().expect("open hdr");
    assert_eq!(open_hdr.src, PEER_PC);
    assert_eq!(open_hdr.ch, "files");
    assert_eq!(open_hdr.meta, meta);

    let mut received = Vec::new();
    let mut chunk_count = 0usize;
    loop {
        let f = peer.read_non_peerlist().await;
        match f.frame_type {
            FrameType::StreamChunk => {
                assert_eq!(f.stream_id, open.stream_id);
                assert!(
                    f.header.is_empty(),
                    "STREAM_CHUNK must have zero JSON header"
                );
                assert!(f.payload.len() <= DEFAULT_STREAM_CHUNK_SIZE);
                chunk_count += 1;
                received.extend_from_slice(&f.payload);
            }
            FrameType::StreamClose => {
                assert_eq!(f.stream_id, open.stream_id);
                assert!(!f.is_error());
                assert!(f.header.is_empty());
                break;
            }
            other => panic!("unexpected frame {other:?}"),
        }
    }
    writer_task.await.expect("writer join");
    assert_eq!(chunk_count, 5);
    assert_eq!(received.as_slice(), expected_down.as_ref());
    wait_active_streams_zero(&hub).await;

    // 2. Peer -> PC: 300 KiB with meta.
    let (done_tx, done_rx) = oneshot::channel::<(StreamMeta, Vec<u8>)>();
    let done_tx = Arc::new(Mutex::new(Some(done_tx)));
    hub.channel("upload")
        .on_stream(move |mut stream| {
            let done_tx = done_tx.clone();
            async move {
                let meta = stream.meta().clone();
                let mut acc = Vec::new();
                while let Some(chunk) = stream.recv().await {
                    acc.extend_from_slice(&chunk.expect("chunk ok"));
                }
                if let Some(tx) = done_tx.lock().await.take() {
                    let _ = tx.send((meta, acc));
                }
            }
        })
        .await;

    let expected_up = deterministic_bytes(300 * 1024, 99);
    let mut up_meta = StreamMeta::new();
    up_meta.insert("codec".into(), "h264".into());
    let up_open = Frame::with_json_header(
        FrameType::StreamOpen,
        &RouteHeader {
            src: peer.peer_id.clone(),
            dst: PEER_PC.into(),
            ch: "upload".into(),
            meta: up_meta.clone(),
            ..Default::default()
        },
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(1);
    peer.write_frame(&up_open).await;

    for chunk in expected_up.chunks(DEFAULT_STREAM_CHUNK_SIZE) {
        let cf = Frame {
            version: 1,
            frame_type: FrameType::StreamChunk,
            flags: 0,
            req_id: 0,
            stream_id: 1,
            seq: 0,
            header: Bytes::new(),
            payload: Bytes::copy_from_slice(chunk),
        };
        peer.write_frame(&cf).await;
    }
    peer.write_frame(&Frame::new(FrameType::StreamClose).with_stream_id(1))
        .await;

    let (got_meta, got_bytes) = tokio::time::timeout(Duration::from_secs(3), done_rx)
        .await
        .expect("upload timeout")
        .expect("upload result");
    assert_eq!(got_meta, up_meta);
    assert_eq!(got_bytes.as_slice(), expected_up.as_ref());
    wait_active_streams_zero(&hub).await;
    hub.shutdown();
}

#[tokio::test]
async fn concurrent_multiplexed_streams_and_rpc_have_zero_collision_and_corruption() {
    let hub = ConnektHub::builder().start().await.expect("start hub");
    let peer1 = MockPeer::connect(&hub, "dev1/appA").await;
    let peer2 = MockPeer::connect(&hub, "dev2/appB").await;

    let (r1, w1) = tokio::io::split(peer1.stream);
    let (r2, w2) = tokio::io::split(peer2.stream);
    let w1 = Arc::new(Mutex::new(w1));
    let w2 = Arc::new(Mutex::new(w2));

    // Register PC inbound handler for Peer1 -> PC stream.
    let (pc_got_tx, pc_got_rx) = oneshot::channel::<Vec<u8>>();
    let pc_got_tx = Arc::new(Mutex::new(Some(pc_got_tx)));
    hub.channel("p1_to_pc")
        .on_stream(move |mut stream| {
            let pc_got_tx = pc_got_tx.clone();
            async move {
                let mut acc = Vec::new();
                while let Some(c) = stream.recv().await {
                    acc.extend_from_slice(&c.expect("p1_to_pc chunk"));
                }
                if let Some(tx) = pc_got_tx.lock().await.take() {
                    let _ = tx.send(acc);
                }
            }
        })
        .await;

    // Peer1 reader collects PC->P1 stream, P2->P1 stream, AND answers concurrent `echo` RPCs!
    let (p1_streams_tx, mut p1_streams_rx) = mpsc::channel::<(String, Vec<u8>)>(8);
    let w1_reply = w1.clone();
    let p1_reader = tokio::spawn(async move {
        let mut r = r1;
        let mut active: BTreeMap<u32, (String, Vec<u8>)> = BTreeMap::new();
        while let Ok(Some(f)) = read_frame(&mut r, DEFAULT_MAX_PAYLOAD_LEN).await {
            match f.frame_type {
                FrameType::Req => {
                    let hdr: RouteHeader = f.parse_header().unwrap();
                    let resp = Frame::with_json_header(
                        FrameType::Resp,
                        &RouteHeader {
                            src: "dev1/appA".into(),
                            dst: hdr.src,
                            ch: hdr.ch,
                            ..Default::default()
                        },
                        f.payload,
                    )
                    .unwrap()
                    .with_req_id(f.req_id);
                    write_frame(&mut *w1_reply.lock().await, &resp).await.unwrap();
                }
                FrameType::StreamOpen => {
                    let hdr: RouteHeader = f.parse_header().unwrap();
                    assert!(
                        !active.contains_key(&f.stream_id),
                        "duplicate downstream stream_id {} on peer1!",
                        f.stream_id
                    );
                    active.insert(f.stream_id, (hdr.ch, Vec::new()));
                }
                FrameType::StreamChunk => {
                    active
                        .get_mut(&f.stream_id)
                        .expect("known stream")
                        .1
                        .extend_from_slice(&f.payload);
                }
                FrameType::StreamClose => {
                    assert!(!f.is_error());
                    let entry = active.remove(&f.stream_id).expect("close known");
                    let _ = p1_streams_tx.send(entry).await;
                }
                _ => {}
            }
        }
    });

    // Peer2 reader collects P1->P2 stream.
    let (p2_stream_tx, p2_stream_rx) = oneshot::channel::<Vec<u8>>();
    let p2_reader = tokio::spawn(async move {
        let mut r = r2;
        let mut sid = 0u32;
        let mut buf = Vec::new();
        while let Ok(Some(f)) = read_frame(&mut r, DEFAULT_MAX_PAYLOAD_LEN).await {
            match f.frame_type {
                FrameType::StreamOpen => sid = f.stream_id,
                FrameType::StreamChunk => {
                    assert_eq!(f.stream_id, sid);
                    buf.extend_from_slice(&f.payload);
                }
                FrameType::StreamClose => {
                    assert_eq!(f.stream_id, sid);
                    assert!(!f.is_error());
                    let _ = p2_stream_tx.send(buf);
                    break;
                }
                _ => {}
            }
        }
    });

    // Prepare 4 distinct payloads and launch all 4 streams + 10 RPCs concurrently!
    // Notice Peer1 and Peer2 BOTH use raw stream_id=1 to prove Hub remapping prevents collisions.
    let data_pc_to_p1 = deterministic_bytes(512 * 1024, 1);
    let data_p1_to_pc = deterministic_bytes(512 * 1024, 2);
    let data_p2_to_p1 = deterministic_bytes(384 * 1024, 3);
    let data_p1_to_p2 = deterministic_bytes(384 * 1024, 4);

    let hub_c1 = hub.clone();
    let d1 = data_pc_to_p1.clone();
    let t_pc_to_p1 = tokio::spawn(async move {
        let s = hub_c1
            .channel("pc_to_p1")
            .open_stream("dev1/appA", StreamMeta::new())
            .await
            .unwrap();
        s.write(d1).await.unwrap();
        s.close().await.unwrap();
    });

    let w1_s1 = w1.clone();
    let d2 = data_p1_to_pc.clone();
    let t_p1_to_pc = tokio::spawn(async move {
        let open = Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "dev1/appA".into(),
                dst: PEER_PC.into(),
                ch: "p1_to_pc".into(),
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(1);
        write_frame(&mut *w1_s1.lock().await, &open).await.unwrap();
        for c in d2.chunks(32 * 1024) {
            let f = Frame {
                version: 1,
                frame_type: FrameType::StreamChunk,
                flags: 0,
                req_id: 0,
                stream_id: 1,
                seq: 0,
                header: Bytes::new(),
                payload: Bytes::copy_from_slice(c),
            };
            write_frame(&mut *w1_s1.lock().await, &f).await.unwrap();
        }
        write_frame(&mut *w1_s1.lock().await, &Frame::new(FrameType::StreamClose).with_stream_id(1))
            .await
            .unwrap();
    });

    let w1_s2 = w1.clone();
    let d4 = data_p1_to_p2.clone();
    let t_p1_to_p2 = tokio::spawn(async move {
        let open = Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "dev1/appA".into(),
                dst: "dev2/appB".into(),
                ch: "p1_to_p2".into(),
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(2);
        write_frame(&mut *w1_s2.lock().await, &open).await.unwrap();
        for c in d4.chunks(32 * 1024) {
            let f = Frame {
                version: 1,
                frame_type: FrameType::StreamChunk,
                flags: 0,
                req_id: 0,
                stream_id: 2,
                seq: 0,
                header: Bytes::new(),
                payload: Bytes::copy_from_slice(c),
            };
            write_frame(&mut *w1_s2.lock().await, &f).await.unwrap();
        }
        write_frame(&mut *w1_s2.lock().await, &Frame::new(FrameType::StreamClose).with_stream_id(2))
            .await
            .unwrap();
    });

    let w2_s = w2.clone();
    let d3 = data_p2_to_p1.clone();
    let t_p2_to_p1 = tokio::spawn(async move {
        let open = Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "dev2/appB".into(),
                dst: "dev1/appA".into(),
                ch: "p2_to_p1".into(),
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(1); // intentionally same raw ID=1!
        write_frame(&mut *w2_s.lock().await, &open).await.unwrap();
        for c in d3.chunks(32 * 1024) {
            let f = Frame {
                version: 1,
                frame_type: FrameType::StreamChunk,
                flags: 0,
                req_id: 0,
                stream_id: 1,
                seq: 0,
                header: Bytes::new(),
                payload: Bytes::copy_from_slice(c),
            };
            write_frame(&mut *w2_s.lock().await, &f).await.unwrap();
        }
        write_frame(&mut *w2_s.lock().await, &Frame::new(FrameType::StreamClose).with_stream_id(1))
            .await
            .unwrap();
    });

    // Fire 10 concurrent RPCs to Peer1 while streams are saturating the link.
    let mut rpc_tasks = Vec::new();
    for i in 0..10u32 {
        let hub_r = hub.clone();
        rpc_tasks.push(tokio::spawn(async move {
            let msg = format!("rpc-{i}");
            let reply = hub_r
                .channel("echo")
                .request("dev1/appA", msg.clone(), Duration::from_secs(3))
                .await
                .expect("concurrent rpc ok");
            assert_eq!(reply.as_ref(), msg.as_bytes());
        }));
    }

    t_pc_to_p1.await.unwrap();
    t_p1_to_pc.await.unwrap();
    t_p1_to_p2.await.unwrap();
    t_p2_to_p1.await.unwrap();
    for rt in rpc_tasks {
        rt.await.unwrap();
    }

    // Collect and verify all 4 streams byte-for-byte.
    let mut p1_map = BTreeMap::new();
    for _ in 0..2 {
        let (ch, bytes) = tokio::time::timeout(Duration::from_secs(3), p1_streams_rx.recv())
            .await
            .unwrap()
            .unwrap();
        p1_map.insert(ch, bytes);
    }
    assert_eq!(p1_map["pc_to_p1"].as_slice(), data_pc_to_p1.as_ref());
    assert_eq!(p1_map["p2_to_p1"].as_slice(), data_p2_to_p1.as_ref());

    let pc_got = tokio::time::timeout(Duration::from_secs(3), pc_got_rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pc_got.as_slice(), data_p1_to_pc.as_ref());

    let p2_got = tokio::time::timeout(Duration::from_secs(3), p2_stream_rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(p2_got.as_slice(), data_p1_to_p2.as_ref());

    p1_reader.abort();
    p2_reader.abort();
    wait_active_streams_zero(&hub).await;
    hub.shutdown();
}

#[tokio::test]
async fn multicast_stream_fans_out_only_to_selected_subset_from_pc_and_peer() {
    let hub = ConnektHub::builder().start().await.expect("start hub");
    let mut peer_a = MockPeer::connect(&hub, "dev/a").await;
    let mut peer_b = MockPeer::connect(&hub, "dev/b").await;
    let mut peer_c = MockPeer::connect(&hub, "dev/c").await;

    // 1. PC streams to [dev/a, dev/b] (excluding dev/c).
    let payload = deterministic_bytes(150 * 1024, 42);
    let out = hub
        .channel("video")
        .open_stream(["dev/a", "dev/b"], StreamMeta::new())
        .await
        .expect("open multicast");
    out.write(payload.clone()).await.expect("write");
    out.close().await.expect("close");

    for peer in [&mut peer_a, &mut peer_b] {
        let open = peer.read_non_peerlist().await;
        assert_eq!(open.frame_type, FrameType::StreamOpen);
        let mut buf = Vec::new();
        loop {
            let f = peer.read_non_peerlist().await;
            match f.frame_type {
                FrameType::StreamChunk => buf.extend_from_slice(&f.payload),
                FrameType::StreamClose => {
                    assert!(!f.is_error());
                    break;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(buf.as_slice(), payload.as_ref());
    }
    assert!(
        peer_c.try_read_non_peerlist(Duration::from_millis(120)).await.is_none(),
        "unselected peer_c must not receive multicast stream"
    );
    wait_active_streams_zero(&hub).await;

    // 2. Peer A streams to [pc, dev/b] (excluding dev/c).
    let (pc_tx, pc_rx) = oneshot::channel::<Vec<u8>>();
    let pc_tx = Arc::new(Mutex::new(Some(pc_tx)));
    hub.channel("p2m")
        .on_stream(move |mut stream| {
            let pc_tx = pc_tx.clone();
            async move {
                let mut acc = Vec::new();
                while let Some(c) = stream.recv().await {
                    acc.extend_from_slice(&c.unwrap());
                }
                if let Some(tx) = pc_tx.lock().await.take() {
                    let _ = tx.send(acc);
                }
            }
        })
        .await;

    let payload2 = deterministic_bytes(130 * 1024, 88);
    let open = Frame::with_json_header(
        FrameType::StreamOpen,
        &RouteHeader {
            src: "dev/a".into(),
            dst: String::new(),
            dsts: vec![PEER_PC.into(), "dev/b".into()],
            ch: "p2m".into(),
            ..Default::default()
        },
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(5);
    peer_a.write_frame(&open).await;
    for chunk in payload2.chunks(64 * 1024) {
        peer_a
            .write_frame(&Frame {
                version: 1,
                frame_type: FrameType::StreamChunk,
                flags: 0,
                req_id: 0,
                stream_id: 5,
                seq: 0,
                header: Bytes::new(),
                payload: Bytes::copy_from_slice(chunk),
            })
            .await;
    }
    peer_a
        .write_frame(&Frame::new(FrameType::StreamClose).with_stream_id(5))
        .await;

    // Verify PC and peer_b got full data, peer_c got nothing.
    let pc_bytes = tokio::time::timeout(Duration::from_secs(2), pc_rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pc_bytes.as_slice(), payload2.as_ref());

    let b_open = peer_b.read_non_peerlist().await;
    assert_eq!(b_open.frame_type, FrameType::StreamOpen);
    let mut b_bytes = Vec::new();
    loop {
        let f = peer_b.read_non_peerlist().await;
        match f.frame_type {
            FrameType::StreamChunk => b_bytes.extend_from_slice(&f.payload),
            FrameType::StreamClose => break,
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(b_bytes.as_slice(), payload2.as_ref());
    assert!(
        peer_c.try_read_non_peerlist(Duration::from_millis(120)).await.is_none(),
        "unselected peer_c must not receive peer multicast stream"
    );
    wait_active_streams_zero(&hub).await;
    hub.shutdown();
}

#[tokio::test]
async fn early_meta_reject_unicast_and_multicast_partial_reject() {
    let hub = ConnektHub::builder().start().await.expect("start hub");
    let mut peer_a = MockPeer::connect(&hub, "dev/a").await;
    let mut peer_b = MockPeer::connect(&hub, "dev/b").await;

    // 1. Peer -> PC early reject after inspecting meta.
    hub.channel("strict_images")
        .on_stream(|stream| async move {
            if stream.meta().get("mime").map(String::as_str) != Some("image/png") {
                stream.reject("only image/png accepted").await;
                return;
            }
        })
        .await;

    let mut bad_meta = StreamMeta::new();
    bad_meta.insert("mime".into(), "video/mp4".into());
    peer_a
        .write_frame(
            &Frame::with_json_header(
                FrameType::StreamOpen,
                &RouteHeader {
                    src: "dev/a".into(),
                    dst: PEER_PC.into(),
                    ch: "strict_images".into(),
                    meta: bad_meta,
                    ..Default::default()
                },
                Bytes::new(),
            )
            .unwrap()
            .with_stream_id(9),
        )
        .await;

    let rej_frame = peer_a.read_non_peerlist().await;
    assert_eq!(rej_frame.frame_type, FrameType::StreamClose);
    assert_eq!(rej_frame.stream_id, 9);
    assert!(rej_frame.is_error());
    let hdr: RouteHeader = rej_frame.parse_header().unwrap();
    assert_eq!(hdr.err_code, Some(ErrorCode::StreamRejected));
    assert_eq!(hdr.err_msg.as_deref(), Some("only image/png accepted"));
    wait_active_streams_zero(&hub).await;

    // 2. Multicast PC -> [dev/a, dev/b]: dev/a rejects, dev/b accepts and gets 100% of stream!
    let out = hub
        .channel("group_file")
        .open_stream(["dev/a", "dev/b"], StreamMeta::new())
        .await
        .expect("open multicast");

    let open_a = peer_a.read_non_peerlist().await;
    let open_b = peer_b.read_non_peerlist().await;
    assert_eq!(open_a.frame_type, FrameType::StreamOpen);
    assert_eq!(open_b.frame_type, FrameType::StreamOpen);

    // peer_a rejects immediately!
    let reject_a = Frame::with_json_header(
        FrameType::StreamClose,
        &RouteHeader {
            ch: "group_file".into(),
            err_code: Some(ErrorCode::StreamRejected),
            err_msg: Some("peer_a busy".into()),
            ..Default::default()
        },
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(open_a.stream_id)
    .with_flags(connekt_core::protocol::FLAG_IS_ERROR);
    peer_a.write_frame(&reject_a).await;
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Stream must STILL be alive for peer_b!
    assert!(!out.is_closed());
    let data = deterministic_bytes(100 * 1024, 55);
    out.write(data.clone()).await.expect("write succeeds for peer_b");
    out.close().await.expect("close");

    let mut b_buf = Vec::new();
    loop {
        let f = peer_b.read_non_peerlist().await;
        match f.frame_type {
            FrameType::StreamChunk => b_buf.extend_from_slice(&f.payload),
            FrameType::StreamClose => {
                assert!(!f.is_error());
                break;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(b_buf.as_slice(), data.as_ref());
    assert!(
        peer_a.try_read_non_peerlist(Duration::from_millis(80)).await.is_none(),
        "rejected peer_a must not receive subsequent chunks"
    );
    wait_active_streams_zero(&hub).await;

    // 3. Multicast all-reject: both peer_a and peer_b reject -> PC write fails with StreamRejected!
    let out2 = hub
        .channel("group_file")
        .open_stream(["dev/a", "dev/b"], StreamMeta::new())
        .await
        .expect("open multicast 2");
    let oa2 = peer_a.read_non_peerlist().await;
    let ob2 = peer_b.read_non_peerlist().await;

    for (peer, sid) in [(&mut peer_a, oa2.stream_id), (&mut peer_b, ob2.stream_id)] {
        let rej = Frame::with_json_header(
            FrameType::StreamClose,
            &RouteHeader {
                ch: "group_file".into(),
                err_code: Some(ErrorCode::StreamRejected),
                err_msg: Some("all declined".into()),
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(sid)
        .with_flags(connekt_core::protocol::FLAG_IS_ERROR);
        peer.write_frame(&rej).await;
    }

    for _ in 0..40 {
        if out2.is_closed() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let err = out2.write(Bytes::from_static(b"late")).await.unwrap_err();
    match err {
        ConnektError::Remote { code, message } => {
            assert_eq!(code, ErrorCode::StreamRejected);
            assert_eq!(message, "all declined");
        }
        other => panic!("expected Remote StreamRejected, got {other:?}"),
    }
    wait_active_streams_zero(&hub).await;
    hub.shutdown();
}

#[tokio::test]
async fn mid_stream_cancel_implicit_drop_and_no_handler() {
    let hub = ConnektHub::builder().start().await.expect("start hub");
    let mut peer = MockPeer::connect(&hub, "dev/x").await;

    // 1. NO_HANDLER when no on_stream registered for channel.
    peer.write_frame(
        &Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "dev/x".into(),
                dst: PEER_PC.into(),
                ch: "no_such_stream".into(),
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(11),
    )
    .await;
    let no_h = peer.read_non_peerlist().await;
    assert_eq!(no_h.frame_type, FrameType::StreamClose);
    assert_eq!(no_h.stream_id, 11);
    assert!(no_h.is_error());
    let hdr: RouteHeader = no_h.parse_header().unwrap();
    assert_eq!(hdr.err_code, Some(ErrorCode::NoHandler));
    wait_active_streams_zero(&hub).await;

    // 2. Mid-stream explicit cancel after 2 chunks.
    hub.channel("cancel_after_2")
        .on_stream(|mut stream| async move {
            let _ = stream.recv().await;
            let _ = stream.recv().await;
            stream.cancel("got enough chunks").await;
        })
        .await;

    peer.write_frame(
        &Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "dev/x".into(),
                dst: PEER_PC.into(),
                ch: "cancel_after_2".into(),
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(12),
    )
    .await;
    for _ in 0..2 {
        peer.write_frame(&Frame {
            version: 1,
            frame_type: FrameType::StreamChunk,
            flags: 0,
            req_id: 0,
            stream_id: 12,
            seq: 0,
            header: Bytes::new(),
            payload: Bytes::from_static(b"chunk"),
        })
        .await;
    }
    let cancel_f = peer.read_non_peerlist().await;
    assert_eq!(cancel_f.frame_type, FrameType::StreamClose);
    assert_eq!(cancel_f.stream_id, 12);
    assert!(cancel_f.is_error());
    let chdr: RouteHeader = cancel_f.parse_header().unwrap();
    assert_eq!(chdr.err_code, Some(ErrorCode::StreamCancelled));
    assert_eq!(chdr.err_msg.as_deref(), Some("got enough chunks"));
    wait_active_streams_zero(&hub).await;

    // 3. Implicit drop (handler returns immediately without calling reject/cancel/recv).
    hub.channel("implicit_drop")
        .on_stream(|_stream| async move {
            // Do nothing and drop immediately.
        })
        .await;

    peer.write_frame(
        &Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "dev/x".into(),
                dst: PEER_PC.into(),
                ch: "implicit_drop".into(),
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(13),
    )
    .await;
    let drop_f = peer.read_non_peerlist().await;
    assert_eq!(drop_f.frame_type, FrameType::StreamClose);
    assert_eq!(drop_f.stream_id, 13);
    assert!(drop_f.is_error());
    let dhdr: RouteHeader = drop_f.parse_header().unwrap();
    assert_eq!(dhdr.err_code, Some(ErrorCode::StreamCancelled));
    wait_active_streams_zero(&hub).await;

    hub.shutdown();
}

#[tokio::test]
async fn sender_abort_and_mid_stream_disconnect_fail_fast_with_zero_leaks() {
    let hub = ConnektHub::builder().start().await.expect("start hub");
    let mut peer_a = MockPeer::connect(&hub, "dev/a").await;
    let mut peer_b = MockPeer::connect(&hub, "dev/b").await;

    // 1. PC sender calls abort("disk full") -> Peer receives error StreamClose, not clean EOF.
    let out = hub
        .channel("abort_test")
        .open_stream("dev/a", StreamMeta::new())
        .await
        .unwrap();
    out.write(Bytes::from_static(b"partial")).await.unwrap();
    out.abort("disk full").await.unwrap();

    let open = peer_a.read_non_peerlist().await;
    assert_eq!(open.frame_type, FrameType::StreamOpen);
    let chunk = peer_a.read_non_peerlist().await;
    assert_eq!(chunk.frame_type, FrameType::StreamChunk);
    let close = peer_a.read_non_peerlist().await;
    assert_eq!(close.frame_type, FrameType::StreamClose);
    assert!(close.is_error());
    let chdr: RouteHeader = close.parse_header().unwrap();
    assert_eq!(chdr.err_code, Some(ErrorCode::HandlerError));
    assert_eq!(chdr.err_msg.as_deref(), Some("disk full"));
    wait_active_streams_zero(&hub).await;

    // 2. Peer A opens stream to [pc, dev/b] and abruptly disconnects mid-stream ->
    //    BOTH PC InboundStream and Peer B receive PEER_OFFLINE, and Hub leaks 0 entries.
    let (pc_err_tx, pc_err_rx) = oneshot::channel::<ErrorCode>();
    let pc_err_tx = Arc::new(Mutex::new(Some(pc_err_tx)));
    hub.channel("crash_test")
        .on_stream(move |mut stream| {
            let pc_err_tx = pc_err_tx.clone();
            async move {
                while let Some(res) = stream.recv().await {
                    if let Err(ConnektError::Remote { code, .. }) = res {
                        if let Some(tx) = pc_err_tx.lock().await.take() {
                            let _ = tx.send(code);
                        }
                        return;
                    }
                }
            }
        })
        .await;

    peer_a
        .write_frame(
            &Frame::with_json_header(
                FrameType::StreamOpen,
                &RouteHeader {
                    src: "dev/a".into(),
                    dst: String::new(),
                    dsts: vec![PEER_PC.into(), "dev/b".into()],
                    ch: "crash_test".into(),
                    ..Default::default()
                },
                Bytes::new(),
            )
            .unwrap()
            .with_stream_id(21),
        )
        .await;
    let b_open = peer_b.read_non_peerlist().await;
    assert_eq!(b_open.frame_type, FrameType::StreamOpen);

    // Abruptly drop peer_a connection!
    drop(peer_a);

    let pc_code = tokio::time::timeout(Duration::from_secs(2), pc_err_rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pc_code, ErrorCode::PeerOffline);

    let b_close = peer_b.read_non_peerlist().await;
    assert_eq!(b_close.frame_type, FrameType::StreamClose);
    assert!(b_close.is_error());
    let b_hdr: RouteHeader = b_close.parse_header().unwrap();
    assert_eq!(b_hdr.err_code, Some(ErrorCode::PeerOffline));
    wait_active_streams_zero(&hub).await;

    // 3. PC streams to peer_b, then peer_b disconnects -> PC outbound fails with PeerOffline.
    let out_b = hub
        .channel("down_crash")
        .open_stream("dev/b", StreamMeta::new())
        .await
        .unwrap();
    let _ = peer_b.read_non_peerlist().await;
    drop(peer_b);

    for _ in 0..40 {
        if out_b.is_closed() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let err = out_b.write(Bytes::from_static(b"after-drop")).await.unwrap_err();
    match err {
        ConnektError::Remote { code, .. } => assert_eq!(code, ErrorCode::PeerOffline),
        other => panic!("expected PeerOffline, got {other:?}"),
    }
    wait_active_streams_zero(&hub).await;
    hub.shutdown();
}

#[tokio::test]
async fn max_active_streams_guard_try_write_and_8mb_integrity_throughput() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            max_active_streams: 2,
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");
    let mut peer = MockPeer::connect(&hub, "dev/perf").await;

    // 1. max_active_streams = 2 guard.
    let s1 = hub
        .channel("c1")
        .open_stream("dev/perf", StreamMeta::new())
        .await
        .unwrap();
    let s2 = hub
        .channel("c2")
        .open_stream("dev/perf", StreamMeta::new())
        .await
        .unwrap();
    let s3_err = hub
        .channel("c3")
        .open_stream("dev/perf", StreamMeta::new())
        .await
        .err()
        .expect("3rd stream must fail");
    assert!(matches!(s3_err, ConnektError::InvalidArgument(_)));

    assert!(s1.try_write(Bytes::from_static(b"fast")).await.unwrap());
    s1.close().await.unwrap();
    s2.close().await.unwrap();

    // Drain s1 + s2 frames on peer side.
    let mut closes = 0;
    while closes < 2 {
        if peer.read_non_peerlist().await.frame_type == FrameType::StreamClose {
            closes += 1;
        }
    }
    wait_active_streams_zero(&hub).await;

    // 2. 8 MiB end-to-end streaming integrity & speed check.
    const TOTAL: usize = 8 * 1024 * 1024;
    let expected = deterministic_bytes(TOTAL, 13);

    let (rx_done_tx, rx_done_rx) = oneshot::channel::<(usize, u64)>();
    let rx_done_tx = Arc::new(Mutex::new(Some(rx_done_tx)));
    hub.channel("bench_stream")
        .on_stream(move |mut stream| {
            let rx_done_tx = rx_done_tx.clone();
            async move {
                let mut total = 0usize;
                let mut checksum = 0u64;
                while let Some(c) = stream.recv().await {
                    let b = c.expect("chunk");
                    total += b.len();
                    for &byte in b.as_ref() {
                        checksum = checksum.wrapping_mul(131).wrapping_add(byte as u64);
                    }
                }
                if let Some(tx) = rx_done_tx.lock().await.take() {
                    let _ = tx.send((total, checksum));
                }
            }
        })
        .await;

    let mut expected_checksum = 0u64;
    for &byte in expected.as_ref() {
        expected_checksum = expected_checksum.wrapping_mul(131).wrapping_add(byte as u64);
    }

    let start = Instant::now();
    peer.write_frame(
        &Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "dev/perf".into(),
                dst: PEER_PC.into(),
                ch: "bench_stream".into(),
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(77),
    )
    .await;
    for chunk in expected.chunks(DEFAULT_STREAM_CHUNK_SIZE) {
        peer.write_frame(&Frame {
            version: 1,
            frame_type: FrameType::StreamChunk,
            flags: 0,
            req_id: 0,
            stream_id: 77,
            seq: 0,
            header: Bytes::new(),
            payload: Bytes::copy_from_slice(chunk),
        })
        .await;
    }
    peer.write_frame(&Frame::new(FrameType::StreamClose).with_stream_id(77))
        .await;

    let (got_len, got_checksum) = tokio::time::timeout(Duration::from_secs(5), rx_done_rx)
        .await
        .expect("8MiB timeout")
        .unwrap();
    let elapsed = start.elapsed();
    assert_eq!(got_len, TOTAL);
    assert_eq!(got_checksum, expected_checksum);
    // Sanity bound: 8 MiB over in-memory duplex should complete well under 2 seconds.
    assert!(
        elapsed < Duration::from_secs(2),
        "8 MiB stream took unexpectedly long: {elapsed:?}"
    );
    wait_active_streams_zero(&hub).await;
    hub.shutdown();
}
