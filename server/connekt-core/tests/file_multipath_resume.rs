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
use connekt_hub::{
    fast_fingerprint_file, ConnektHub, FileSaveOptions, FileSegmentState, FileSendOptions,
    FileStage, HubConfig,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::DuplexStream;
use tokio_util::sync::CancellationToken;

struct MpLink {
    stream: DuplexStream,
    disconnect: CancellationToken,
}

async fn connect_mp(
    hub: &ConnektHub,
    peer_id: &str,
    session_id: &str,
    transport: TransportKind,
) -> MpLink {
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
        last_rx_seq: 0,
        stream_rx_seqs: BTreeMap::new(),
    };
    write_frame(
        &mut client_side,
        &Frame::with_json_header(FrameType::Hello, &hello, Bytes::new()).unwrap(),
    )
    .await
    .unwrap();
    let ack_frame = read_frame(&mut client_side, DEFAULT_MAX_PAYLOAD_LEN)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ack_frame.frame_type, FrameType::HelloAck);
    let ack: HelloAckHeader = ack_frame.parse_header().unwrap();
    assert!(ack.caps.iter().any(|c| c == CAP_MULTIPATH_V1));
    MpLink {
        stream: client_side,
        disconnect,
    }
}

#[tokio::test]
async fn pc_to_peer_multipath_splits_blocks_across_usb_and_lan_and_reports_segments() {
    send_to_multipath_peer(PeerProfile::Normal).await;
}

#[tokio::test]
async fn advancing_receiver_verification_preserves_the_commit_deadline() {
    send_to_multipath_peer(PeerProfile::SlowVerification).await;
}

#[tokio::test]
async fn fast_usb_is_not_held_up_by_a_slow_wifi_file_worker() {
    send_to_multipath_peer(PeerProfile::SlowWifi).await;
}

#[tokio::test]
async fn both_paths_share_the_receivers_disk_window() {
    send_to_multipath_peer(PeerProfile::BoundedDisk).await;
}

#[tokio::test]
async fn short_file_truncation_during_transmission_fails_without_a_saved_receipt() {
    send_to_multipath_peer(PeerProfile::ShortSourceTruncated).await;
}

#[tokio::test]
async fn short_file_rewrite_during_transmission_fails_without_a_saved_receipt() {
    send_to_multipath_peer(PeerProfile::ShortSourceRewritten).await;
}

#[derive(Clone, Copy, PartialEq)]
enum PeerProfile {
    ShortSourceTruncated,
    ShortSourceRewritten,
    Normal,
    SlowVerification,
    SlowWifi,
    BoundedDisk,
}

async fn send_to_multipath_peer(profile: PeerProfile) {
    const MIB: usize = 1024 * 1024;
    let mutate = matches!(profile, PeerProfile::ShortSourceTruncated | PeerProfile::ShortSourceRewritten);
    let mut changed = false;
    let slow_verify = profile == PeerProfile::SlowVerification;
    let slow_wifi = profile == PeerProfile::SlowWifi;
    let bounded_disk = profile == PeerProfile::BoundedDisk;
    let disk_window = 512 * 1024;
    let hub = ConnektHub::builder()
        .with_config(HubConfig::default())
        .start()
        .await
        .unwrap();

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let src_path = dir.join("big.bin");
    let size = if slow_wifi { 16 * MIB } else { 3 * MIB };
    let payload: Vec<u8> = (0..size).map(|i| ((i * 31) % 251) as u8).collect();
    std::fs::write(&src_path, &payload).unwrap();
    let expected_sha = format!("{:x}", Sha256::digest(&payload));

    let usb = connect_mp(&hub, "mp-phone/app", "sess-f1", TransportKind::Adb).await;
    let lan = connect_mp(&hub, "mp-phone/app", "sess-f1", TransportKind::Lan).await;

    let observed_progress = Arc::new(Mutex::new(Vec::new()));
    let prog_ref = observed_progress.clone();
    let hub_ref = hub.clone();
    let send_path = src_path.clone();
    let mut send_task = tokio::spawn(async move {
        hub_ref
            .channel("drop")
            .send_file_to_with(
                "mp-phone/app",
                &send_path,
                FileSendOptions {
                    timeout: if slow_verify {
                        Duration::from_millis(300)
                    } else {
                        Duration::from_secs(30)
                    },
                    on_progress: Some(Arc::new(move |p| {
                        prog_ref.lock().unwrap().push(p);
                    })),
                    ..Default::default()
                },
            )
            .await
    });

    // Mock peer implementing `file_multipath_v1` over both USB and LAN links concurrently.
    // Spawn dedicated reader tasks so `read_frame` is never cancelled mid-frame in `tokio::select!`.
    let (usb_rd, mut usb_wr) = tokio::io::split(usb.stream);
    let (lan_rd, mut lan_wr) = tokio::io::split(lan.stream);
    let (frame_tx, mut frame_rx) = tokio::sync::mpsc::channel::<(&'static str, Option<Frame>)>(64);
    for (name, mut rd) in [("usb", usb_rd), ("lan", lan_rd)] {
        let tx = frame_tx.clone();
        tokio::spawn(async move {
            loop {
                match read_frame(&mut rd, DEFAULT_MAX_PAYLOAD_LEN).await {
                    Ok(Some(f)) => {
                        if slow_wifi && name == "lan" && f.frame_type == FrameType::StreamChunk {
                            // Limit reads and the corresponding ACKs on this pipe alone.
                            let seconds = f.payload.len() as f64 / (2 * MIB) as f64;
                            tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
                        }
                        if tx.send((name, Some(f))).await.is_err() {
                            break;
                        }
                    }
                    _ => {
                        let _ = tx.send((name, None)).await;
                        break;
                    }
                }
            }
        });
    }
    drop(frame_tx);

    let assembled = Arc::new(Mutex::new(vec![0u8; size]));
    let received_groups = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
    let mut stream_buffers: HashMap<u32, (String, Vec<u8>, Option<(u64, usize)>)> = HashMap::new();
    let mut lane0_seq_out = 0u64;
    let mut seen = std::collections::HashSet::<u64>::new();
    let mut unique_bytes = 0;
    let mut reported_written = 0;
    let mut disk_polls = 0;
    let mut wifi_wire_bytes = 0;
    let mut wifi_bytes_at_last_usb_block = 0;
    let started = tokio::time::Instant::now();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut committed = false;
    let mut verified_steps = 0;
    while !committed && tokio::time::Instant::now() < deadline {
        let recv = tokio::select! {
            result = &mut send_task, if mutate => {
                assert!(changed);
                let error = result.unwrap().expect_err("a changed source must not produce a receipt");
                let changed_source = matches!(&error, connekt_hub::ConnektError::InvalidArgument(reason)
                    if reason == "Source changed during transfer");
                let truncated_source = matches!(&error, connekt_hub::ConnektError::Io(err)
                    if err.kind() == std::io::ErrorKind::UnexpectedEof);
                assert!(changed_source || truncated_source, "{error}");
                hub.shutdown();
                return;
            }
            frame = tokio::time::timeout_at(deadline, frame_rx.recv()) => frame,
        };
        let Ok(Some((link_name, Some(frame)))) = recv else {
            break;
        };
        if frame.has_seq() {
            let dom = match frame.frame_type {
                FrameType::StreamOpen | FrameType::StreamChunk | FrameType::StreamClose => frame.stream_id,
                _ => 0,
            };
            let ack = Frame::ack_for_stream(dom, frame.seq);
            let target = if link_name == "usb" { &mut usb_wr } else { &mut lan_wr };
            let _ = write_frame(target, &ack).await;
        }
        match frame.frame_type {
            FrameType::Ping => {
                let pong = Frame { payload: frame.payload, ..Frame::new(FrameType::Pong) };
                let target = if link_name == "usb" { &mut usb_wr } else { &mut lan_wr };
                let _ = write_frame(target, &pong).await;
            }
            FrameType::Req => {
                let route: RouteHeader = frame.parse_header().unwrap();
                let req: Value = serde_json::from_slice(&frame.payload).unwrap();
                let reply = match req["op"].as_str() {
                    Some("offer") => {
                        assert_eq!(req["multipath"].as_bool(), Some(true));
                        assert_eq!(req["verify_progress_v1"], true);
                        assert!(req["fingerprint"].as_str().unwrap().starts_with("fp1:"));
                        let mut reply = json!({
                            "status": "accepted",
                            "window": 262144,
                            "verify_progress_v1": slow_verify,
                            "multipath": true,
                            "chunk_size": if slow_wifi { MIB } else { 262144 },
                            "completed_ranges": [],
                        });
                        if bounded_disk { reply["receiver_window"] = json!(disk_window); }
                        reply
                    }
                    Some("progress") if bounded_disk => {
                        // Transport ACKs continue while the disk initially makes no progress.
                        disk_polls += 1;
                        if disk_polls > 3 { reported_written = unique_bytes; }
                        json!({"status":"receiving","bytes":reported_written})
                    }
                    Some("commit") => {
                        assert!(!mutate, "a changed source reached the file commit");
                        let total_rx = unique_bytes;
                        if total_rx < size {
                            json!({"status": "receiving", "bytes": total_rx})
                        } else if slow_verify && verified_steps < 9 {
                            tokio::time::sleep(Duration::from_millis(45)).await;
                            verified_steps += 1;
                            json!({"status":"receiving","bytes":total_rx,"verified_bytes":size * verified_steps / 10})
                        } else {
                            let got_sha = format!("{:x}", Sha256::digest(&*assembled.lock().unwrap()));
                            assert_eq!(got_sha, expected_sha);
                            assert_eq!(req["sha256"].as_str(), Some(expected_sha.as_str()));
                            committed = true;
                            json!({
                                "status": "saved",
                                "id": req["id"],
                                "name": "big.bin",
                                "size": size,
                                "sha256": expected_sha,
                            })
                        }
                    }
                    _ => json!({"status": "receiving", "bytes": 0}),
                };
                lane0_seq_out += 1;
                let resp_route = RouteHeader {
                    src: "mp-phone/app".into(),
                    dst: PEER_PC.into(),
                    dsts: Vec::new(),
                    ch: route.ch,
                    meta: BTreeMap::new(),
                    err_code: None,
                    err_msg: None,
                };
                let resp = Frame::with_json_header(
                    FrameType::Resp,
                    &resp_route,
                    Bytes::from(reply.to_string()),
                )
                .unwrap()
                .with_req_id(frame.req_id)
                .with_seq(lane0_seq_out);
                let target = if link_name == "usb" { &mut usb_wr } else { &mut lan_wr };
                write_frame(target, &resp).await.unwrap();
            }
            FrameType::StreamOpen => {
                let route: RouteHeader = frame.parse_header().unwrap();
                let grp = route
                    .meta
                    .get("_mp_group")
                    .cloned()
                    .unwrap_or_else(|| link_name.to_string());
                stream_buffers.insert(frame.stream_id, (grp, Vec::new(), None));
            }
            FrameType::StreamChunk => {
                if mutate && !changed {
                    use std::io::Write;
                    let mut source = std::fs::OpenOptions::new().write(true).open(&src_path).unwrap();
                    match profile {
                        PeerProfile::ShortSourceTruncated => source.set_len(32 * 1024).unwrap(),
                        PeerProfile::ShortSourceRewritten => {
                            source.write_all(b"changed after transmission began").unwrap();
                            // Give this rewrite a distinct modification time on coarse filesystems.
                            let timestamp = std::time::SystemTime::now() + Duration::from_secs(2);
                            source.set_modified(timestamp).unwrap();
                        }
                        _ => unreachable!(),
                    }
                    changed = true;
                }
                if slow_wifi {
                    assert!(frame.payload.len() <= 65536);
                    if link_name == "lan" {
                        wifi_wire_bytes += frame.payload.len();
                    }
                }
                if let Some((grp, buf, cur)) = stream_buffers.get_mut(&frame.stream_id) {
                    buf.extend_from_slice(&frame.payload);
                    loop {
                        if cur.is_none() {
                            if buf.len() < 12 {
                                break;
                            }
                            let off = u64::from_be_bytes(buf[0..8].try_into().unwrap());
                            let len = u32::from_be_bytes(buf[8..12].try_into().unwrap()) as usize;
                            buf.drain(..12);
                            *cur = Some((off, len));
                        }
                        let (off, need) = cur.unwrap();
                        if buf.len() < need {
                            break;
                        }
                        let block: Vec<u8> = buf.drain(..need).collect();
                        *cur = None;
                        assembled.lock().unwrap()[off as usize..off as usize + need]
                            .copy_from_slice(&block);
                        if seen.insert(off) {
                            unique_bytes += need;
                            if bounded_disk {
                                assert!(unique_bytes - reported_written <= disk_window);
                            }
                            *received_groups.lock().unwrap().entry(grp.clone()).or_insert(0) += need;
                            if link_name == "usb" {
                                wifi_bytes_at_last_usb_block = wifi_wire_bytes;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let receipt = send_task.await.unwrap().expect("send succeeded");
    assert_eq!(receipt.size, size as u64);
    assert_eq!(receipt.sha256, expected_sha);
    if bounded_disk { assert!(disk_polls > 3); }

    if slow_wifi {
        let tail_bytes = wifi_wire_bytes - wifi_bytes_at_last_usb_block;
        eprintln!("slow Wi-Fi file: {wifi_wire_bytes} bytes on Wi-Fi, {tail_bytes} after USB's last useful block, elapsed {:?}", started.elapsed());
        assert!(wifi_wire_bytes > 0, "the slow path must have carried file data");
        assert!(tail_bytes <= MIB, "Wi-Fi still had {tail_bytes} bytes to drain after USB finished");
    }

    let groups = received_groups.lock().unwrap();
    let total_rx: usize = groups.values().sum();
    assert_eq!(total_rx, size);
    assert!(
        groups.contains_key("usb") && groups.contains_key("lan"),
        "expected both usb and lan workers to carry blocks, got {:?}",
        *groups
    );

    let events = observed_progress.lock().unwrap();
    let final_ev = events.last().expect("at least one progress event");
    assert_eq!(final_ev.stage, FileStage::Saved);
    assert!(final_ev.by_path.contains_key("usb"));
    assert!(final_ev.by_path.contains_key("lan"));
    assert!(!final_ev.segments.is_empty());

    hub.shutdown();
}

#[tokio::test]
async fn receiver_auto_resumes_across_disconnect_via_fast_fingerprint_and_rejects_modified_file() {
    verify_resume(false).await;
}

#[tokio::test]
async fn interrupt_preserves_checkpoint_and_receiver_counts_each_chunks_actual_path() {
    verify_resume(true).await;
}

async fn verify_resume(interrupt: bool) {
    let hub = ConnektHub::builder()
        .with_config(HubConfig::default())
        .start()
        .await
        .unwrap();

    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    let inbox_dir = dir.join("inbox");
    std::fs::create_dir_all(&inbox_dir).unwrap();

    let src_path = dir.join("resume_me.bin");
    let size = 1024 * 1024usize; // 1 MiB (>= RESUME_MIN_FILE_BYTES)
    let payload: Vec<u8> = (0..size).map(|i| ((i * 17 + 3) % 251) as u8).collect();
    std::fs::write(&src_path, &payload).unwrap();
    let expected_sha = format!("{:x}", Sha256::digest(&payload));
    let (_, fp) = fast_fingerprint_file(&src_path).unwrap();

    let rx_progress = Arc::new(Mutex::new(Vec::new()));
    let rx_prog_clone = rx_progress.clone();
    let inbox_clone = inbox_dir.clone();
    hub.channel("uploads")
        .on_file(move |file| {
            let d = inbox_clone.clone();
            let p = rx_prog_clone.clone();
            async move {
                file.save_to_with(
                    d,
                    FileSaveOptions {
                        on_progress: Some(Arc::new(move |ev| {
                            p.lock().unwrap().push(ev);
                        })),
                        ..Default::default()
                    },
                )
                .await
            }
        })
        .await
        .unwrap();

    // Attempt 1: send first 512 KiB of 1 MiB file, then abruptly disconnect (simulate crash/unplug)!
    let mut link1 = connect_mp(&hub, "mob/app", "sess-r1", TransportKind::Lan).await;
    let route = RouteHeader {
        src: "mob/app".into(),
        dst: PEER_PC.into(),
        dsts: Vec::new(),
        ch: "__connekt.file.v1/uploads".into(),
        meta: BTreeMap::new(),
        err_code: None,
        err_msg: None,
    };
    let offer1 = json!({
        "op": "offer",
        "id": "auto-1",
        "attempt": "att-1",
        "name": "resume_me.bin",
        "size": size,
        "fingerprint": fp,
        "multipath": true,
        "chunk_size": 262144,
    });
    write_frame(
        &mut link1.stream,
        &Frame::with_json_header(FrameType::Req, &route, Bytes::from(offer1.to_string()))
            .unwrap()
            .with_req_id(1)
            .with_seq(1),
    )
    .await
    .unwrap();

    let mut accepted1: Option<Value> = None;
    while accepted1.is_none() {
        let f = read_frame(&mut link1.stream, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .unwrap()
            .unwrap();
        if f.frame_type == FrameType::Resp && f.req_id == 1 {
            accepted1 = Some(serde_json::from_slice(&f.payload).unwrap());
        }
    }
    let acc1 = accepted1.unwrap();
    assert_eq!(acc1["status"], "accepted");
    assert_eq!(acc1["multipath"], true);
    assert_eq!(acc1["completed_ranges"], json!([]));

    if interrupt {
        // An independent Hub shares the same destination and sees the same source.
        // Its application file ID and attempt ID have no bearing on resume ownership.
        let other = ConnektHub::builder()
            .with_config(HubConfig::default())
            .start()
            .await
            .unwrap();
        let shared = inbox_dir.clone();
        other
            .channel("uploads")
            .on_file(move |file| {
                let shared = shared.clone();
                async move { file.save_to(shared).await }
            })
            .await
            .unwrap();
        let mut competing_link =
            connect_mp(&other, "mob/app", "session-elsewhere", TransportKind::Lan).await;
        let mut competing_offer = offer1.clone();
        competing_offer["id"] = "other-hub-file".into();
        competing_offer["attempt"] = "other-hub-attempt".into();
        write_frame(
            &mut competing_link.stream,
            &Frame::with_json_header(FrameType::Req, &route, competing_offer.to_string())
                .unwrap()
                .with_req_id(21)
                .with_seq(1),
        )
        .await
        .unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let f = read_frame(&mut competing_link.stream, DEFAULT_MAX_PAYLOAD_LEN)
                    .await
                    .unwrap()
                    .unwrap();
                if f.frame_type == FrameType::Resp && f.req_id == 21 {
                    break serde_json::from_slice::<Value>(&f.payload).unwrap();
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(
            reply,
            json!({"status":"failed","reason":"QUEUE_FULL","detail":"checkpoint busy"})
        );
        other.shutdown();
    }

    // Open multipath stream and send ONLY the first 512 KiB (two 256 KiB blocks).
    let mut open_meta = BTreeMap::new();
    open_meta.insert("file".into(), "1".into());
    open_meta.insert("mp".into(), "1".into());
    open_meta.insert("id".into(), "auto-1".into());
    open_meta.insert("attempt".into(), "att-1".into());
    open_meta.insert("_mp_group".into(), "lan".into());
    let stream_route = RouteHeader {
        src: "mob/app".into(),
        dst: PEER_PC.into(),
        dsts: Vec::new(),
        ch: "__connekt.file.v1/uploads".into(),
        meta: open_meta,
        err_code: None,
        err_msg: None,
    };
    let mut sseq = 1u64;
    write_frame(
        &mut link1.stream,
        &Frame::with_json_header(FrameType::StreamOpen, &stream_route, Bytes::new())
            .unwrap()
            .with_stream_id(1)
            .with_seq(sseq),
    )
    .await
    .unwrap();
    sseq += 1;

    for block_idx in 0..2u64 {
        let off = block_idx * 262144;
        let len = 262144u32;
        let mut framed = Vec::with_capacity(12 + len as usize);
        framed.extend_from_slice(&off.to_be_bytes());
        framed.extend_from_slice(&len.to_be_bytes());
        framed.extend_from_slice(&payload[off as usize..off as usize + len as usize]);
        for piece in framed.chunks(64 * 1024) {
            write_frame(
                &mut link1.stream,
                &Frame {
                    stream_id: 1,
                    payload: Bytes::copy_from_slice(piece),
                    ..Frame::new(FrameType::StreamChunk)
                }
                .with_seq(sseq),
            )
            .await
            .unwrap();
            sseq += 1;
        }
    }
    // Wait briefly for receiver to write both blocks, then abruptly drop link1 (no commit, no cancel)!
    tokio::time::sleep(Duration::from_millis(200)).await;
    if interrupt {
        let request = json!({"op":"interrupt","id":"auto-1","attempt":"att-1"});
        write_frame(
            &mut link1.stream,
            &Frame::with_json_header(FrameType::Req, &route, request.to_string())
                .unwrap()
                .with_req_id(12)
                .with_seq(2),
        )
        .await
        .unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let f = read_frame(&mut link1.stream, DEFAULT_MAX_PAYLOAD_LEN)
                    .await
                    .unwrap()
                    .unwrap();
                if f.frame_type == FrameType::Resp && f.req_id == 12 {
                    break serde_json::from_slice::<Value>(&f.payload).unwrap();
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(reply["status"], "cancelled");
    }
    link1.disconnect.cancel();
    drop(link1.stream);
    tokio::time::sleep(Duration::from_millis(250)).await;

    // Attempt 2: brand new session & brand new random id ("auto-2"!), SAME file fingerprint!
    let mut link2 = connect_mp(&hub, "mob/app", "sess-r2", TransportKind::Adb).await;
    let offer2 = json!({
        "op": "offer",
        "id": "auto-2",
        "attempt": "att-2",
        "name": "resume_me.bin",
        "size": size,
        "fingerprint": fp,
        "multipath": true,
        "chunk_size": 262144,
    });
    write_frame(
        &mut link2.stream,
        &Frame::with_json_header(FrameType::Req, &route, Bytes::from(offer2.to_string()))
            .unwrap()
            .with_req_id(10)
            .with_seq(1),
    )
    .await
    .unwrap();

    let mut accepted2: Option<Value> = None;
    while accepted2.is_none() {
        let f = read_frame(&mut link2.stream, DEFAULT_MAX_PAYLOAD_LEN)
            .await
            .unwrap()
            .unwrap();
        if f.frame_type == FrameType::Resp && f.req_id == 10 {
            accepted2 = Some(serde_json::from_slice(&f.payload).unwrap());
        }
    }
    let acc2 = accepted2.unwrap();
    assert_eq!(acc2["status"], "accepted");
    assert_eq!(
        acc2["completed_ranges"],
        json!([[0, 524288]]),
        "receiver must auto-resume the first 512 KiB by fast fingerprint without reusing id!"
    );

    // Send ONLY the missing second half [524288, 1048576) over USB!
    let mut open_meta2 = BTreeMap::new();
    open_meta2.insert("file".into(), "1".into());
    open_meta2.insert("mp".into(), "1".into());
    open_meta2.insert("id".into(), "auto-2".into());
    open_meta2.insert("attempt".into(), "att-2".into());
    open_meta2.insert("_mp_group".into(), "usb".into());
    let stream_route2 = RouteHeader {
        src: "mob/app".into(),
        dst: PEER_PC.into(),
        dsts: Vec::new(),
        ch: "__connekt.file.v1/uploads".into(),
        meta: open_meta2,
        err_code: None,
        err_msg: None,
    };
    let mut sseq2 = 1u64;
    write_frame(
        &mut link2.stream,
        &Frame::with_json_header(FrameType::StreamOpen, &stream_route2, Bytes::new())
            .unwrap()
            .with_stream_id(3)
            .with_seq(sseq2),
    )
    .await
    .unwrap();
    sseq2 += 1;

    let mut second_lan = if interrupt {
        Some(connect_mp(&hub, "mob/app", "sess-r2", TransportKind::Lan).await)
    } else {
        None
    };
    for block_idx in 2..4u64 {
        let off = block_idx * 262144;
        let len = 262144u32;
        let mut framed = Vec::with_capacity(12 + len as usize);
        framed.extend_from_slice(&off.to_be_bytes());
        framed.extend_from_slice(&len.to_be_bytes());
        framed.extend_from_slice(&payload[off as usize..off as usize + len as usize]);
        for (piece_index, piece) in framed.chunks(64 * 1024).enumerate() {
            let target = match &mut second_lan {
                Some(lan) if piece_index == 1 => &mut lan.stream,
                _ => &mut link2.stream,
            };
            write_frame(
                target,
                &Frame {
                    stream_id: 3,
                    payload: Bytes::copy_from_slice(piece),
                    ..Frame::new(FrameType::StreamChunk)
                }
                .with_seq(sseq2),
            )
            .await
            .unwrap();
            sseq2 += 1;
        }
    }
    write_frame(
        &mut link2.stream,
        &Frame {
            stream_id: 3,
            ..Frame::new(FrameType::StreamClose)
        }
        .with_seq(sseq2),
    )
    .await
    .unwrap();

    if let Some(mut lan) = second_lan {
        write_frame(&mut lan.stream, &Frame::new(FrameType::Ping))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let f = read_frame(&mut lan.stream, DEFAULT_MAX_PAYLOAD_LEN)
                    .await
                    .unwrap()
                    .unwrap();
                if f.frame_type == FrameType::Pong {
                    break;
                }
            }
        })
        .await
        .unwrap();
        lan.disconnect.cancel();
        tokio::time::timeout(Duration::from_secs(2), async {
            while hub.get_peer("mob/app").await.unwrap().transports.len() != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    // Commit (retry while receiver replies "receiving", just like `send.rs::commit_transfer`).
    let commit = json!({
        "op": "commit",
        "id": "auto-2",
        "attempt": "att-2",
        "size": size,
        "sha256": expected_sha,
    });
    let mut saved: Option<Value> = None;
    let mut next_req_id = 11u32;
    let mut next_lane0_seq = 2u64;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while saved.is_none() && tokio::time::Instant::now() < deadline {
        write_frame(
            &mut link2.stream,
            &Frame::with_json_header(FrameType::Req, &route, Bytes::from(commit.to_string()))
                .unwrap()
                .with_req_id(next_req_id)
                .with_seq(next_lane0_seq),
        )
        .await
        .unwrap();
        let req_id = next_req_id;
        next_req_id += 1;
        next_lane0_seq += 1;
        loop {
            let f = read_frame(&mut link2.stream, DEFAULT_MAX_PAYLOAD_LEN)
                .await
                .unwrap()
                .unwrap();
            if f.frame_type == FrameType::Resp && f.req_id == req_id {
                let v: Value = serde_json::from_slice(&f.payload).unwrap();
                if v["status"] == "saved" {
                    saved = Some(v);
                } else {
                    assert_eq!(v["status"], "receiving", "unexpected commit reply: {v}");
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                break;
            }
        }
    }
    let saved = saved.expect("expected saved receipt after resumed transfer");
    assert_eq!(saved["sha256"], expected_sha);

    // Final saved file must match byte-for-byte, and NO .part / .ckresume.json files remain!
    let final_bytes = std::fs::read(inbox_dir.join("resume_me.bin")).unwrap();
    assert_eq!(final_bytes, payload);
    let remaining: Vec<_> = std::fs::read_dir(&inbox_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(
        remaining
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>(),
        [
            ".connekt-checkpoint-coordinator-0",
            ".connekt-file-state",
            "resume_me.bin"
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );
    assert_eq!(
        std::fs::read_dir(inbox_dir.join(".connekt-file-state"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect::<std::collections::BTreeSet<_>>(),
        ["leases-v1", "owner"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );

    // Receiver progress must have reported resumed_bytes == 524288 and a Resumed segment + usb Done segment!
    let prog = rx_progress.lock().unwrap();
    assert!(prog.iter().any(|p| p.resumed_bytes == 524288
        && p.segments.iter().any(|s| s.state == FileSegmentState::Resumed && s.end == 524288)
        && p.segments.iter().any(|s| s.transport == "usb" && s.state == FileSegmentState::Done)));

    if interrupt {
        let done = prog.iter().find(|p| p.stage == FileStage::Saved).unwrap();
        assert_eq!(done.by_path["lan"].bytes, 2 * 65536);
        assert_eq!(done.by_path["usb"].bytes, 524288 - 2 * 65536);
    }
    // Verify modified file (1 byte changed in middle) produces a different fast fingerprint and
    // starts fresh without reusing any stale checkpoint.
    let mut modified = payload.clone();
    modified[size / 2] ^= 0xFF;
    let mod_path = dir.join("resume_me_mod.bin");
    std::fs::write(&mod_path, &modified).unwrap();
    let (_, fp_mod) = fast_fingerprint_file(&mod_path).unwrap();
    assert_ne!(fp, fp_mod);

    hub.shutdown();
}

#[tokio::test]
async fn pc_to_peer_multipath_survives_mid_transfer_usb_drop_via_lan() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig::default())
        .start()
        .await
        .unwrap();

    let dir = std::env::temp_dir().join(format!("ck-mp-drop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let src_path = dir.join("failover.bin");
    let size = 3 * 1024 * 1024usize;
    let payload: Vec<u8> = (0..size).map(|i| ((i * 53 + 7) % 251) as u8).collect();
    std::fs::write(&src_path, &payload).unwrap();
    let expected_sha = format!("{:x}", Sha256::digest(&payload));

    let usb = connect_mp(&hub, "mp-drop/app", "sess-d1", TransportKind::Adb).await;
    let lan = connect_mp(&hub, "mp-drop/app", "sess-d1", TransportKind::Lan).await;

    let hub_ref = hub.clone();
    let send_path = src_path.clone();
    let send_task = tokio::spawn(async move {
        hub_ref
            .channel("drop")
            .send_file_to("mp-drop/app", &send_path)
            .await
    });

    let (usb_rd, mut usb_wr) = tokio::io::split(usb.stream);
    let (lan_rd, mut lan_wr) = tokio::io::split(lan.stream);
    let (frame_tx, mut frame_rx) = tokio::sync::mpsc::channel::<(&'static str, Option<Frame>)>(64);
    for (name, mut rd) in [("usb", usb_rd), ("lan", lan_rd)] {
        let tx = frame_tx.clone();
        tokio::spawn(async move {
            loop {
                match read_frame(&mut rd, DEFAULT_MAX_PAYLOAD_LEN).await {
                    Ok(Some(f)) => {
                        if tx.send((name, Some(f))).await.is_err() {
                            break;
                        }
                    }
                    _ => {
                        let _ = tx.send((name, None)).await;
                        break;
                    }
                }
            }
        });
    }
    drop(frame_tx);

    let assembled = Arc::new(Mutex::new(vec![0u8; size]));
    let mut completed_offsets: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut completed_bytes = 0usize;
    let mut stream_buffers: HashMap<u32, (Vec<u8>, Option<(u64, usize)>)> = HashMap::new();
    let mut rx_stream_seq: HashMap<u32, u64> = HashMap::new();
    let mut lane0_seq_out = 0u64;
    let mut usb_dropped = false;
    let mut usb_bytes = 0usize;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut committed = false;
    while !committed && tokio::time::Instant::now() < deadline {
        let recv = tokio::time::timeout_at(deadline, frame_rx.recv()).await;
        let Ok(Some((link_name, frame_opt))) = recv else {
            break;
        };
        if link_name == "usb" && usb_dropped {
            continue;
        }
        let Some(frame) = frame_opt else {
            if link_name == "usb" {
                usb_dropped = true;
                continue;
            }
            break;
        };
        if frame.has_seq() {
            let dom = match frame.frame_type {
                FrameType::StreamOpen | FrameType::StreamChunk | FrameType::StreamClose => frame.stream_id,
                _ => 0,
            };
            let ack = Frame::ack_for_stream(dom, frame.seq);
            let target = if link_name == "usb" { &mut usb_wr } else { &mut lan_wr };
            let _ = write_frame(target, &ack).await;
        }
        match frame.frame_type {
            FrameType::Ping => {
                let pong = Frame { payload: frame.payload, ..Frame::new(FrameType::Pong) };
                let target = if link_name == "usb" { &mut usb_wr } else { &mut lan_wr };
                let _ = write_frame(target, &pong).await;
            }
            FrameType::Req => {
                let route: RouteHeader = frame.parse_header().unwrap();
                let req: Value = serde_json::from_slice(&frame.payload).unwrap();
                let reply = match req["op"].as_str() {
                    Some("offer") => json!({
                        "status": "accepted",
                        "window": 262144,
                        "multipath": true,
                        "chunk_size": 262144,
                        "completed_ranges": [],
                    }),
                    Some("commit") => {
                        if completed_bytes < size {
                            json!({"status": "receiving", "bytes": completed_bytes})
                        } else {
                            let got_sha = format!("{:x}", Sha256::digest(&*assembled.lock().unwrap()));
                            assert_eq!(got_sha, expected_sha);
                            committed = true;
                            json!({
                                "status": "saved",
                                "id": req["id"],
                                "name": "failover.bin",
                                "size": size,
                                "sha256": expected_sha,
                            })
                        }
                    }
                    _ => json!({"status": "receiving", "bytes": 0}),
                };
                lane0_seq_out += 1;
                let resp_route = RouteHeader {
                    src: "mp-drop/app".into(),
                    dst: PEER_PC.into(),
                    dsts: Vec::new(),
                    ch: route.ch,
                    meta: BTreeMap::new(),
                    err_code: None,
                    err_msg: None,
                };
                let resp = Frame::with_json_header(
                    FrameType::Resp,
                    &resp_route,
                    Bytes::from(reply.to_string()),
                )
                .unwrap()
                .with_req_id(frame.req_id)
                .with_seq(lane0_seq_out);
                let target = if link_name == "usb" && !usb_dropped {
                    &mut usb_wr
                } else {
                    &mut lan_wr
                };
                let _ = write_frame(target, &resp).await;
            }
            FrameType::StreamOpen => {
                if frame.has_seq() {
                    let prev = rx_stream_seq.get(&frame.stream_id).copied().unwrap_or(0);
                    if frame.seq <= prev {
                        continue;
                    }
                    rx_stream_seq.insert(frame.stream_id, frame.seq);
                }
                stream_buffers.entry(frame.stream_id).or_insert_with(|| (Vec::new(), None));
            }
            FrameType::StreamChunk => {
                if frame.has_seq() {
                    let prev = rx_stream_seq.get(&frame.stream_id).copied().unwrap_or(0);
                    if frame.seq <= prev {
                        continue;
                    }
                    rx_stream_seq.insert(frame.stream_id, frame.seq);
                }
                if link_name == "usb" {
                    usb_bytes += frame.payload.len();
                    if usb_bytes >= 512 * 1024 && !usb_dropped {
                        // Simulate sudden USB cable unplug mid-transfer!
                        usb.disconnect.cancel();
                        usb_dropped = true;
                    }
                }
                if let Some((buf, cur)) = stream_buffers.get_mut(&frame.stream_id) {
                    buf.extend_from_slice(&frame.payload);
                    loop {
                        if cur.is_none() {
                            if buf.len() < 12 {
                                break;
                            }
                            let off = u64::from_be_bytes(buf[0..8].try_into().unwrap());
                            let len = u32::from_be_bytes(buf[8..12].try_into().unwrap()) as usize;
                            buf.drain(..12);
                            *cur = Some((off, len));
                        }
                        let (off, need) = cur.unwrap();
                        if buf.len() < need {
                            break;
                        }
                        let block: Vec<u8> = buf.drain(..need).collect();
                        *cur = None;
                        assembled.lock().unwrap()[off as usize..off as usize + need]
                            .copy_from_slice(&block);
                        if completed_offsets.insert(off) {
                            completed_bytes += need;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let receipt = send_task.await.unwrap().expect("send must finish cleanly over surviving LAN");
    assert_eq!(receipt.size, size as u64);
    assert_eq!(receipt.sha256, expected_sha);
    assert!(usb_dropped, "USB link should have been dropped mid-transfer");

    let _ = std::fs::remove_dir_all(&dir);
    hub.shutdown();
}
