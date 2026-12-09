use async_trait::async_trait;
use bytes::Bytes;
use connekt_hub::error::ErrorCode;
use connekt_hub::protocol::{
    read_frame, write_frame, Frame, FrameType, HelloHeader, RouteHeader, TransportKind,
    DEFAULT_MAX_PAYLOAD_LEN, PEER_PC,
};
use connekt_hub::transport::{ConnectionMeta, FrameReader, FrameWriter, InboundConnection};
use connekt_hub::{ConnektHub, HubConfig, HubEvent, StreamMeta};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::DuplexStream;
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

struct DuplexReader(tokio::io::ReadHalf<DuplexStream>);

#[async_trait]
impl FrameReader for DuplexReader {
    async fn read_frame(&mut self) -> connekt_hub::Result<Option<Frame>> {
        read_frame(&mut self.0, DEFAULT_MAX_PAYLOAD_LEN).await
    }
}

struct ControllableWriter {
    inner: tokio::io::WriteHalf<DuplexStream>,
    hang_after_first_stream_chunk: Arc<AtomicBool>,
    gate: Option<Arc<Notify>>,
    blocked: Arc<AtomicBool>,
}

#[async_trait]
impl FrameWriter for ControllableWriter {
    async fn write_frame(&mut self, frame: &Frame) -> connekt_hub::Result<()> {
        if self.blocked.load(Ordering::Acquire) && frame.frame_type != FrameType::HelloAck {
            if let Some(gate) = &self.gate {
                while self.blocked.load(Ordering::Acquire) {
                    gate.notified().await;
                }
            }
        }
        if frame.frame_type == FrameType::StreamChunk
            && self.hang_after_first_stream_chunk.load(Ordering::Acquire)
        {
            // Simulate a permanently wedged USB socket write that never returns.
            std::future::pending::<()>().await;
        }
        write_frame(&mut self.inner, frame).await
    }

    async fn close(&mut self) -> connekt_hub::Result<()> {
        Ok(())
    }
}

async fn connect_peer(
    hub: &ConnektHub,
    peer_id: &str,
    transport: TransportKind,
    hang_on_chunk: Option<Arc<AtomicBool>>,
    gate: Option<Arc<Notify>>,
    blocked: Arc<AtomicBool>,
) -> DuplexStream {
    let (hub_side, mut client_side) = tokio::io::duplex(256 * 1024);
    let (r, w) = tokio::io::split(hub_side);
    let conn = InboundConnection {
        meta: ConnectionMeta {
            adb_pairing: false,
            wired_usb: false,
            transport: transport.clone(),
            serial: if transport == TransportKind::Adb {
                Some(format!("ser-{peer_id}"))
            } else {
                None
            },
            remote_addr: None,
        },
        reader: Box::new(DuplexReader(r)),
        writer: Box::new(ControllableWriter {
            inner: w,
            hang_after_first_stream_chunk: hang_on_chunk
                .unwrap_or_else(|| Arc::new(AtomicBool::new(false))),
            gate,
            blocked,
        }),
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
        transport,
        sdk_version: "0.1.0".into(),
        session_id: String::new(),
        caps: Vec::new(),
        last_rx_seq: 0,
        stream_rx_seqs: Default::default(),
    };
    let hello_frame =
        Frame::with_json_header(FrameType::Hello, &hello, Bytes::new()).expect("hello");
    write_frame(&mut client_side, &hello_frame)
        .await
        .expect("send hello");

    let ack = read_frame(&mut client_side, DEFAULT_MAX_PAYLOAD_LEN)
        .await
        .expect("read ack")
        .expect("ack");
    assert_eq!(ack.frame_type, FrameType::HelloAck);
    client_side
}

async fn read_non_peerlist(stream: &mut DuplexStream) -> Frame {
    loop {
        let f = read_frame(stream, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .expect("read")
            .expect("eof");
        if f.frame_type != FrameType::PeerList {
            return f;
        }
    }
}

/// P1 #1: When the PC inbound stream consumer stalls past `slow_consumer_timeout`, Hub MUST
/// terminate that PC receiver with an explicit error instead of silently dropping chunks and
/// allowing a truncated file to complete as clean EOF.
#[tokio::test]
async fn pc_inbound_stream_slow_consumer_timeout_returns_error_not_eof() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            stream_buffer_chunks: 2,
            slow_consumer_timeout: Duration::from_millis(120),
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    let (got_stream_tx, mut got_stream_rx) = mpsc::channel(1);
    hub.on_stream("slow_pc", move |stream| {
        let tx = got_stream_tx.clone();
        async move {
            let _ = tx.send(stream).await;
        }
    })
    .await;

    let mut peer = connect_peer(
        &hub,
        "devSlowPc/app",
        TransportKind::Lan,
        None,
        None,
        Arc::new(AtomicBool::new(false)),
    )
    .await;

    // Open stream from peer -> PC with odd peer stream_id = 1.
    let open_hdr = RouteHeader {
        src: "devSlowPc/app".into(),
        dst: PEER_PC.into(),
        dsts: Vec::new(),
        ch: "slow_pc".into(),
        meta: StreamMeta::new(),
        err_code: None,
        err_msg: None,
    };
    let open = Frame::with_json_header(FrameType::StreamOpen, &open_hdr, Bytes::new())
        .unwrap()
        .with_stream_id(1);
    write_frame(&mut peer, &open).await.unwrap();

    let mut inbound = tokio::time::timeout(Duration::from_secs(2), got_stream_rx.recv())
        .await
        .unwrap()
        .unwrap();

    // Flood more chunks than `stream_buffer_chunks` + relay buffer while PC is NOT reading,
    // followed by a clean EOF from the sender.
    let chunk = Bytes::from(vec![0x5Au8; 4096]);
    for _ in 0..24 {
        let f = Frame {
            version: 1,
            frame_type: FrameType::StreamChunk,
            flags: 0,
            req_id: 0,
            stream_id: 1,
            seq: 0,
            header: Bytes::new(),
            payload: chunk.clone(),
        };
        write_frame(&mut peer, &f).await.unwrap();
    }
    write_frame(&mut peer, &Frame::new(FrameType::StreamClose).with_stream_id(1))
        .await
        .unwrap();

    // Wait longer than `slow_consumer_timeout` so Hub prunes the stalled PC consumer.
    tokio::time::sleep(Duration::from_millis(260)).await;

    // PC receiver MUST observe an explicit Error (NEVER clean None EOF with missing chunks).
    let mut saw_error = false;
    while let Some(item) = inbound.recv().await {
        match item {
            Ok(_) => {}
            Err(err) => {
                assert!(
                    err.to_string().contains("TIMEOUT") || err.to_string().contains("timed out"),
                    "expected timeout error, got: {err}"
                );
                saw_error = true;
                break;
            }
        }
    }
    assert!(
        saw_error,
        "stalled PC stream consumer must receive explicit error instead of silent truncated EOF"
    );

    // Sender must also be notified of upstream stream termination with error.
    let upstream_close = tokio::time::timeout(Duration::from_secs(2), read_non_peerlist(&mut peer))
        .await
        .expect("upstream close notification");
    assert_eq!(upstream_close.frame_type, FrameType::StreamClose);
    assert_eq!(upstream_close.stream_id, 1);
    assert!(upstream_close.is_error());

    hub.shutdown();
}

/// P1 #2: Hub allocates EVEN stream IDs (2, 4, ...) while peers allocate ODD stream IDs (1, 3, ...).
/// Closing or cancelling one direction in a simultaneous bidirectional transfer MUST NEVER affect
/// the opposite direction's stream.
#[tokio::test]
async fn bidirectional_simultaneous_streams_never_close_opposite_direction() {
    let hub = ConnektHub::builder().start().await.expect("start hub");

    let (pc_rx_done_tx, mut pc_rx_done_rx) = mpsc::channel::<Vec<u8>>(1);
    hub.on_stream("upload", move |mut stream| {
        let tx = pc_rx_done_tx.clone();
        async move {
            let mut buf = Vec::new();
            while let Some(res) = stream.recv().await {
                buf.extend_from_slice(&res.expect("valid upload chunk"));
            }
            let _ = tx.send(buf).await;
        }
    })
    .await;

    let mut peer = connect_peer(
        &hub,
        "devBi/app",
        TransportKind::Lan,
        None,
        None,
        Arc::new(AtomicBool::new(false)),
    )
    .await;

    // 1. PC opens downstream stream to peer -> Hub MUST assign EVEN stream_id.
    let pc_out = hub
        .open_stream("devBi/app", "download", StreamMeta::new())
        .await
        .expect("open pc stream");
    let open_from_hub = tokio::time::timeout(Duration::from_secs(2), read_non_peerlist(&mut peer))
        .await
        .unwrap();
    assert_eq!(open_from_hub.frame_type, FrameType::StreamOpen);
    let hub_sid = open_from_hub.stream_id;
    assert_eq!(hub_sid & 1, 0, "Hub-allocated stream_id must be EVEN, got {hub_sid}");

    // 2. Simultaneously, peer opens upstream stream to PC with ODD stream_id = 1.
    let peer_sid = 1u32;
    let open_up = Frame::with_json_header(
        FrameType::StreamOpen,
        &RouteHeader {
            src: "devBi/app".into(),
            dst: PEER_PC.into(),
            dsts: Vec::new(),
            ch: "upload".into(),
            meta: StreamMeta::new(),
            err_code: None,
            err_msg: None,
        },
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(peer_sid);
    write_frame(&mut peer, &open_up).await.unwrap();

    // Send chunk 1 in both directions.
    pc_out.write(Bytes::from_static(b"down-1|")).await.unwrap();
    write_frame(
        &mut peer,
        &Frame {
            version: 1,
            frame_type: FrameType::StreamChunk,
            flags: 0,
            req_id: 0,
            stream_id: peer_sid,
            seq: 0,
            header: Bytes::new(),
            payload: Bytes::from_static(b"up-1|"),
        },
    )
    .await
    .unwrap();

    // 3. Peer cancels the Hub->Peer stream (`hub_sid`); Peer->PC stream (`peer_sid`) MUST stay alive!
    let cancel_down = Frame::with_json_header(
        FrameType::StreamClose,
        &RouteHeader {
            src: "devBi/app".into(),
            dst: String::new(),
            dsts: Vec::new(),
            ch: "download".into(),
            meta: BTreeMap::new(),
            err_code: Some(ErrorCode::StreamCancelled),
            err_msg: Some("cancel download only".into()),
        },
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(hub_sid)
    .with_flags(connekt_hub::protocol::FLAG_IS_ERROR);
    write_frame(&mut peer, &cancel_down).await.unwrap();

    // Wait for PC outbound stream to see cancellation.
    let closed_err = tokio::time::timeout(Duration::from_secs(2), pc_out.watch_closed())
        .await
        .expect("pc_out must observe cancel");
    assert!(closed_err.is_some());

    // 4. Now finish the Peer->PC upload stream cleanly and verify 100% intact data!
    write_frame(
        &mut peer,
        &Frame {
            version: 1,
            frame_type: FrameType::StreamChunk,
            flags: 0,
            req_id: 0,
            stream_id: peer_sid,
            seq: 0,
            header: Bytes::new(),
            payload: Bytes::from_static(b"up-2-done"),
        },
    )
    .await
    .unwrap();
    write_frame(
        &mut peer,
        &Frame::new(FrameType::StreamClose).with_stream_id(peer_sid),
    )
    .await
    .unwrap();

    let uploaded = tokio::time::timeout(Duration::from_secs(2), pc_rx_done_rx.recv())
        .await
        .expect("upload must complete unaffected")
        .unwrap();
    assert_eq!(uploaded, b"up-1|up-2-done");
    assert_eq!(hub.active_stream_count().await, 0);

    hub.shutdown();
}

/// P1 #3: When a USB link's writer hangs forever mid-write, Hub MUST tear down the stalled USB
/// link within `write_timeout`, fail over immediately to hot-standby LAN without blocking on the
/// wedged writer, and notify BOTH sides that the USB-bound stream was interrupted.
#[tokio::test]
async fn stalled_usb_writer_fails_over_to_lan_promptly_and_aborts_old_link_stream() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            write_timeout: Duration::from_millis(150),
            idle_timeout: Duration::from_secs(30),
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    let mut events = hub.subscribe_events();
    let hang_flag = Arc::new(AtomicBool::new(true));

    // Connect peer over BOTH LAN (hot standby) and ADB (higher-trust primary, writer hangs on
    // first STREAM_CHUNK) so USB upgrades LAN under S2 transport trust precedence.
    let mut lan = connect_peer(
        &hub,
        "devFailover/app",
        TransportKind::Lan,
        None,
        None,
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    let _usb = connect_peer(
        &hub,
        "devFailover/app",
        TransportKind::Adb,
        Some(hang_flag),
        None,
        Arc::new(AtomicBool::new(false)),
    )
    .await;

    // Open PC->Peer stream (selects ADB because ADB priority > LAN).
    let stream = hub
        .open_stream("devFailover/app", "files", StreamMeta::new())
        .await
        .expect("open stream");

    // Writing a chunk triggers the permanently hung USB writer.
    let started = Instant::now();
    stream.write(Bytes::from(vec![0xABu8; 4096])).await.unwrap();

    // 1. Hub must fail over active_transport to LAN promptly (around write_timeout = 150ms,
    //    NOT hanging forever or waiting for 30s idle_timeout).
    let failover_deadline = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(HubEvent::PeerUpdated(info)) = events.recv().await {
                if info.peer_id == "devFailover/app"
                    && info.active_transport == TransportKind::Lan
                {
                    return;
                }
            }
        }
    })
    .await;
    assert!(
        failover_deadline.is_ok(),
        "stalled USB writer must trigger prompt failover to LAN"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "failover took too long: {:?}",
        started.elapsed()
    );

    // 2. Both the PC outbound stream AND the peer (via surviving LAN link) must be explicitly
    //    notified that the USB stream broke.
    let pc_term = tokio::time::timeout(Duration::from_secs(2), stream.watch_closed())
        .await
        .expect("PC stream must receive disconnect error");
    assert!(
        matches!(pc_term, Some((ErrorCode::PeerOffline, _))),
        "expected PeerOffline on interrupted stream, got: {pc_term:?}"
    );

    let lan_close = tokio::time::timeout(Duration::from_secs(2), read_non_peerlist(&mut lan))
        .await
        .expect("peer must receive error STREAM_CLOSE over surviving LAN");
    assert_eq!(lan_close.frame_type, FrameType::StreamClose);
    assert!(lan_close.is_error());

    // 3. Subsequent traffic routes cleanly over LAN.
    hub.send_to("devFailover/app", "ping_after_failover", Bytes::from_static(b"ok"))
        .await
        .expect("send over LAN");
    let after = tokio::time::timeout(Duration::from_secs(2), read_non_peerlist(&mut lan))
        .await
        .expect("receive over LAN");
    assert_eq!(after.frame_type, FrameType::Data);
    assert_eq!(after.payload, Bytes::from_static(b"ok"));
    assert_eq!(hub.active_stream_count().await, 0);

    hub.shutdown();
}

/// P2 #4: A stalled slow receiver MUST NOT block a sender's read loop from delivering small
/// messages/RPCs to PC or fast peers, nor hold `forward_pending` locks across slow sends.
#[tokio::test]
async fn slow_peer_never_blocks_sender_read_loop_or_fast_peer() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            outbound_queue_capacity: 4,
            bulk_queue_capacity: 4,
            slow_consumer_timeout: Duration::from_secs(5),
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    hub.on_request("ping", |req| async move { Ok(req.payload) })
        .await;

    let gate = Arc::new(Notify::new());
    let slow_blocked = Arc::new(AtomicBool::new(true));
    let mut sender = connect_peer(
        &hub,
        "sender/app",
        TransportKind::Lan,
        None,
        None,
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    let _slow = connect_peer(
        &hub,
        "slow/app",
        TransportKind::Lan,
        None,
        Some(gate.clone()),
        slow_blocked.clone(),
    )
    .await;

    // Saturate `slow/app`'s outbound high + bulk queues with P2P DATA and forwarded REQ frames.
    for i in 0..10u32 {
        let data = Frame::with_json_header(
            FrameType::Data,
            &RouteHeader {
                src: "sender/app".into(),
                dst: "slow/app".into(),
                dsts: Vec::new(),
                ch: "flood".into(),
                meta: BTreeMap::new(),
                err_code: None,
                err_msg: None,
            },
            Bytes::from(format!("d-{i}")),
        )
        .unwrap();
        write_frame(&mut sender, &data).await.unwrap();

        let req = Frame::with_json_header(
            FrameType::Req,
            &RouteHeader {
                src: "sender/app".into(),
                dst: "slow/app".into(),
                dsts: Vec::new(),
                ch: "rpc".into(),
                meta: BTreeMap::new(),
                err_code: None,
                err_msg: None,
            },
            Bytes::from(format!("r-{i}")),
        )
        .unwrap()
        .with_req_id(100 + i);
        write_frame(&mut sender, &req).await.unwrap();
    }

    // Immediately send a small REQ from `sender/app` to PC; MUST reply within < 250ms
    // (NOT waiting 5s for `slow/app`'s slow_consumer_timeout!).
    let t0 = Instant::now();
    let pc_req = Frame::with_json_header(
        FrameType::Req,
        &RouteHeader {
            src: "sender/app".into(),
            dst: PEER_PC.into(),
            dsts: Vec::new(),
            ch: "ping".into(),
            meta: BTreeMap::new(),
            err_code: None,
            err_msg: None,
        },
        Bytes::from_static(b"fast-pong"),
    )
    .unwrap()
    .with_req_id(999);
    write_frame(&mut sender, &pc_req).await.unwrap();

    let resp = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            let f = read_non_peerlist(&mut sender).await;
            if f.frame_type == FrameType::Resp && f.req_id == 999 {
                return f;
            }
        }
    })
    .await
    .expect("PC REQ must not stall behind slow peer's 5s timeout");

    assert_eq!(resp.payload, Bytes::from_static(b"fast-pong"));
    assert!(
        t0.elapsed() < Duration::from_millis(300),
        "PC reply delayed by slow peer: {:?}",
        t0.elapsed()
    );

    slow_blocked.store(false, Ordering::Release);
    gate.notify_waiters();
    hub.shutdown();
}

/// P2 #5: (a) Route is registered BEFORE sending STREAM_OPEN so an instant `reject()` never races;
/// (b) Multicast `try_write()` is all-or-nothing atomic so returning `Ok(false)` delivers ZERO
/// partial chunks to fast peers and retrying causes ZERO duplicates.
#[tokio::test]
async fn immediate_reject_never_races_and_multicast_try_write_is_atomic() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 2,
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    let gate = Arc::new(Notify::new());
    let full_blocked = Arc::new(AtomicBool::new(true));
    let mut fast = connect_peer(
        &hub,
        "fast/app",
        TransportKind::Lan,
        None,
        None,
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    let mut full = connect_peer(
        &hub,
        "full/app",
        TransportKind::Lan,
        None,
        Some(gate.clone()),
        full_blocked.clone(),
    )
    .await;

    // Part A: Immediate reject on STREAM_OPEN must never race route registration.
    let reject_peer = connect_peer(
        &hub,
        "rejector/app",
        TransportKind::Lan,
        None,
        None,
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    let (mut rej_r, mut rej_w) = tokio::io::split(reject_peer);
    let rej_task = tokio::spawn(async move {
        loop {
            let f = read_frame(&mut rej_r, DEFAULT_MAX_PAYLOAD_LEN)
                .await
                .unwrap()
                .unwrap();
            if f.frame_type == FrameType::StreamOpen {
                let close = Frame::with_json_header(
                    FrameType::StreamClose,
                    &RouteHeader {
                        src: "rejector/app".into(),
                        dst: String::new(),
                        dsts: Vec::new(),
                        ch: "instant_rej".into(),
                        meta: BTreeMap::new(),
                        err_code: Some(ErrorCode::StreamRejected),
                        err_msg: Some("instant deny".into()),
                    },
                    Bytes::new(),
                )
                .unwrap()
                .with_stream_id(f.stream_id)
                .with_flags(connekt_hub::protocol::FLAG_IS_ERROR);
                write_frame(&mut rej_w, &close).await.unwrap();
                break;
            }
        }
    });
    let rej_stream = hub
        .open_stream("rejector/app", "instant_rej", StreamMeta::new())
        .await
        .expect("open reject stream");
    let rej_err = tokio::time::timeout(Duration::from_secs(2), rej_stream.watch_closed())
        .await
        .expect("immediate reject must be observed")
        .expect("must carry remote reject error");
    assert_eq!(rej_err.0, ErrorCode::StreamRejected);
    rej_task.await.unwrap();

    // Part B: Multicast try_write() is all-or-nothing atomic.
    let stream = hub
        .open_stream(["fast/app", "full/app"], "mc_atomic", StreamMeta::new())
        .await
        .expect("open multicast");

    // Read STREAM_OPEN on fast peer.
    let fast_open = tokio::time::timeout(Duration::from_secs(2), read_non_peerlist(&mut fast))
        .await
        .unwrap();
    assert_eq!(fast_open.frame_type, FrameType::StreamOpen);

    // Fill `full/app`'s 2-slot bulk queue (1 in-flight blocked in writer + 2 queued in channel).
    let mut accepted_chunks = 0usize;
    let mut saw_false = false;
    for i in 0..8u8 {
        let payload = Bytes::from(vec![i + 1; 1024]);
        if stream.try_write(payload).await.unwrap() {
            accepted_chunks += 1;
        } else {
            saw_false = true;
            break;
        }
    }
    assert!(saw_false, "try_write must return false once full/app queue fills");
    assert!(accepted_chunks >= 1);

    // Retry another try_write while `full/app` is STILL blocked -> MUST return Ok(false)
    // and MUST NOT leak any extra chunk to `fast/app`!
    assert!(!stream.try_write(Bytes::from(vec![0xFEu8; 1024])).await.unwrap());
    assert!(!stream.try_write(Bytes::from(vec![0xFDu8; 1024])).await.unwrap());

    // Unblock `full/app` completely, write one final marker chunk, and close cleanly.
    full_blocked.store(false, Ordering::Release);
    gate.notify_waiters();
    tokio::time::sleep(Duration::from_millis(50)).await;
    stream.write(Bytes::from(vec![0xEEu8; 1024])).await.unwrap();
    stream.close().await.unwrap();

    let mut fast_chunks = Vec::new();
    loop {
        let f = tokio::time::timeout(Duration::from_secs(2), read_non_peerlist(&mut fast))
            .await
            .unwrap();
        match f.frame_type {
            FrameType::StreamChunk => fast_chunks.push(f.payload[0]),
            FrameType::StreamClose => break,
            _ => {}
        }
    }

    let mut full_chunks = Vec::new();
    loop {
        let f = tokio::time::timeout(Duration::from_secs(2), read_non_peerlist(&mut full))
            .await
            .unwrap();
        match f.frame_type {
            FrameType::StreamChunk => full_chunks.push(f.payload[0]),
            FrameType::StreamClose => break,
            _ => {}
        }
    }

    let mut expected: Vec<u8> = (1..=(accepted_chunks as u8)).collect();
    expected.push(0xEE);
    assert_eq!(
        fast_chunks, expected,
        "fast peer must receive exact sequence with zero partial/duplicate chunks from failed try_write"
    );
    assert_eq!(
        full_chunks, expected,
        "both multicast peers must receive identical chunk sequences"
    );

    hub.shutdown();
}
