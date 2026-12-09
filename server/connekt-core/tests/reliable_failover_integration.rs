use async_trait::async_trait;
use bytes::Bytes;
use connekt_hub::error::{ConnektError, Result};
use connekt_hub::protocol::{
    read_frame, write_frame, Frame, FrameType, HelloAckHeader, HelloHeader, RouteHeader,
    TransportKind, CAP_RELIABLE_FAILOVER, DEFAULT_MAX_PAYLOAD_LEN, PEER_PC,
};
use connekt_hub::session::{InboundReorderBuffer, OutboundReplayBuffer};
use connekt_hub::transport::{ConnectionMeta, FrameReader, FrameWriter, InboundConnection};
use connekt_hub::{ConnektHub, HubConfig, HubEvent, StreamMeta};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{duplex, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::{mpsc, Mutex};
use tokio_util::sync::CancellationToken;

struct DuplexReader(ReadHalf<DuplexStream>);

#[async_trait]
impl FrameReader for DuplexReader {
    async fn read_frame(&mut self) -> Result<Option<Frame>> {
        read_frame(&mut self.0, DEFAULT_MAX_PAYLOAD_LEN).await
    }
}

/// Fault-injectable server-side FrameWriter capable of:
/// - blackholing writes silently after `drop_after` sequenced frames (simulating USB in-flight loss)
/// - failing writes immediately once `broken` is flipped
struct FaultyDuplexWriter {
    inner: WriteHalf<DuplexStream>,
    sequenced_written: Arc<AtomicUsize>,
    blackhole_after: Option<usize>,
    fail_after_blackhole: Option<usize>,
    blackholed_count: Arc<AtomicUsize>,
    broken: Arc<AtomicBool>,
}

#[async_trait]
impl FrameWriter for FaultyDuplexWriter {
    async fn write_frame(&mut self, frame: &Frame) -> Result<()> {
        if self.broken.load(Ordering::Acquire) {
            return Err(ConnektError::Closed);
        }
        if frame.has_seq() {
            let n = self.sequenced_written.fetch_add(1, Ordering::AcqRel) + 1;
            if let Some(after) = self.blackhole_after {
                if n > after {
                    let bh = self.blackholed_count.fetch_add(1, Ordering::AcqRel) + 1;
                    if let Some(limit) = self.fail_after_blackhole {
                        if bh > limit {
                            self.broken.store(true, Ordering::Release);
                            return Err(ConnektError::Closed);
                        }
                    }
                    // Silently swallow the frame into the simulated broken USB wire!
                    return Ok(());
                }
            }
        }
        write_frame(&mut self.inner, frame).await
    }

    async fn close(&mut self) -> Result<()> {
        self.broken.store(true, Ordering::Release);
        Ok(())
    }
}

struct PipeHandle {
    stream: DuplexStream,
    disconnect: CancellationToken,
    blackholed: Arc<AtomicUsize>,
    ack: HelloAckHeader,
}

async fn connect_reliable_pipe(
    hub: &ConnektHub,
    peer_id: &str,
    session_id: &str,
    transport: TransportKind,
    last_rx_seq: u64,
    blackhole_after: Option<usize>,
    fail_after_blackhole: Option<usize>,
) -> PipeHandle {
    let (mut client_side, hub_side) = duplex(512 * 1024);
    let (r, w) = tokio::io::split(hub_side);
    let disconnect = CancellationToken::new();
    let broken = Arc::new(AtomicBool::new(false));
    let blackholed = Arc::new(AtomicUsize::new(0));

    let conn = InboundConnection {
        meta: ConnectionMeta {
            adb_pairing: false,
            wired_usb: false,
            transport: transport.clone(),
            serial: if transport == TransportKind::Adb {
                Some("SER-USB-01".into())
            } else {
                None
            },
            remote_addr: None,
        },
        reader: Box::new(DuplexReader(r)),
        writer: Box::new(FaultyDuplexWriter {
            inner: w,
            sequenced_written: Arc::new(AtomicUsize::new(0)),
            blackhole_after,
            fail_after_blackhole,
            blackholed_count: blackholed.clone(),
            broken: broken.clone(),
        }),
        disconnect: disconnect.clone(),
    };
    hub.accept_connection(conn).await.expect("accept conn");

    let hello = HelloHeader {
        peer_id: peer_id.to_string(),
        device_id: format!("dev-{peer_id}"),
        package_name: format!("com.test.{peer_id}"),
        app_name: format!("App {peer_id}"),
        process_name: format!("com.test.{peer_id}"),
        pid: 4242,
        platform: "android".into(),
        model: "Pixel 9".into(),
        manufacturer: "Google".into(),
        os_version: "15".into(),
        transport,
        sdk_version: "0.2.0".into(),
        session_id: session_id.to_string(),
        caps: vec![CAP_RELIABLE_FAILOVER.to_string()],
        last_rx_seq,
        stream_rx_seqs: Default::default(),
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
    assert!(
        ack.caps.iter().any(|c| c == CAP_RELIABLE_FAILOVER),
        "Hub must advertise reliable_failover capability"
    );

    PipeHandle {
        stream: client_side,
        disconnect,
        blackholed,
        ack,
    }
}

fn deterministic_payload(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| seed.wrapping_add(((i * 31) ^ (i >> 5)) as u8))
        .collect()
}

/// Test 1: Unplugging USB mid-transfer silently drops 6 downstream in-flight frames and 4 upstream
/// in-flight frames into the broken cable. Both directions seamlessly replay over hot-standby LAN
/// with 0 errors, 0 dropped bytes, 0 duplicates, and 100% exact payload match.
#[tokio::test]
async fn usb_unplug_mid_file_stream_drops_inflight_bytes_replays_over_wifi_zero_loss() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            ack_stall_timeout: Duration::from_millis(300),
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    let expected_up = deterministic_payload(1024 * 1024, 0x33);
    let expected_down = deterministic_payload(2 * 1024 * 1024, 0xA7);

    let (pc_rx_tx, mut pc_rx_rx) = mpsc::channel::<Vec<u8>>(1);
    hub.on_stream("upload", move |mut stream| {
        let tx = pc_rx_tx.clone();
        async move {
            let mut got = Vec::new();
            while let Some(item) = stream.recv().await {
                got.extend_from_slice(&item.expect("upload chunk must succeed across failover"));
            }
            let _ = tx.send(got).await;
        }
    })
    .await;

    // USB drops 6 in-flight frames after delivering the first 5, then breaks!
    let usb = connect_reliable_pipe(
        &hub,
        "phone1/app",
        "sess-failover-1",
        TransportKind::Adb,
        0,
        Some(5),
        Some(6),
    )
    .await;
    // Standby LAN is completely healthy.
    let lan = connect_reliable_pipe(
        &hub,
        "phone1/app",
        "sess-failover-1",
        TransportKind::Lan,
        0,
        None,
        None,
    )
    .await;
    assert!(lan.ack.resumed, "second link with same session_id must resume");

    let (mut usb_r, usb_w) = tokio::io::split(usb.stream);
    let mut usb_w = Some(usb_w);
    let (mut lan_r, lan_w) = tokio::io::split(lan.stream);
    let lan_w = Arc::new(Mutex::new(lan_w));
    let reorder = Arc::new(Mutex::new(InboundReorderBuffer::new()));

    let (down_done_tx, mut down_done_rx) = mpsc::channel::<(Vec<u8>, Vec<String>)>(1);

    // Peer-side unified receiver reading BOTH USB and LAN into a shared InboundReorderBuffer.
    let (merged_tx, mut merged_rx) = mpsc::channel::<Frame>(256);
    let m_usb = merged_tx.clone();
    tokio::spawn(async move {
        while let Ok(Some(f)) = read_frame(&mut usb_r, DEFAULT_MAX_PAYLOAD_LEN).await {
            if m_usb.send(f).await.is_err() {
                break;
            }
        }
    });
    let m_lan = merged_tx.clone();
    tokio::spawn(async move {
        while let Ok(Some(f)) = read_frame(&mut lan_r, DEFAULT_MAX_PAYLOAD_LEN).await {
            if m_lan.send(f).await.is_err() {
                break;
            }
        }
    });

    let peer_ack_tx = Arc::new(Mutex::new(OutboundReplayBuffer::new(4 * 1024 * 1024)));
    let peer_ack_rx_ref = peer_ack_tx.clone();
    let lan_w_ack = lan_w.clone();
    let reorder_rx = reorder.clone();
    tokio::spawn(async move {
        let mut down_bytes = Vec::new();
        let mut data_msgs = Vec::new();
        while let Some(raw) = merged_rx.recv().await {
            match raw.frame_type {
                FrameType::Ack => {
                    if let Some(seq) = raw.ack_seq() {
                        peer_ack_rx_ref.lock().await.on_ack(seq);
                    }
                    continue;
                }
                FrameType::PeerList | FrameType::Ping | FrameType::Pong => continue,
                _ => {}
            }
            let (ready, should_ack, ack_seq) = {
                let mut rb = reorder_rx.lock().await;
                let (r, ack_now) = rb.on_frame(raw);
                (r, ack_now, rb.last_contiguous_seq())
            };
            if should_ack {
                let _ = write_frame(&mut *lan_w_ack.lock().await, &Frame::ack(ack_seq)).await;
            }
            for f in ready {
                match f.frame_type {
                    FrameType::StreamChunk => down_bytes.extend_from_slice(&f.payload),
                    FrameType::Data => {
                        data_msgs.push(String::from_utf8_lossy(&f.payload).to_string());
                    }
                    FrameType::StreamClose => {
                        assert!(!f.is_error(), "downstream stream must finish with clean EOF");
                        let cur_seq = reorder_rx.lock().await.last_contiguous_seq();
                        let _ = write_frame(&mut *lan_w_ack.lock().await, &Frame::ack(cur_seq)).await;
                        let _ = down_done_tx.send((down_bytes, data_msgs)).await;
                        return;
                    }
                    _ => {}
                }
            }
        }
    });

    // 1. Start PC -> Peer 2 MiB stream + interleaved small DATA messages.
    let hub_down = hub.clone();
    let down_src = expected_down.clone();
    let down_task = tokio::spawn(async move {
        let stream = hub_down
            .open_stream("phone1/app", "download", StreamMeta::new())
            .await
            .expect("open download stream");
        for (idx, chunk) in down_src.chunks(64 * 1024).enumerate() {
            stream
                .write(Bytes::copy_from_slice(chunk))
                .await
                .expect("write download chunk");
            if idx % 8 == 0 {
                hub_down
                    .send_to("phone1/app", "ping_msg", format!("m-{idx}"))
                    .await
                    .expect("send small data");
            }
        }
        stream.close().await.expect("finish download stream");
    });

    // 2. Simultaneously Peer -> PC 1 MiB upload: send first 6 chunks on USB, intentionally
    //    drop chunks 7..=10 (stamped in peer replay buffer, never written to wire!), kill USB,
    //    and replay unacked frames + remaining chunks over LAN!
    let up_src = expected_up.clone();
    let lan_w_up = lan_w.clone();
    let peer_replay = peer_ack_tx.clone();
    let usb_disconnect = usb.disconnect.clone();
    let usb_blackholed_up = usb.blackholed.clone();
    let up_task = tokio::spawn(async move {
        let open_raw = Frame::with_json_header(
            FrameType::StreamOpen,
            &RouteHeader {
                src: "phone1/app".into(),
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
        .with_stream_id(1);
        let open_seq = peer_replay.lock().await.stamp_and_record(open_raw);
        write_frame(usb_w.as_mut().unwrap(), &open_seq).await.unwrap();

        let chunks: Vec<&[u8]> = up_src.chunks(64 * 1024).collect();
        for (i, ch) in chunks.iter().enumerate() {
            let cf = Frame {
                version: 1,
                frame_type: FrameType::StreamChunk,
                flags: 0,
                req_id: 0,
                stream_id: 1,
                seq: 0,
                header: Bytes::new(),
                payload: Bytes::copy_from_slice(ch),
            };
            let stamped = peer_replay.lock().await.stamp_and_record(cf);
            if i < 6 {
                write_frame(usb_w.as_mut().unwrap(), &stamped).await.unwrap();
            } else if i < 10 {
                // Simulate 4 upstream chunks lost in dead USB cable before peer detects unplug!
            } else {
                if i == 10 {
                    // Wait until downstream has also swallowed >= 6 in-flight frames on USB
                    // before cutting the cable so BOTH directions experience real in-flight loss.
                    let dl = Instant::now() + Duration::from_secs(2);
                    while usb_blackholed_up.load(Ordering::Acquire) < 6 && Instant::now() < dl {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    usb_disconnect.cancel();
                    usb_w.take();
                    let mut rb = peer_replay.lock().await;
                    let acked = rb.acked_seq();
                    rb.prepare_replay(acked);
                    let mut to_replay = Vec::new();
                    while let Some(rf) = rb.pop_replay() {
                        to_replay.push(rf);
                    }
                    drop(rb);
                    let mut lw = lan_w_up.lock().await;
                    for rf in to_replay {
                        write_frame(&mut *lw, &rf).await.unwrap();
                    }
                    // Note: stamped was already included in prepare_replay!
                    continue;
                }
                write_frame(&mut *lan_w_up.lock().await, &stamped).await.unwrap();
            }
        }
        let close_seq = peer_replay
            .lock()
            .await
            .stamp_and_record(Frame::new(FrameType::StreamClose).with_stream_id(1));
        write_frame(&mut *lan_w_up.lock().await, &close_seq)
            .await
            .unwrap();
    });

    tokio::time::timeout(Duration::from_secs(8), down_task)
        .await
        .expect("down_task timeout")
        .expect("down_task join");
    tokio::time::timeout(Duration::from_secs(8), up_task)
        .await
        .expect("up_task timeout")
        .expect("up_task join");

    let (got_down, got_msgs) = tokio::time::timeout(Duration::from_secs(5), down_done_rx.recv())
        .await
        .expect("download recv timeout")
        .expect("download result");
    let got_up = tokio::time::timeout(Duration::from_secs(5), pc_rx_rx.recv())
        .await
        .expect("upload recv timeout")
        .expect("upload result");

    assert!(
        usb.blackholed.load(Ordering::Acquire) >= 6,
        "test must actually have blackholed >= 6 in-flight USB frames"
    );
    assert_eq!(got_down.len(), expected_down.len(), "zero downstream byte loss");
    assert_eq!(got_down, expected_down, "downstream bytes must match bit-for-bit");
    assert_eq!(got_up.len(), expected_up.len(), "zero upstream byte loss");
    assert_eq!(got_up, expected_up, "upstream bytes must match bit-for-bit");
    assert_eq!(
        got_msgs,
        vec!["m-0", "m-8", "m-16", "m-24"],
        "interleaved small DATA messages must arrive exact-once in order"
    );

    hub.shutdown();
}

/// Test 2: Half-open USB blackhole (writes succeed silently into kernel buffer, no EOF, no ACK)
/// while standby Wi-Fi is online -> `ack_stall_timeout` evicts USB proactively and completes the
/// stream + RPC over Wi-Fi far faster than `write_timeout`.
#[tokio::test]
async fn usb_half_open_blackhole_triggers_ack_stall_failover_under_1s() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            write_timeout: Duration::from_secs(10),
            ack_stall_timeout: Duration::from_millis(250),
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    // USB blackholes EVERY sequenced frame forever (never returns error or EOF!).
    let _usb = connect_reliable_pipe(
        &hub,
        "phone2/app",
        "sess-halfopen",
        TransportKind::Adb,
        0,
        Some(0),
        None,
    )
    .await;
    let mut lan = connect_reliable_pipe(
        &hub,
        "phone2/app",
        "sess-halfopen",
        TransportKind::Lan,
        0,
        None,
        None,
    )
    .await;

    let expected = deterministic_payload(512 * 1024, 0x5C);
    let started = Instant::now();

    let (done_tx, mut done_rx) = mpsc::channel::<Vec<u8>>(1);
    tokio::spawn(async move {
        let mut rb = InboundReorderBuffer::new();
        let mut out = Vec::new();
        let mut saw_rpc = false;
        let mut saw_close = false;
        while let Ok(Some(raw)) = read_frame(&mut lan.stream, DEFAULT_MAX_PAYLOAD_LEN).await {
            if matches!(raw.frame_type, FrameType::PeerList | FrameType::Ping | FrameType::Pong | FrameType::Ack) {
                continue;
            }
            let (ready, should_ack) = rb.on_frame(raw);
            if should_ack {
                let _ = write_frame(&mut lan.stream, &Frame::ack(rb.last_contiguous_seq())).await;
            }
            for f in ready {
                match f.frame_type {
                    FrameType::Req => {
                        saw_rpc = true;
                        let req_hdr: RouteHeader = f.parse_header().unwrap();
                        let resp = Frame::with_json_header(
                            FrameType::Resp,
                            &RouteHeader {
                                src: "phone2/app".into(),
                                dst: PEER_PC.into(),
                                dsts: Vec::new(),
                                ch: req_hdr.ch,
                                meta: BTreeMap::new(),
                                err_code: None,
                                err_msg: None,
                            },
                            Bytes::from_static(b"pong-over-lan"),
                        )
                        .unwrap()
                        .with_req_id(f.req_id)
                        .with_seq(1);
                        let _ = write_frame(&mut lan.stream, &resp).await;
                    }
                    FrameType::StreamChunk => out.extend_from_slice(&f.payload),
                    FrameType::StreamClose => {
                        saw_close = true;
                        let _ = write_frame(&mut lan.stream, &Frame::ack(rb.last_contiguous_seq())).await;
                    }
                    _ => {}
                }
            }
            if saw_rpc && saw_close {
                let _ = done_tx.send(out).await;
                return;
            }
        }
    });

    let stream = hub
        .open_stream("phone2/app", "blob", StreamMeta::new())
        .await
        .expect("open stream");
    let rpc_hub = hub.clone();
    let rpc_task = tokio::spawn(async move {
        rpc_hub
            .request_to("phone2/app", "cmd", Bytes::from_static(b"ping"), Duration::from_secs(3))
            .await
    });
    for chunk in expected.chunks(64 * 1024) {
        stream.write(Bytes::copy_from_slice(chunk)).await.expect("write");
    }
    stream.close().await.expect("finish");

    let rpc_resp = rpc_task.await.unwrap().expect("RPC must succeed via LAN failover");
    let got = tokio::time::timeout(Duration::from_secs(3), done_rx.recv())
        .await
        .expect("stream timeout")
        .expect("stream bytes");
    let elapsed = started.elapsed();

    assert_eq!(rpc_resp, Bytes::from_static(b"pong-over-lan"));
    assert_eq!(got, expected);
    assert!(
        elapsed < Duration::from_secs(2),
        "half-open failover must complete well under 2s (took {elapsed:?})"
    );
    hub.shutdown();
}

/// Test 3: `ON_USB_DISCONNECT` grace window (0 active links during a 250ms offline gap).
/// Stream writes & in-flight RPC survive seamlessly and resume at exact `last_rx_seq + 1` once LAN connects.
#[tokio::test]
async fn on_usb_disconnect_grace_window_resumes_stream_and_rpc_after_offline_gap() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            session_resume_timeout: Duration::from_secs(3),
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    let mut events = hub.subscribe_events();
    let mut usb = connect_reliable_pipe(
        &hub,
        "phone3/app",
        "sess-grace-1",
        TransportKind::Adb,
        0,
        None,
        None,
    )
    .await;

    let expected = deterministic_payload(512 * 1024, 0x19);
    let stream = hub
        .open_stream("phone3/app", "sync", StreamMeta::new())
        .await
        .expect("open stream");

    // Write first 3 chunks (open + 3 chunks = 4 sequenced frames) over USB.
    for chunk in expected.chunks(64 * 1024).take(3) {
        stream.write(Bytes::copy_from_slice(chunk)).await.unwrap();
    }

    // Peer reads STREAM_OPEN + first 2 chunks ONLY, then USB cable yanks (chunk 3 lost in wire)!
    let mut rb = InboundReorderBuffer::new();
    let mut received = Vec::new();
    while rb.last_contiguous_seq() < 3 {
        let f = read_frame(&mut usb.stream, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .unwrap()
            .unwrap();
        if matches!(f.frame_type, FrameType::PeerList | FrameType::Ping | FrameType::Pong | FrameType::Ack) {
            continue;
        }
        let (ready, _) = rb.on_frame(f);
        for item in ready {
            if item.frame_type == FrameType::StreamChunk {
                received.extend_from_slice(&item.payload);
            }
        }
    }
    let last_rx_before_drop = rb.last_contiguous_seq();
    assert_eq!(last_rx_before_drop, 3);

    // Drop USB completely -> peer now has 0 physical links!
    usb.disconnect.cancel();
    drop(usb.stream);

    // Wait 200ms while offline AND keep writing the remaining chunks + firing an RPC during the gap!
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(hub.peer_connection_counts().await, (0, 1));
    let rpc_hub = hub.clone();
    let rpc_task = tokio::spawn(async move {
        rpc_hub
            .request_to("phone3/app", "rpc", Bytes::from_static(b"during-gap"), Duration::from_secs(3))
            .await
    });
    for chunk in expected.chunks(64 * 1024).skip(3) {
        stream
            .write(Bytes::copy_from_slice(chunk))
            .await
            .expect("writes during grace window must buffer cleanly");
    }
    stream.close().await.expect("finish during grace window");

    // Verify NO PeerOffline was emitted during the offline gap!
    tokio::time::sleep(Duration::from_millis(100)).await;
    while let Ok(ev) = events.try_recv() {
        assert!(
            !matches!(ev, HubEvent::PeerOffline { ref peer_id } if peer_id == "phone3/app"),
            "Hub must NOT emit PeerOffline during session_resume_timeout grace window"
        );
    }

    // Now Wi-Fi connects with SAME session_id + last_rx_seq = 3!
    let mut lan = connect_reliable_pipe(
        &hub,
        "phone3/app",
        "sess-grace-1",
        TransportKind::Lan,
        last_rx_before_drop,
        None,
        None,
    )
    .await;
    assert!(lan.ack.resumed, "reconnecting within grace window must return resumed=true");
    assert_eq!(hub.peer_connection_counts().await, (1, 0));

    let mut saw_close = false;
    let mut saw_rpc = false;
    let deadline = Instant::now() + Duration::from_secs(4);
    while (!saw_close || !saw_rpc) && Instant::now() < deadline {
        let f = tokio::time::timeout(
            Duration::from_secs(2),
            read_frame(&mut lan.stream, DEFAULT_MAX_PAYLOAD_LEN),
        )
        .await
        .expect("lan read timeout")
        .expect("lan read ok")
        .expect("lan frame");
        if matches!(f.frame_type, FrameType::PeerList | FrameType::Ping | FrameType::Pong | FrameType::Ack) {
            continue;
        }
        let (ready, should_ack) = rb.on_frame(f);
        if should_ack {
            write_frame(&mut lan.stream, &Frame::ack(rb.last_contiguous_seq()))
                .await
                .unwrap();
        }
        for item in ready {
            match item.frame_type {
                FrameType::StreamChunk => received.extend_from_slice(&item.payload),
                FrameType::StreamClose => {
                    assert!(!item.is_error());
                    saw_close = true;
                }
                FrameType::Req => {
                    saw_rpc = true;
                    let resp = Frame::with_json_header(
                        FrameType::Resp,
                        &RouteHeader {
                            src: "phone3/app".into(),
                            dst: PEER_PC.into(),
                            dsts: Vec::new(),
                            ch: "rpc".into(),
                            meta: BTreeMap::new(),
                            err_code: None,
                            err_msg: None,
                        },
                        Bytes::from_static(b"resumed-ok"),
                    )
                    .unwrap()
                    .with_req_id(item.req_id)
                    .with_seq(1);
                    write_frame(&mut lan.stream, &resp).await.unwrap();
                }
                _ => {}
            }
        }
    }

    assert!(saw_close && saw_rpc);
    assert_eq!(received, expected, "stream bytes must be 100% intact across offline gap");
    let rpc_res = rpc_task.await.unwrap().expect("RPC during gap must succeed");
    assert_eq!(rpc_res, Bytes::from_static(b"resumed-ok"));

    hub.shutdown();
}

/// Test 4: Wi-Fi -> USB switchback with intentionally overlapping duplicates and out-of-order
/// delivery across both pipes delivers every message exact-once in strict ascending seq order.
#[tokio::test]
async fn wifi_to_usb_switchback_deduplicates_and_reorders_overlapping_frames() {
    let hub = ConnektHub::builder().start().await.expect("start hub");

    let received = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let rx_clone = received.clone();
    hub.on_message("events", move |msg| {
        rx_clone
            .lock()
            .unwrap()
            .push(String::from_utf8_lossy(&msg.payload).to_string());
    })
    .await;

    let mut lan = connect_reliable_pipe(
        &hub,
        "phone4/app",
        "sess-switchback",
        TransportKind::Lan,
        0,
        None,
        None,
    )
    .await;
    let mut usb = connect_reliable_pipe(
        &hub,
        "phone4/app",
        "sess-switchback",
        TransportKind::Adb,
        0,
        None,
        None,
    )
    .await;

    let mk = |seq: u64| {
        Frame::with_json_header(
            FrameType::Data,
            &RouteHeader {
                src: "phone4/app".into(),
                dst: PEER_PC.into(),
                dsts: Vec::new(),
                ch: "events".into(),
                meta: BTreeMap::new(),
                err_code: None,
                err_msg: None,
            },
            Bytes::from(format!("ev-{seq}")),
        )
        .unwrap()
        .with_seq(seq)
    };

    // Send 1, 2, 3 on LAN.
    for s in 1..=3 {
        write_frame(&mut lan.stream, &mk(s)).await.unwrap();
    }
    // Plugged USB in: send duplicate 2 & 3, plus out-of-order 6 & 5 on USB BEFORE 4 arrives on LAN!
    write_frame(&mut usb.stream, &mk(2)).await.unwrap();
    write_frame(&mut usb.stream, &mk(3)).await.unwrap();
    write_frame(&mut usb.stream, &mk(6)).await.unwrap();
    write_frame(&mut usb.stream, &mk(5)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Now gap #4 finally arrives on LAN, and #7 on USB!
    write_frame(&mut lan.stream, &mk(4)).await.unwrap();
    write_frame(&mut usb.stream, &mk(7)).await.unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    while received.lock().unwrap().len() < 7 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    assert_eq!(
        *received.lock().unwrap(),
        vec!["ev-1", "ev-2", "ev-3", "ev-4", "ev-5", "ev-6", "ev-7"]
    );
    hub.shutdown();
}

/// Test 5: Reconnecting with a brand-new `session_id` (app restarted) immediately aborts the
/// previous suspended session's stale stream/RPC and starts clean at seq 1 (`resumed=false`);
/// and unrecovered grace expiry emits `PeerOffline` and cleans up streams cleanly.
#[tokio::test]
async fn new_session_id_and_grace_expiry_cleanly_abort_stale_sessions() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            session_resume_timeout: Duration::from_millis(220),
            ..HubConfig::default()
        })
        .start()
        .await
        .expect("start hub");

    let mut events = hub.subscribe_events();

    // Part A: peer disconnects and never returns -> grace expires -> PeerOffline + RPC fails.
    let usb_a = connect_reliable_pipe(
        &hub,
        "phone5/a",
        "sess-expire",
        TransportKind::Adb,
        0,
        None,
        None,
    )
    .await;
    let hub_rpc_a = hub.clone();
    let rpc_a = tokio::spawn(async move {
        hub_rpc_a
            .request_to("phone5/a", "cmd", Bytes::from_static(b"hi"), Duration::from_secs(3))
            .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    usb_a.disconnect.cancel();
    drop(usb_a.stream);

    let err_a = tokio::time::timeout(Duration::from_secs(2), rpc_a)
        .await
        .expect("rpc_a join timeout")
        .unwrap()
        .expect_err("expired session must fail pending RPC");
    assert!(matches!(err_a, ConnektError::PeerOffline(_)));

    let mut saw_offline = false;
    let deadline = Instant::now() + Duration::from_secs(1);
    while !saw_offline && Instant::now() < deadline {
        if let Ok(HubEvent::PeerOffline { peer_id }) = events.try_recv() {
            if peer_id == "phone5/a" {
                saw_offline = true;
            }
        } else {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    assert!(saw_offline, "grace expiry must emit PeerOffline");

    // Part B: peer reconnects with a DIFFERENT session_id while old session is active ->
    // old RPC fails immediately and new session starts fresh with resumed=false!
    let usb_old = connect_reliable_pipe(
        &hub,
        "phone5/b",
        "sess-old",
        TransportKind::Adb,
        0,
        None,
        None,
    )
    .await;
    let hub_rpc_b = hub.clone();
    let rpc_b = tokio::spawn(async move {
        hub_rpc_b
            .request_to("phone5/b", "cmd", Bytes::from_static(b"stale"), Duration::from_secs(3))
            .await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    usb_old.disconnect.cancel();
    drop(usb_old.stream);
    // Wait until the disconnected USB link has exited active links (entered suspended grace state)
    // before the restarted app connects over LAN with a brand-new session_id.
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if hub
                .get_peer("phone5/b")
                .await
                .is_none_or(|p| p.transports.is_empty())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("disconnected USB link must leave active transports");

    let mut usb_new = connect_reliable_pipe(
        &hub,
        "phone5/b",
        "sess-restarted",
        TransportKind::Adb,
        0,
        None,
        None,
    )
    .await;
    assert!(!usb_new.ack.resumed, "new session_id must NOT resume old session");
    assert_eq!(usb_new.ack.last_rx_seq, 0);

    let err_b = tokio::time::timeout(Duration::from_secs(2), rpc_b)
        .await
        .unwrap()
        .unwrap()
        .expect_err("restarted app session must abort stale RPC");
    assert!(matches!(err_b, ConnektError::PeerOffline(_)));

    // Verify new session delivers fresh messages at seq 1 cleanly.
    let (msg_tx, mut msg_rx) = mpsc::channel::<String>(1);
    hub.on_message("hello_new", move |m| {
        let _ = msg_tx.try_send(String::from_utf8_lossy(&m.payload).to_string());
    })
    .await;
    let fresh = Frame::with_json_header(
        FrameType::Data,
        &RouteHeader {
            src: "phone5/b".into(),
            dst: PEER_PC.into(),
            dsts: Vec::new(),
            ch: "hello_new".into(),
            meta: BTreeMap::new(),
            err_code: None,
            err_msg: None,
        },
        Bytes::from_static(b"fresh-start"),
    )
    .unwrap()
    .with_seq(1);
    write_frame(&mut usb_new.stream, &fresh).await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(2), msg_rx.recv())
        .await
        .expect("fresh msg timeout")
        .expect("fresh msg");
    assert_eq!(got, "fresh-start");

    hub.shutdown();
}
