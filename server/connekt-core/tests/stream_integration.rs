mod common;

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
        Self::connect_with_caps(hub, peer_id, Vec::new()).await
    }

    async fn connect_with_caps(hub: &ConnektHub, peer_id: &str, caps: Vec<String>) -> Self {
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
            caps,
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
        .with_stream_id(3);
        write_frame(&mut *w1_s2.lock().await, &open).await.unwrap();
        for c in d4.chunks(32 * 1024) {
            let f = Frame {
                version: 1,
                frame_type: FrameType::StreamChunk,
                flags: 0,
                req_id: 0,
                stream_id: 3,
                seq: 0,
                header: Bytes::new(),
                payload: Bytes::copy_from_slice(c),
            };
            write_frame(&mut *w1_s2.lock().await, &f).await.unwrap();
        }
        write_frame(&mut *w1_s2.lock().await, &Frame::new(FrameType::StreamClose).with_stream_id(3))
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
                .request_to("dev1/appA", msg.clone(), Duration::from_secs(3))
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
        .with_stream_id(15),
    )
    .await;
    for _ in 0..2 {
        peer.write_frame(&Frame {
            version: 1,
            frame_type: FrameType::StreamChunk,
            flags: 0,
            req_id: 0,
            stream_id: 15,
            seq: 0,
            header: Bytes::new(),
            payload: Bytes::from_static(b"chunk"),
        })
        .await;
    }
    let cancel_f = peer.read_non_peerlist().await;
    assert_eq!(cancel_f.frame_type, FrameType::StreamClose);
    assert_eq!(cancel_f.stream_id, 15);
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

/// R1 (Strict Stream ID Parity): Client `STREAM_OPEN` MUST use a non-zero ODD `stream_id`.
/// Hub MUST reject `0` and any EVEN `stream_id` with `STREAM_CLOSE(INVALID_REQUEST)` without
/// registering a route or disturbing an active Hub-allocated EVEN downstream stream, and MUST
/// route `STREAM_CLOSE` strictly by parity (`EVEN = downstream`, `ODD = upstream`).
#[tokio::test]
async fn strict_stream_id_parity_rejects_zero_and_even_client_opens_and_isolates_directions() {
    let hub = ConnektHub::builder().start().await.expect("start hub");
    let (up_err_tx, mut up_err_rx) = mpsc::channel::<Result<Vec<u8>, String>>(4);
    hub.on_stream("upload", move |mut stream| {
        let tx = up_err_tx.clone();
        async move {
            let mut out = Vec::new();
            while let Some(item) = stream.recv().await {
                match item {
                    Ok(chunk) => out.extend_from_slice(&chunk),
                    Err(e) => {
                        let _ = tx.send(Err(e.to_string())).await;
                        return;
                    }
                }
            }
            let _ = tx.send(Ok(out)).await;
        }
    })
    .await;

    let mut peer = MockPeer::connect_with_caps(
        &hub,
        "parity/peer",
        vec![connekt_core::protocol::CAP_STRICT_STREAM_IDS.into()],
    ).await;

    // 1. PC opens downstream stream on "download" -> Hub assigns EVEN stream_id.
    let pc_down = hub
        .open_stream("parity/peer", "download", StreamMeta::new())
        .await
        .expect("open downstream");
    let down_open = peer.read_non_peerlist().await;
    assert_eq!(down_open.frame_type, FrameType::StreamOpen);
    let hub_even_id = down_open.stream_id;
    assert_eq!(hub_even_id & 1, 0);
    assert_eq!(hub.active_stream_count().await, 1);

    // 2. Peer attempts `STREAM_OPEN` with `stream_id = 0` and EVEN `hub_even_id` -> both rejected!
    for bad_id in [0u32, hub_even_id, 42u32] {
        let bad_open = Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "parity/peer".into(),
                dst: PEER_PC.into(),
                ch: "upload".into(),
                ..Default::default()
            },
            Bytes::new(),
        )
        .unwrap()
        .with_stream_id(bad_id);
        peer.write_frame(&bad_open).await;

        let rej = peer.read_non_peerlist().await;
        assert_eq!(rej.frame_type, FrameType::StreamClose);
        assert_eq!(rej.stream_id, bad_id);
        assert!(rej.is_error());
        let hdr: RouteHeader = rej.parse_header().unwrap();
        assert_eq!(hdr.err_code, Some(ErrorCode::InvalidRequest));
    }
    assert_eq!(
        hub.active_stream_count().await,
        1,
        "rejected invalid stream_open must never enter stream_table"
    );
    assert!(!pc_down.is_closed());

    // 3. Clean EOF (`!FLAG_IS_ERROR`) with EVEN `hub_even_id` is ignored (cannot close downstream).
    peer.write_frame(&Frame::new(FrameType::StreamClose).with_stream_id(hub_even_id))
        .await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!pc_down.is_closed());

    // 4. Peer opens valid ODD upstream stream (1) and aborts it -> closes ONLY upstream!
    let up_open = Frame::with_json_header(
        FrameType::StreamOpen,
        &RouteHeader {
            src: "parity/peer".into(),
            dst: PEER_PC.into(),
            ch: "upload".into(),
            ..Default::default()
        },
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(1);
    peer.write_frame(&up_open).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(hub.active_stream_count().await, 2);

    let abort_up = Frame::with_json_header(
        FrameType::StreamClose,
        &RouteHeader {
            src: "parity/peer".into(),
            dst: String::new(),
            ch: "upload".into(),
            err_code: Some(ErrorCode::HandlerError),
            err_msg: Some("sender aborted upload".into()),
            ..Default::default()
        },
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(1)
    .with_flags(connekt_core::protocol::FLAG_IS_ERROR);
    peer.write_frame(&abort_up).await;

    let up_res = tokio::time::timeout(Duration::from_secs(2), up_err_rx.recv())
        .await
        .expect("upstream abort notification")
        .unwrap();
    assert!(up_res.is_err());
    assert!(
        !pc_down.is_closed(),
        "aborting ODD upstream stream must NOT close EVEN downstream stream"
    );

    // 5. Downstream stream still delivers data cleanly and finishes with EOF.
    pc_down.write(Bytes::from_static(b"down-alive")).await.unwrap();
    pc_down.close().await.unwrap();
    let chunk = peer.read_non_peerlist().await;
    assert_eq!(chunk.frame_type, FrameType::StreamChunk);
    assert_eq!(chunk.stream_id, hub_even_id);
    assert_eq!(chunk.payload, Bytes::from_static(b"down-alive"));
    let eof = peer.read_non_peerlist().await;
    assert_eq!(eof.frame_type, FrameType::StreamClose);
    assert_eq!(eof.stream_id, hub_even_id);
    assert!(!eof.is_error());

    wait_active_streams_zero(&hub).await;
    hub.shutdown();
}

/// R1 + multicast partial-removal regression: When a peer cancels its EVEN downstream leg of a
/// 2-target multicast stream (leaving the other receiver alive), `handle_stream_close` removes
/// only that leg, keeps the multicast route alive for Peer B, and never disturbs Peer A's ODD
/// upstream stream on the same channel.
#[tokio::test]
async fn multicast_partial_downstream_cancel_routes_strictly_by_parity() {
    let hub = ConnektHub::builder().start().await.expect("start hub");
    let (up_done_tx, mut up_done_rx) = mpsc::channel::<Vec<u8>>(1);
    hub.on_stream("same_ch", move |mut stream| {
        let tx = up_done_tx.clone();
        async move {
            let mut buf = Vec::new();
            while let Some(res) = stream.recv().await {
                buf.extend_from_slice(&res.expect("upstream chunk intact"));
            }
            let _ = tx.send(buf).await;
        }
    })
    .await;

    let mut peer_a = MockPeer::connect(&hub, "mc/a").await;
    let mut peer_b = MockPeer::connect(&hub, "mc/b").await;

    let mc_down = hub
        .open_stream(["mc/a", "mc/b"], "same_ch", StreamMeta::new())
        .await
        .expect("open multicast");
    let open_a = peer_a.read_non_peerlist().await;
    let _open_b = peer_b.read_non_peerlist().await;
    let down_sid_a = open_a.stream_id;
    assert_eq!(down_sid_a & 1, 0);

    // Peer A opens a concurrent ODD upstream stream on the SAME channel.
    let up_sid_a = 1u32;
    let up_open = Frame::with_json_header(
        FrameType::StreamOpen,
        &RouteHeader {
            src: "mc/a".into(),
            dst: PEER_PC.into(),
            ch: "same_ch".into(),
            ..Default::default()
        },
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(up_sid_a);
    peer_a.write_frame(&up_open).await;
    tokio::time::sleep(Duration::from_millis(30)).await;

    // Peer A cancels its EVEN downstream multicast leg (`StreamCancelled`).
    let cancel_down = Frame::with_json_header(
        FrameType::StreamClose,
        &RouteHeader {
            src: "mc/a".into(),
            dst: String::new(),
            ch: "same_ch".into(),
            err_code: Some(ErrorCode::StreamCancelled),
            err_msg: Some("cancel downstream only".into()),
            ..Default::default()
        },
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(down_sid_a)
    .with_flags(connekt_core::protocol::FLAG_IS_ERROR);
    peer_a.write_frame(&cancel_down).await;
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Peer A finishes its ODD upstream stream cleanly -> PC must receive all bytes!
    peer_a
        .write_frame(&Frame {
            version: 1,
            frame_type: FrameType::StreamChunk,
            flags: 0,
            req_id: 0,
            stream_id: up_sid_a,
            seq: 0,
            header: Bytes::new(),
            payload: Bytes::from_static(b"upstream-survived"),
        })
        .await;
    peer_a
        .write_frame(&Frame::new(FrameType::StreamClose).with_stream_id(up_sid_a))
        .await;

    let up_bytes = tokio::time::timeout(Duration::from_secs(2), up_done_rx.recv())
        .await
        .expect("upstream stream must complete unaffected")
        .unwrap();
    assert_eq!(up_bytes, b"upstream-survived");

    // Multicast stream still delivers to remaining Peer B!
    mc_down.write(Bytes::from_static(b"for-b")).await.unwrap();
    mc_down.close().await.unwrap();
    let b_chunk = peer_b.read_non_peerlist().await;
    assert_eq!(b_chunk.payload, Bytes::from_static(b"for-b"));
    let _b_eof = peer_b.read_non_peerlist().await;

    wait_active_streams_zero(&hub).await;
    hub.shutdown();
}

/// Round 3 B1: Closing or aborting a stream when the target peer's `bulk` queue is full MUST:
/// 1) NEVER silently drop `STREAM_CLOSE` while returning `Ok(())`.
/// 2) Return `Err(ConnektError::Timeout(_))` on clean `close()` timeout AND still enqueue an
///    ordered terminal error `STREAM_CLOSE` strictly AFTER earlier queued `STREAM_CHUNK` frames so
///    the receiver always wakes up with an explicit error termination and zero leaked routes.
/// 3) Handle multicast (fast target gets clean EOF, timed-out slow target gets ordered error close),
///    `abort()` on a full bulk queue, and P2P relayed stream full-queue close.
#[tokio::test]
async fn full_queue_stream_close_and_abort_preserve_order_and_terminate_receivers() {
    use common::{connect_pipe, next_business, next_business_timeout, wait_suspended, ConnectOpts};

    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 1,
            slow_consumer_timeout: Duration::from_millis(55),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    // 1. Single-target clean close on full bulk queue (Round 3 exact reproducer + receiver check).
    let mut usb = connect_pipe(&hub, ConnectOpts::reliable("p", "sess", TransportKind::Adb)).await;
    let sender = hub
        .open_stream("p", "file", StreamMeta::new())
        .await
        .unwrap();
    let open = next_business(&mut usb).await.unwrap();
    assert_eq!(open.frame_type, FrameType::StreamOpen);

    usb.disconnect.cancel();
    wait_suspended(&hub, "p").await;

    // Fills the 1-slot bulk queue.
    sender.write("chunk").await.unwrap();
    let close_res = sender.close().await;
    assert!(
        matches!(close_res, Err(ConnektError::Timeout(_))),
        "clean close on full bulk queue must report Timeout instead of silent Ok: {close_res:?}"
    );

    let mut resume_opts = ConnectOpts::reliable("p", "sess", TransportKind::Lan);
    resume_opts.last_rx_seq = open.seq;
    let mut resumed = connect_pipe(&hub, resume_opts).await;
    assert!(resumed.ack.resumed);

    let chunk = next_business(&mut resumed)
        .await
        .expect("queued STREAM_CHUNK must arrive first");
    assert_eq!(chunk.frame_type, FrameType::StreamChunk);
    assert_eq!(chunk.payload, Bytes::from_static(b"chunk"));
    write_frame(&mut resumed.stream, &Frame::ack(chunk.seq))
        .await
        .unwrap();

    let end = next_business_timeout(&mut resumed, Duration::from_millis(300))
        .await
        .expect("receiver must receive explicit terminal STREAM_CLOSE after chunk");
    assert_eq!(end.frame_type, FrameType::StreamClose);
    assert_eq!(end.stream_id, open.stream_id);
    assert!(
        end.is_error(),
        "timed-out close must terminate receiver with error STREAM_CLOSE, not fake clean EOF"
    );
    let end_hdr: RouteHeader = end.parse_header().unwrap();
    assert_eq!(end_hdr.err_code, Some(ErrorCode::Timeout));

    hub.send_to("p", "probe", "alive").await.unwrap();
    let check = next_business(&mut resumed).await.unwrap();
    assert_eq!(check.payload, Bytes::from_static(b"alive"));
    wait_active_streams_zero(&hub).await;

    // 2. Multicast `[fast, slow]`: fast gets clean EOF; slow gets ordered chunk -> error close.
    let mut fast = connect_pipe(
        &hub,
        ConnectOpts::reliable("fast", "s-fast", TransportKind::Lan),
    )
    .await;
    let mut slow_usb = connect_pipe(
        &hub,
        ConnectOpts::reliable("slow", "s-slow", TransportKind::Adb),
    )
    .await;
    let mc = hub
        .open_stream(["fast", "slow"], "mc_b1", StreamMeta::new())
        .await
        .unwrap();
    let fast_open = next_business(&mut fast).await.unwrap();
    let slow_open = next_business(&mut slow_usb).await.unwrap();
    assert_eq!(fast_open.frame_type, FrameType::StreamOpen);
    assert_eq!(slow_open.frame_type, FrameType::StreamOpen);

    slow_usb.disconnect.cancel();
    wait_suspended(&hub, "slow").await;

    mc.write("mc-chunk").await.unwrap();
    let mc_close_res = mc.close().await;
    assert!(
        matches!(mc_close_res, Err(ConnektError::Timeout(_))),
        "multicast close must surface Timeout when a target's close timed out: {mc_close_res:?}"
    );

    let fast_chunk = next_business(&mut fast).await.unwrap();
    assert_eq!(fast_chunk.frame_type, FrameType::StreamChunk);
    assert_eq!(fast_chunk.payload, Bytes::from_static(b"mc-chunk"));
    let fast_close = next_business(&mut fast).await.unwrap();
    assert_eq!(fast_close.frame_type, FrameType::StreamClose);
    assert!(!fast_close.is_error(), "healthy multicast target gets clean EOF");

    let mut slow_resume = ConnectOpts::reliable("slow", "s-slow", TransportKind::Lan);
    slow_resume.last_rx_seq = slow_open.seq;
    let mut slow_lan = connect_pipe(&hub, slow_resume).await;
    let slow_chunk = next_business(&mut slow_lan).await.unwrap();
    assert_eq!(slow_chunk.frame_type, FrameType::StreamChunk);
    assert_eq!(slow_chunk.payload, Bytes::from_static(b"mc-chunk"));
    let slow_close = next_business(&mut slow_lan).await.unwrap();
    assert_eq!(slow_close.frame_type, FrameType::StreamClose);
    assert!(slow_close.is_error());
    wait_active_streams_zero(&hub).await;

    // 3. Explicit `abort()` on full bulk queue preserves chunk -> error STREAM_CLOSE order.
    let mut ab_usb = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-ab", "s-ab", TransportKind::Adb),
    )
    .await;
    let ab = hub
        .open_stream("p-ab", "ab_ch", StreamMeta::new())
        .await
        .unwrap();
    let ab_open = next_business(&mut ab_usb).await.unwrap();
    ab_usb.disconnect.cancel();
    wait_suspended(&hub, "p-ab").await;

    ab.write("before-abort").await.unwrap();
    let _ = ab.abort("disk-full").await;

    let mut ab_resume = ConnectOpts::reliable("p-ab", "s-ab", TransportKind::Lan);
    ab_resume.last_rx_seq = ab_open.seq;
    let mut ab_lan = connect_pipe(&hub, ab_resume).await;
    let ab_chunk = next_business(&mut ab_lan).await.unwrap();
    assert_eq!(ab_chunk.frame_type, FrameType::StreamChunk);
    assert_eq!(ab_chunk.payload, Bytes::from_static(b"before-abort"));
    let ab_close = next_business(&mut ab_lan).await.unwrap();
    assert_eq!(ab_close.frame_type, FrameType::StreamClose);
    assert!(ab_close.is_error());
    wait_active_streams_zero(&hub).await;

    // 4. P2P relayed stream: full bulk queue at destination still receives chunk -> error close.
    let mut p2p_src = connect_pipe(
        &hub,
        ConnectOpts::reliable("p2p-src", "s-src", TransportKind::Lan),
    )
    .await;
    let mut p2p_dst_usb = connect_pipe(
        &hub,
        ConnectOpts::reliable("p2p-dst", "s-dst", TransportKind::Adb),
    )
    .await;
    let p2p_open = Frame::with_json_header(
        FrameType::StreamOpen,
        &RouteHeader {
            src: "p2p-src".into(),
            dst: "p2p-dst".into(),
            ch: "relay_b1".into(),
            ..Default::default()
        },
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(1)
    .with_seq(1);
    write_frame(&mut p2p_src.stream, &p2p_open).await.unwrap();
    let dst_open = next_business(&mut p2p_dst_usb).await.unwrap();
    assert_eq!(dst_open.frame_type, FrameType::StreamOpen);

    p2p_dst_usb.disconnect.cancel();
    wait_suspended(&hub, "p2p-dst").await;

    let p2p_chunk = Frame {
        version: 1,
        frame_type: FrameType::StreamChunk,
        flags: 0,
        req_id: 0,
        stream_id: 1,
        seq: 0,
        header: Bytes::new(),
        payload: Bytes::from_static(b"p2p-chunk"),
    }
    .with_seq(2);
    let p2p_close = Frame::new(FrameType::StreamClose)
        .with_stream_id(1)
        .with_seq(3);
    write_frame(&mut p2p_src.stream, &p2p_chunk).await.unwrap();
    write_frame(&mut p2p_src.stream, &p2p_close).await.unwrap();
    tokio::time::sleep(Duration::from_millis(140)).await;

    let mut dst_resume = ConnectOpts::reliable("p2p-dst", "s-dst", TransportKind::Lan);
    dst_resume.last_rx_seq = dst_open.seq;
    let mut p2p_dst_lan = connect_pipe(&hub, dst_resume).await;
    let got_chunk = next_business(&mut p2p_dst_lan).await.unwrap();
    assert_eq!(got_chunk.frame_type, FrameType::StreamChunk);
    assert_eq!(got_chunk.payload, Bytes::from_static(b"p2p-chunk"));
    let got_close = next_business(&mut p2p_dst_lan).await.unwrap();
    assert_eq!(got_close.frame_type, FrameType::StreamClose);
    assert!(
        got_close.is_error(),
        "P2P relay close timeout must terminate destination with error STREAM_CLOSE"
    );
    wait_active_streams_zero(&hub).await;

    hub.shutdown();
}

/// Round 3 B6: Dropping/cancelling `hub.open_stream(...)` mid-flight while waiting on a congested
/// peer MUST remove the pre-inserted route (`active_stream_count == 0`) AND send
/// `STREAM_CLOSE(StreamCancelled)` to any multicast target that already received `STREAM_OPEN`.
#[tokio::test]
async fn dropped_stream_open_cleans_up_route_and_aborts_partially_opened_multicast() {
    use common::{connect_pipe, next_business, wait_suspended, ConnectOpts};

    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 1,
            slow_consumer_timeout: Duration::from_millis(55),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    // 1. Exact Round 3 reproducer: 3 cancelled queued `open_stream` calls leave 0 leaked routes.
    let usb = connect_pipe(&hub, ConnectOpts::reliable("p", "sess", TransportKind::Adb)).await;
    usb.disconnect.cancel();
    wait_suspended(&hub, "p").await;

    hub.send_to("p", "large", Bytes::from(vec![1u8; 20_000]))
        .await
        .unwrap();
    for _ in 0..3 {
        assert!(tokio::time::timeout(
            Duration::from_millis(10),
            hub.open_stream("p", "file", StreamMeta::new()),
        )
        .await
        .is_err());
    }
    let _new = connect_pipe(&hub, ConnectOpts::reliable("p", "sess", TransportKind::Lan)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        hub.active_stream_count().await,
        0,
        "cancelled queued open_stream must never leak active routes"
    );

    // 2. Partial multicast open cancelled mid-flight: `fast` got STREAM_OPEN while `slow` stalled ->
    //    `fast` MUST receive STREAM_CLOSE(StreamCancelled) and active_stream_count returns to 0!
    let mut fast = connect_pipe(
        &hub,
        ConnectOpts::reliable("mc-fast", "s-f", TransportKind::Lan),
    )
    .await;
    let slow = connect_pipe(
        &hub,
        ConnectOpts::reliable("mc-slow", "s-s", TransportKind::Adb),
    )
    .await;
    slow.disconnect.cancel();
    wait_suspended(&hub, "mc-slow").await;
    hub.send_to("mc-slow", "fill", Bytes::from(vec![2u8; 20_000]))
        .await
        .unwrap();

    let open_res = tokio::time::timeout(
        Duration::from_millis(20),
        hub.open_stream(["mc-slow", "mc-fast"], "mc_drop", StreamMeta::new()),
    )
    .await;
    assert!(open_res.is_err(), "multicast open must stall on slow peer");

    let fast_open = next_business(&mut fast)
        .await
        .expect("fast peer received STREAM_OPEN before timeout");
    assert_eq!(fast_open.frame_type, FrameType::StreamOpen);

    let fast_cancel = next_business(&mut fast)
        .await
        .expect("fast peer must receive STREAM_CLOSE(StreamCancelled) when open_stream is dropped");
    assert_eq!(fast_cancel.frame_type, FrameType::StreamClose);
    assert_eq!(fast_cancel.stream_id, fast_open.stream_id);
    assert!(fast_cancel.is_error());
    let cancel_hdr: RouteHeader = fast_cancel.parse_header().unwrap();
    assert_eq!(cancel_hdr.err_code, Some(ErrorCode::StreamCancelled));

    wait_active_streams_zero(&hub).await;
    hub.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_opens_share_one_last_slot_and_release_it_on_close() {
    use common::{connect_pipe, ConnectOpts};

    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            max_active_streams: 1,
            ..Default::default()
        })
        .start()
        .await
        .unwrap();
    let _peer = connect_pipe(&hub, ConnectOpts::legacy("target", TransportKind::Lan)).await;
    let barrier = Arc::new(tokio::sync::Barrier::new(32));
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..32 {
        let hub = hub.clone();
        let barrier = barrier.clone();
        tasks.spawn(async move {
            barrier.wait().await;
            hub.open_stream("target", "race", StreamMeta::new()).await
        });
    }
    let mut opened = Vec::new();
    while let Some(result) = tasks.join_next().await {
        match result.unwrap() {
            Ok(stream) => opened.push(stream),
            Err(ConnektError::InvalidArgument(s)) => assert!(s.contains("max active streams")),
            Err(e) => panic!("unexpected open failure: {e}"),
        }
    }
    assert_eq!(opened.len(), 1);
    assert_eq!(hub.active_stream_count().await, 1);
    let mut other = connect_pipe(&hub, ConnectOpts::legacy("other", TransportKind::Adb)).await;
    let open = Frame::with_json_header(
        FrameType::StreamOpen,
        &common::route_header("other", "target", "race"),
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(1);
    write_frame(&mut other.stream, &open).await.unwrap();
    let rejected = common::next_business(&mut other).await.unwrap();
    assert_eq!(rejected.frame_type, FrameType::StreamClose);
    assert!(rejected.is_error());
    assert_eq!(
        rejected.parse_header::<RouteHeader>().unwrap().err_code,
        Some(ErrorCode::InvalidRequest)
    );
    assert_eq!(hub.active_stream_count().await, 1);

    opened.pop().unwrap().close().await.unwrap();
    assert_eq!(hub.active_stream_count().await, 0);
    hub.open_stream("target", "new", StreamMeta::new())
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    hub.shutdown();
}

#[tokio::test]
async fn dropping_a_pending_close_or_abort_still_delivers_the_terminal_frame() {
    use common::{connect_pipe, next_business, wait_suspended, ConnectOpts};

    for abort in [false, true] {
        let hub = ConnektHub::builder()
            .with_config(HubConfig {
                bulk_queue_capacity: 1,
                slow_consumer_timeout: Duration::from_secs(2),
                ..Default::default()
            })
            .start()
            .await
            .unwrap();
        let mut usb = connect_pipe(&hub, ConnectOpts::reliable("p", "s", TransportKind::Adb)).await;
        let stream = hub
            .open_stream("p", "data", StreamMeta::new())
            .await
            .unwrap();
        let open = next_business(&mut usb).await.unwrap();
        usb.disconnect.cancel();
        wait_suspended(&hub, "p").await;
        stream.write("last chunk").await.unwrap();
        let result = tokio::time::timeout(Duration::from_millis(20), async {
            if abort {
                stream.abort("failed").await
            } else {
                stream.close().await
            }
        })
        .await;
        assert!(
            result.is_err(),
            "the caller must time out on the full queue"
        );

        let mut opts = ConnectOpts::reliable("p", "s", TransportKind::Lan);
        opts.last_rx_seq = open.seq;
        let mut lan = connect_pipe(&hub, opts).await;
        assert_eq!(next_business(&mut lan).await.unwrap().payload, "last chunk");
        let end = next_business(&mut lan)
            .await
            .expect("receiver must not hang");
        assert_eq!(end.frame_type, FrameType::StreamClose);
        assert_eq!(end.stream_id, open.stream_id);
        assert_eq!(end.is_error(), abort);
        assert_eq!(hub.active_stream_count().await, 0);
        hub.shutdown();
    }
}

#[tokio::test]
async fn reliable_sessions_never_accept_legacy_even_ids() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut peer = common::connect_pipe(
        &hub,
        common::ConnectOpts::reliable("p/strict", "strict", TransportKind::Adb),
    )
    .await;
    let open = Frame::with_json_header(
        FrameType::StreamOpen,
        &common::route_header("p/strict", PEER_PC, "upload"),
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(2)
    .with_seq(1);
    write_frame(&mut peer.stream, &open).await.unwrap();
    let reply = common::next_business(&mut peer).await.unwrap();
    assert_eq!(reply.frame_type, FrameType::StreamClose);
    assert_eq!(reply.stream_id, 2);
    assert_eq!(
        reply.parse_header::<RouteHeader>().unwrap().err_code,
        Some(ErrorCode::InvalidRequest)
    );
    assert_eq!(hub.active_stream_count().await, 0);
    hub.shutdown();
}

#[tokio::test]
async fn concurrent_writes_keep_each_multichunk_payload_contiguous() {
    use common::{connect_pipe, next_business, ConnectOpts};

    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 1,
            stream_chunk_size: 1024,
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("p", TransportKind::Lan)).await;
    let stream = hub
        .open_stream("p", "file", StreamMeta::new())
        .await
        .unwrap();
    assert_eq!(
        next_business(&mut peer).await.unwrap().frame_type,
        FrameType::StreamOpen
    );
    let (a, b) = tokio::join!(stream.write(vec![1; 8192]), stream.write(vec![2; 8192]),);
    a.unwrap();
    b.unwrap();
    stream.close().await.unwrap();

    let mut chunks = Vec::new();
    for _ in 0..16 {
        let frame = next_business(&mut peer).await.unwrap();
        assert_eq!(frame.frame_type, FrameType::StreamChunk);
        chunks.push(frame.payload[0]);
    }
    assert_eq!(chunks.iter().filter(|&&n| n == 1).count(), 8);
    chunks.dedup();
    assert_eq!(chunks.len(), 2, "writes interleaved: {chunks:?}");
    hub.shutdown();
}

#[tokio::test]
async fn multicast_open_terminates_when_one_peer_rejects_and_the_other_times_out() {
    use common::{connect_pipe, next_business, wait_suspended, ConnectOpts};

    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 1,
            slow_consumer_timeout: Duration::from_millis(120),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let mut fast = connect_pipe(&hub, ConnectOpts::legacy("fast", TransportKind::Lan)).await;
    let slow = connect_pipe(&hub, ConnectOpts::reliable("slow", "s", TransportKind::Adb)).await;
    slow.disconnect.cancel();
    wait_suspended(&hub, "slow").await;
    hub.send_to("slow", "fill", vec![0; 20_000]).await.unwrap();

    let (result, ()) = tokio::join!(
        hub.open_stream(["fast", "slow"], "file", StreamMeta::new()),
        async {
            let open = next_business(&mut fast).await.unwrap();
            let reject = Frame::new(FrameType::StreamClose)
                .with_flags(connekt_core::protocol::FLAG_IS_ERROR)
                .with_stream_id(open.stream_id);
            write_frame(&mut fast.stream, &reject).await.unwrap();
        },
    );
    let stream = result.unwrap();
    let closed = tokio::time::timeout(Duration::from_millis(300), stream.watch_closed())
        .await
        .expect("last unavailable target must release the sender");
    assert!(closed.is_some());
    assert_eq!(hub.active_stream_count().await, 0);
    hub.shutdown();
}
