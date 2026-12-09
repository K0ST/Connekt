mod common;

use bytes::Bytes;
use common::{
    connect_pipe, next_business_timeout, route_header, wait_suspended, ConnectOpts, PipeHandle,
};
use connekt_hub::{
    protocol::write_frame, ConnektError, ConnektHub, FileSaveOptions, FileSendOptions, FileStatus,
    Frame, FrameType, HubConfig, RouteHeader, TransportKind, PEER_PC,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, time::Duration};

const WIRE: &str = "__connekt.file.v1/photos";
const ID: &str = "receipt-1";

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "connekt-files-{}-{}-{}",
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn read(peer: &mut PipeHandle) -> Frame {
    next_business_timeout(peer, Duration::from_secs(3))
        .await
        .expect("expected a protocol frame")
}
async fn write(peer: &mut PipeHandle, frame: Frame) {
    write_frame(&mut peer.stream, &frame).await.unwrap();
}

async fn command(peer: &mut PipeHandle, id: &str, mut body: Value, attempt: &str) -> Value {
    body["id"] = id.into();
    body["attempt"] = attempt.into();
    let header = route_header("forged", PEER_PC, WIRE);
    let frame = Frame::with_json_header(FrameType::Req, &header, body.to_string())
        .unwrap()
        .with_req_id(33);
    write(peer, frame).await;
    let reply = read(peer).await;
    assert_eq!(reply.frame_type, FrameType::Resp);
    assert!(
        !reply.is_error(),
        "{:?}",
        reply.parse_header::<RouteHeader>()
    );
    serde_json::from_slice(&reply.payload).unwrap()
}

async fn send_body(peer: &mut PipeHandle, id: &str, attempt: &str, bytes: &[u8]) {
    let mut h = route_header("forged", PEER_PC, WIRE);
    h.meta.insert("file".into(), "1".into());
    h.meta.insert("id".into(), id.into());
    h.meta.insert("attempt".into(), attempt.into());
    write(
        peer,
        Frame::with_json_header(FrameType::StreamOpen, &h, Bytes::new())
            .unwrap()
            .with_stream_id(1),
    )
    .await;
    for chunk in bytes.chunks(65536) {
        write(
            peer,
            Frame {
                payload: Bytes::copy_from_slice(chunk),
                ..Frame::new(FrameType::StreamChunk).with_stream_id(1)
            },
        )
        .await;
    }
    write(peer, Frame::new(FrameType::StreamClose).with_stream_id(1)).await;
}

async fn finalize(peer: &mut PipeHandle, id: &str, attempt: &str, bytes: &[u8]) -> Value {
    let commit = json!({
        "op": "commit",
        "size": bytes.len(),
        "sha256": format!("{:x}", Sha256::digest(bytes)),
    });
    for _ in 0..100 {
        let response = command(peer, id, commit.clone(), attempt).await;
        if response["status"] != "receiving" {
            return response;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("receiver did not finalize")
}

#[tokio::test]
async fn active_multipath_receive_outlives_idle_interval_then_reports_real_stall() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            idle_timeout: Duration::from_secs(180),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let destination = dir.path().to_owned();
    let (report, mut results) = tokio::sync::mpsc::unbounded_channel();
    hub.channel("photos")
        .on_file(move |file| {
            let destination = destination.clone();
            let report = report.clone();
            async move {
                let result = file.save_to(destination).await;
                report
                    .send(matches!(result, Err(ConnektError::Timeout(_))))
                    .unwrap();
                result
            }
        })
        .await
        .unwrap();
    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("phone", TransportKind::Adb)).await;
    let offer = json!({"op":"offer","name":"large.bin","size":1048576,
        "fingerprint":"test-source","multipath":true});
    let accepted = command(&mut peer, ID, offer, "attempt").await;
    assert_eq!(accepted["multipath"], true);
    assert_eq!(accepted["receiver_window"], 2 * 1024 * 1024);
    let mut h = route_header("phone", PEER_PC, WIRE);
    h.meta.extend(
        [
            ("file", "1"),
            ("id", ID),
            ("attempt", "attempt"),
            ("mp", "1"),
        ]
        .map(|(key, value)| (key.into(), value.into())),
    );
    write(
        &mut peer,
        Frame::with_json_header(FrameType::StreamOpen, &h, Bytes::new())
            .unwrap()
            .with_stream_id(1),
    )
    .await;

    // Each real chunk arrives within 30s but the complete offer is older than 30s.
    for index in 0..3u64 {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(16)).await;
        tokio::time::resume();
        let mut block = (index * 1024).to_be_bytes().to_vec();
        block.extend_from_slice(&1024u32.to_be_bytes());
        block.resize(12 + 1024, 1);
        write(
            &mut peer,
            Frame {
                payload: block.into(),
                ..Frame::new(FrameType::StreamChunk).with_stream_id(1)
            },
        )
        .await;
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let status = command(&mut peer, ID, json!({"op":"progress"}), "attempt").await;
                assert_eq!(status["status"], "receiving");
                if status["bytes"].as_u64() == Some((index + 1) * 1024) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::resume();
    let outcome = tokio::time::timeout(Duration::from_secs(2), results.recv()).await;
    assert!(
        matches!(outcome, Ok(Some(true))),
        "handler did not receive idle timeout: {outcome:?}"
    );
    assert!(!dir.path().join("large.bin").exists());
    hub.shutdown();
}

#[tokio::test]
async fn full_file_relay_recovers_in_order_and_bounds_wait_for_a_stuck_reader() {
    for recover in [true, false] {
        let hub = ConnektHub::builder()
            .with_config(HubConfig {
                stream_buffer_chunks: 1,
                bulk_queue_capacity: 1,
                ..HubConfig::default()
            })
            .start()
            .await
            .unwrap();
        hub.on_request(WIRE, |_| async {
            Ok(Bytes::from_static(
                br#"{"status":"accepted","window":262144,"multipath":true}"#,
            ))
        })
        .await;
        hub.on_request("echo", |r| async move { Ok(r.payload) })
            .await;
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let gate = release.clone();
        let (seen, mut observed) = tokio::sync::mpsc::unbounded_channel();
        hub.on_stream(WIRE, move |mut stream| {
            let release = gate.clone();
            let seen = seen.clone();
            async move {
                release.notified().await;
                let mut all = Vec::new();
                while let Some(Ok(bytes)) = stream.recv().await {
                    all.extend_from_slice(&bytes);
                }
                let _ = seen.send(all);
            }
        })
        .await;
        let mut peer = connect_pipe(&hub, ConnectOpts::legacy("phone", TransportKind::Adb)).await;
        let offer = json!({"op":"offer","name":"data","size":96,"multipath":true});
        assert_eq!(
            command(&mut peer, ID, offer, "one").await["status"],
            "accepted"
        );
        let mut route = route_header("phone", PEER_PC, WIRE);
        route.meta.extend(
            [("file", "1"), ("id", ID), ("attempt", "one"), ("mp", "1")]
                .map(|(key, value)| (key.into(), value.into())),
        );
        write(
            &mut peer,
            Frame::with_json_header(FrameType::StreamOpen, &route, Bytes::new())
                .unwrap()
                .with_stream_id(1),
        )
        .await;
        let data: Vec<u8> = (0..96).collect();
        for &byte in &data {
            write(
                &mut peer,
                Frame {
                    payload: vec![byte].into(),
                    ..Frame::new(FrameType::StreamChunk).with_stream_id(1)
                },
            )
            .await;
        }
        let echo = route_header("phone", PEER_PC, "echo");
        write(
            &mut peer,
            Frame::with_json_header(FrameType::Req, &echo, "ok")
                .unwrap()
                .with_req_id(90),
        )
        .await;
        if recover {
            tokio::time::sleep(Duration::from_millis(20)).await;
            release.notify_one();
            write(
                &mut peer,
                Frame::new(FrameType::StreamClose).with_stream_id(1),
            )
            .await;
            let delivered = tokio::time::timeout(Duration::from_secs(1), observed.recv()).await.unwrap();
            assert_eq!(delivered.unwrap(), data);
        }
        tokio::time::timeout(Duration::from_secs(1), async {
            let mut got_echo = false;
            let mut expect_close = !recover;
            while !got_echo || expect_close {
                let frame = read(&mut peer).await;
                if frame.frame_type == FrameType::StreamClose && expect_close {
                    assert_eq!(frame.parse_header::<RouteHeader>().unwrap().err_msg.as_deref(),
                        Some("File relay queue full"));
                    expect_close = false;
                    release.notify_one();
                } else {
                    assert_eq!(frame.req_id, 90);
                    assert_eq!(frame.payload, "ok");
                    got_echo = true;
                }
            }
        }).await.unwrap();
        hub.close().await;
    }
}

#[tokio::test]
async fn lost_receipt_is_recoverable_but_a_new_attempt_cannot_save_a_second_copy() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let inbox = scratch.0.clone();
    hub.channel("photos")
        .on_file(move |file| {
            let dir = inbox.clone();
            async move { file.save_to(dir).await }
        })
        .await
        .unwrap();
    let mut a = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    let mut b = connect_pipe(&hub, ConnectOpts::legacy("b", TransportKind::Adb)).await;
    let offer = json!({"op":"offer","name":"document","size":3});
    let id = "\u{1f4be}".repeat(64);
    let attempt = format!("{}x", "\u{754c}".repeat(85));
    assert_eq!(
        command(&mut a, &id, offer.clone(), &attempt).await["status"],
        "accepted"
    );
    send_body(&mut a, &id, &attempt, b"abc").await;
    // The stream is closed, but the original transfer is still waiting for
    // its commit. A second offer must not race it to disk.
    assert_eq!(
        command(&mut a, &id, offer.clone(), "new-attempt").await["status"],
        "queued"
    );
    let receipt = finalize(&mut a, &id, &attempt, b"abc").await;
    assert_eq!(receipt["status"], "saved");
    assert_eq!(receipt["id"], id);
    let digest = receipt["sha256"].as_str().unwrap();
    for conflicting in [
        json!({"op":"commit","size":4,"sha256":digest}),
        json!({"op":"commit","size":3,"sha256":"0".repeat(64)}),
    ] {
        assert_eq!(
            command(&mut a, &id, conflicting, &attempt).await["status"],
            "failed"
        );
    }
    let retry = command(&mut a, &id, offer.clone(), "new-attempt").await;
    assert_eq!(retry["status"], "rejected");
    assert_eq!(retry["reason"], "File ID already saved");
    assert_eq!(finalize(&mut a, &id, &attempt, b"abc").await, receipt);
    assert_eq!(std::fs::read(scratch.0.join("document")).unwrap(), b"abc");
    assert!(!scratch.0.join("1-document").exists());
    assert!(!scratch.0.join("document (1)").exists());

    // A different authenticated source has its own ID namespace.
    assert_eq!(
        command(&mut b, &id, offer, &attempt).await["status"],
        "accepted"
    );
    send_body(&mut b, &id, &attempt, b"xyz").await;
    let second = finalize(&mut b, &id, &attempt, b"xyz").await;
    assert_eq!(second["status"], "saved");
    assert_eq!(
        std::fs::read(scratch.0.join(second["name"].as_str().unwrap())).unwrap(),
        b"xyz"
    );
    hub.close().await;
}

#[tokio::test]
async fn outbound_offer_checks_the_entire_json_before_queuing_any_recipient() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let ch = hub.channel("photos");
    let scratch = Scratch::new();
    let path = scratch.0.join("poster");
    std::fs::write(&path, b"").unwrap();
    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    let base = json!({
        "op":"offer", "id":ID, "attempt":"0".repeat(32), "size":0, "name":"poster", "mime":""
    });
    let limit = 16 * 1024 - base.to_string().len();
    let mut options = FileSendOptions {
        id: Some(ID.into()),
        ..Default::default()
    };
    let queued = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = queued.clone();
    options.on_progress = Some(std::sync::Arc::new(move |_| {
        observed.store(true, std::sync::atomic::Ordering::SeqCst);
    }));
    for mime in ["x".repeat(limit + 1), "\n".repeat(limit / 2 + 1)] {
        options.mime = Some(mime);
        assert!(matches!(
            ch.send_file_to_with(
                vec!["a".to_string(), "b".to_string()],
                &path,
                options.clone()
            )
            .await,
            Err(ConnektError::InvalidArgument(_))
        ));
    }
    assert!(!queued.load(std::sync::atomic::Ordering::SeqCst));
    options.mime = Some("x".repeat(limit));
    let (result, ()) = tokio::join!(ch.send_file_to_with("a", &path, options), async {
        let req = read(&mut peer).await;
        assert_eq!(req.payload.len(), 16 * 1024);
        reply(
            &mut peer,
            req,
            json!({"status":"rejected","reason":"declined"}),
        )
        .await;
    });
    assert!(matches!(result, Err(ConnektError::FileRejected(_))));
    hub.close().await;
}

#[tokio::test]
async fn invalid_ids_and_portable_names_are_rejected_before_any_transfer() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let path = scratch.0.join("input");
    std::fs::write(&path, b"sample").unwrap();
    let ch = hub.channel("photos");
    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    let offer = json!({"op":"offer","name":"document"});
    // No receiver is registered. Invalid requests must be rejected at admission.
    for id in [
        String::new(),
        " \t".into(),
        "\u{754c}".repeat(100),
        format!("{}x", "\u{1f4be}".repeat(64)),
    ] {
        assert_eq!(
            command(&mut peer, &id, offer.clone(), "valid").await["status"],
            "failed"
        );
        assert_eq!(
            command(&mut peer, ID, offer.clone(), &id).await["status"],
            "failed"
        );
        let options = FileSendOptions {
            id: Some(id),
            ..Default::default()
        };
        assert!(matches!(
            ch.send_file_to_with("a", &path, options).await,
            Err(ConnektError::InvalidArgument(_))
        ));
    }
    for name in [
        "CON.txt",
        "cOn",
        "prn.",
        "PRN.pdf",
        "AUX",
        "nul.tar.gz",
        "COM1",
        "com9.jpg",
        "LPT1.doc",
        "lPt9",
        "bad\u{7f}",
        "bad\u{9f}",
        "bad\u{1f}",
        "\u{2003}",
        "..",
        "../photo",
        "a\\b",
        "a:b",
        "a.",
        "a ",
    ] {
        let invalid = json!({"op":"offer","name":name});
        assert_eq!(
            command(&mut peer, ID, invalid, "valid").await["status"],
            "rejected",
            "{name:?}"
        );
        let options = FileSendOptions {
            name: Some(name.into()),
            ..Default::default()
        };
        assert!(matches!(
            ch.send_file_to_with("a", &path, options).await,
            Err(ConnektError::InvalidArgument(_))
        ));
    }
    assert!(next_business_timeout(&mut peer, Duration::from_millis(30))
        .await
        .is_none());
    hub.close().await;
}

#[tokio::test]
async fn receive_verifies_before_save_replays_and_never_overwrites() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let inbox = scratch.0.clone();
    std::fs::write(inbox.join("photo"), b"original").unwrap();
    let channel = hub.channel("photos");
    channel
        .on_file(move |file| {
            let dir = inbox.clone();
            async move {
                assert_eq!(file.src, "a");
                file.save_to_with(
                    dir,
                    FileSaveOptions {
                        max_bytes: Some(131072),
                        ..Default::default()
                    },
                )
                .await
            }
        })
        .await
        .unwrap();
    assert!(channel
        .on_file(|f| async move { f.reject("no") })
        .await
        .is_err());
    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    let mut other = connect_pipe(&hub, ConnectOpts::legacy("b", TransportKind::Adb)).await;
    let offer = json!({"op":"offer","name":"photo","size":null});
    assert_eq!(
        command(
            &mut peer,
            ID,
            json!({"op":"offer","name":"../photo"}),
            "invalid"
        )
        .await["status"],
        "rejected"
    );
    assert_eq!(
        command(
            &mut peer,
            ID,
            json!({"op":"offer","name":"photo","size":131073}),
            "big"
        )
        .await["status"],
        "rejected"
    );
    for (id, attempt, bytes) in [
        ("first", "empty", vec![]),
        ("second", "full", vec![7; 65537]),
    ] {
        assert_eq!(
            command(&mut peer, id, offer.clone(), attempt).await["status"],
            "accepted"
        );
        assert_eq!(
            command(&mut other, id, json!({"op":"progress"}), attempt).await["status"],
            "unknown"
        );
        send_body(&mut peer, id, attempt, &bytes).await;
        let result = finalize(&mut peer, id, attempt, &bytes).await;
        assert_eq!(result["status"], "saved", "{result}");
        assert_eq!(result, finalize(&mut peer, id, attempt, &bytes).await);
        assert_eq!(
            finalize(&mut peer, id, attempt, b"bogus").await["status"],
            "failed"
        );
        assert_eq!(
            std::fs::read(scratch.0.join(result["name"].as_str().unwrap())).unwrap(),
            bytes
        );
    }
    assert_eq!(std::fs::read(scratch.0.join("photo")).unwrap(), b"original");
    assert_eq!(
        command(&mut peer, ID, offer.clone(), "bad").await["status"],
        "accepted"
    );
    send_body(&mut peer, ID, "bad", b"ABC").await;
    assert_eq!(
        finalize(&mut peer, ID, "bad", b"BAD").await["status"],
        "failed"
    );
    assert_eq!(
        command(&mut peer, ID, offer, "cancel").await["status"],
        "accepted"
    );
    assert_eq!(
        command(&mut peer, ID, json!({"op":"cancel"}), "cancel").await["status"],
        "cancelled"
    );
    for _ in 0..100 {
        if std::fs::read_dir(&scratch.0).unwrap().count() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(std::fs::read_dir(&scratch.0).unwrap().count(), 3);
    assert!(hub.remove_file_handler("photos").await);
    assert!(!hub.remove_file_handler("photos").await);
    hub.close().await;
}

fn response(req: Frame, body: Value) -> Frame {
    let mut route: RouteHeader = req.parse_header().unwrap();
    std::mem::swap(&mut route.dst, &mut route.src);
    Frame::with_json_header(FrameType::Resp, &route, body.to_string())
        .unwrap()
        .with_req_id(req.req_id)
}

async fn reply(peer: &mut PipeHandle, req: Frame, body: Value) {
    write(peer, response(req, body)).await;
}

async fn emulate_recipient(peer: &mut PipeHandle, expected: &[u8], confirm: bool) {
    let mut data = Vec::new();
    let mut closed = false;
    let mut queried = false;
    let mut next_seq = 1;
    loop {
        let f = read(peer).await;
        if f.has_seq() {
            write(peer, Frame::ack(f.seq)).await;
        }
        match f.frame_type {
            FrameType::Req => {
                let body: Value = serde_json::from_slice(&f.payload).unwrap();
                let done = body["op"] == "commit" && closed;
                let payload = match body["op"].as_str().unwrap() {
                    "offer" => json!({"status":"accepted","window":131072}),
                    "progress" => {
                        if !queried {
                            queried = true;
                            json!({"status":"receiving","bytes":0})
                        } else {
                            json!({"status":"receiving","bytes":data.len()})
                        }
                    }
                    "commit" if !closed => json!({"status":"receiving","bytes":data.len()}),
                    "commit" => {
                        assert_eq!(data, expected);
                        assert_eq!(body["sha256"], format!("{:x}", Sha256::digest(expected)));
                        if confirm {
                            json!({"status":"saved","name":"photo","id":body["id"],"size":data.len(),"sha256":body["sha256"]})
                        } else {
                            json!({"status":"unknown"})
                        }
                    }
                    op => panic!("unexpected operation {op}"),
                };
                let reliable = f.has_seq();
                let mut frame = response(f, payload);
                if reliable {
                    frame = frame.with_seq(next_seq);
                    next_seq += 1;
                }
                write(peer, frame).await;
                if done {
                    return;
                }
            }
            FrameType::StreamOpen => {
                let r: RouteHeader = f.parse_header().unwrap();
                assert_eq!(r.ch, WIRE);
                assert_eq!(r.meta["file"], "1");
            }
            FrameType::StreamChunk => {
                assert!(f.payload.len() <= 65536);
                data.extend_from_slice(&f.payload);
                assert!(queried || data.len() <= 131072);
            }
            FrameType::StreamClose => {
                assert!(!f.is_error());
                closed = true;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[tokio::test]
async fn one_expired_session_does_not_delay_group_siblings_or_keep_the_file_slot() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            session_resume_timeout: Duration::from_secs(1),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let scratch = Scratch::new();
    let path = scratch.0.join("photo");
    let bytes = vec![42u8; 65536 * 4 + 1];
    std::fs::write(&path, &bytes).unwrap();
    let ch = hub.channel("photos");
    let mut a = connect_pipe(&hub, ConnectOpts::reliable("a", "sa", TransportKind::Adb)).await;
    let mut b = connect_pipe(&hub, ConnectOpts::reliable("b", "sb", TransportKind::Lan)).await;
    let (outcomes, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(ch.send_file_to(["a", "b"], &path), async {
            let offer = read(&mut a).await;
            let accepted = response(offer, json!({"status":"accepted","window":65536}));
            write(&mut a, accepted.with_seq(1)).await;
            // Acknowledge the offer only. Drop the physical connection after
            // one chunk, while the sender is waiting for receiver progress.
            loop {
                let frame = read(&mut a).await;
                if frame.frame_type == FrameType::StreamChunk {
                    assert_eq!(frame.payload.len(), 65536);
                    break;
                }
            }
            a.disconnect.cancel();
            wait_suspended(&hub, "a").await;
            emulate_recipient(&mut b, &bytes, true).await;
            assert!(hub.get_peer("a").await.unwrap().transports.is_empty());
        })
    })
    .await
    .expect("the expired session must release the group send");
    let outcomes = outcomes.unwrap();
    assert_eq!(outcomes[0].status, FileStatus::Failed);
    assert_eq!(outcomes[1].status, FileStatus::Saved);
    assert_eq!(hub.active_stream_count().await, 0);
    assert!(hub.get_peer("a").await.is_none());
    let mut a = connect_pipe(&hub, ConnectOpts::reliable("a", "new", TransportKind::Adb)).await;
    assert!(!a.ack.resumed);
    let (saved, ()) = tokio::join!(
        ch.send_file_to("a", &path),
        emulate_recipient(&mut a, &bytes, true)
    );
    assert_eq!(saved.unwrap().size, bytes.len() as u64);
    hub.close().await;
}

#[tokio::test]
async fn group_results_are_independent_and_only_verified_receipts_count() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let path = scratch.0.join("photo");
    let bytes = vec![42u8; 65536 * 5 + 1];
    std::fs::write(&path, &bytes).unwrap();
    let mut a = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    let mut b = connect_pipe(&hub, ConnectOpts::legacy("b", TransportKind::Adb)).await;
    let mut c = connect_pipe(&hub, ConnectOpts::legacy("c", TransportKind::Adb)).await;
    let channel = hub.channel("photos");
    let (result, (), (), ()) = tokio::join!(
        channel.send_file_to(["a", "b", "gone", "a", "c"], &path),
        emulate_recipient(&mut a, &bytes, true),
        async {
            let req = read(&mut b).await;
            reply(&mut b, req, json!({"status":"rejected","reason":"busy"})).await;
        },
        emulate_recipient(&mut c, &bytes, false)
    );
    let results = result.unwrap();
    assert_eq!(
        results.iter().map(|r| r.status).collect::<Vec<_>>(),
        [
            FileStatus::Saved,
            FileStatus::Rejected,
            FileStatus::Failed,
            FileStatus::Unconfirmed
        ]
    );
    assert_eq!(results[0].result.as_ref().unwrap().size, bytes.len() as u64);
    assert!(path.exists());
    assert_eq!(hub.active_stream_count().await, 0);
    assert!(channel.send_file_to("*", &path).await.is_err());
    let opts = FileSendOptions::default();
    opts.cancellation.cancel();
    assert!(matches!(
        channel.send_file_to_with("a", &path, opts).await,
        Err(ConnektError::FileCancelled)
    ));
    hub.close().await;
}

#[tokio::test]
async fn queued_upload_cannot_block_requests_or_steal_another_sources_grant() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let inbox = scratch.0.clone();
    hub.channel("photos")
        .on_file(move |file| {
            let dir = inbox.clone();
            async move { file.save_to(dir).await }
        })
        .await
        .unwrap();
    hub.channel("echo")
        .on_request(|r| async move { Ok(r.payload) })
        .await;
    let mut a = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    let mut b = connect_pipe(&hub, ConnectOpts::legacy("b", TransportKind::Adb)).await;
    let offer = json!({"op":"offer","name":"document"});
    assert_eq!(
        command(&mut a, ID, offer.clone(), "one").await["status"],
        "accepted"
    );
    assert_eq!(
        command(&mut a, ID, offer.clone(), "two").await["status"],
        "queued"
    );

    let mut h = route_header("a", PEER_PC, WIRE);
    h.meta.insert("file".into(), "1".into());
    h.meta.insert("id".into(), ID.into());
    h.meta.insert("attempt".into(), "one".into());
    write(
        &mut b,
        Frame::with_json_header(FrameType::StreamOpen, &h, Bytes::new())
            .unwrap()
            .with_stream_id(9),
    )
    .await;
    let reject = read(&mut b).await;
    assert!(reject.is_error());
    assert_eq!(reject.frame_type, FrameType::StreamClose);

    let echo = route_header("a", PEER_PC, "echo");
    write(
        &mut a,
        Frame::with_json_header(FrameType::Req, &echo, "live")
            .unwrap()
            .with_req_id(777),
    )
    .await;
    let reply = read(&mut a).await;
    assert_eq!(reply.req_id, 777);
    assert_eq!(reply.payload, "live");
    assert_eq!(
        command(&mut a, ID, json!({"op":"cancel"}), "one").await["status"],
        "cancelled"
    );
    assert_eq!(
        command(&mut a, ID, offer, "two").await["status"],
        "accepted"
    );
    send_body(&mut a, ID, "two", b"hello").await;
    assert_eq!(
        finalize(&mut a, ID, "two", b"hello").await["status"],
        "saved"
    );
    hub.close().await;
}

#[tokio::test]
async fn peer_to_peer_offer_routes_on_reserved_channel_and_preserves_direction() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut a = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    let mut b = connect_pipe(&hub, ConnectOpts::legacy("b", TransportKind::Lan)).await;
    let offer =
        json!({"op":"offer","id":ID,"attempt":"abc","name":"data","size":5,"multipath":true});
    let mut ab = route_header("x", "b", WIRE);
    write(
        &mut a,
        Frame::with_json_header(FrameType::Req, &ab, offer.to_string())
            .unwrap()
            .with_req_id(27),
    )
    .await;
    let req = read(&mut b).await;
    assert_eq!(req.parse_header::<RouteHeader>().unwrap().src, "a");
    reply(
        &mut b,
        req,
        json!({"status":"accepted","window":262144,"multipath":true}),
    )
    .await;
    let resp = read(&mut a).await;
    assert_eq!(resp.req_id, 27);
    assert_eq!(resp.frame_type, FrameType::Resp);
    ab.meta.insert("_mp_group".into(), "usb".into());
    ab.meta.insert("mp".into(), "1".into());
    ab.meta.insert("file".into(), "1".into());
    ab.meta.insert("id".into(), ID.into());
    ab.meta.insert("attempt".into(), "abc".into());
    write(
        &mut a,
        Frame::with_json_header(FrameType::StreamOpen, &ab, Bytes::new())
            .unwrap()
            .with_stream_id(9),
    )
    .await;
    let opened = read(&mut b).await;
    assert_eq!(opened.frame_type, FrameType::StreamOpen);
    assert_ne!(opened.stream_id, 9);
    assert_eq!(
        opened.parse_header::<RouteHeader>().unwrap().meta["_mp_group"],
        "lan"
    );
    write(
        &mut a,
        Frame {
            payload: Bytes::from_static(b"hello"),
            ..Frame::new(FrameType::StreamChunk).with_stream_id(9)
        },
    )
    .await;
    write(&mut a, Frame::new(FrameType::StreamClose).with_stream_id(9)).await;
    let data = read(&mut b).await;
    assert_eq!(data.stream_id, opened.stream_id);
    assert_eq!(data.payload, b"hello"[..]);
    assert_eq!(read(&mut b).await.frame_type, FrameType::StreamClose);
    assert_eq!(hub.active_stream_count().await, 0);
    hub.close().await;
}

#[tokio::test]
async fn slow_peer_stops_at_its_window_while_fast_peer_completes() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let path = scratch.0.join("photo");
    let bytes = vec![42u8; 65536 * 7 + 1];
    std::fs::write(&path, &bytes).unwrap();
    let mut slow = connect_pipe(&hub, ConnectOpts::legacy("slow", TransportKind::Adb)).await;
    let mut fast = connect_pipe(&hub, ConnectOpts::legacy("fast", TransportKind::Adb)).await;
    let options = FileSendOptions::default();
    let cancel = options.cancellation.clone();
    let (saved_tx, saved_rx) = tokio::sync::oneshot::channel();
    let options = FileSendOptions {
        on_progress: Some(std::sync::Arc::new({
            let notify = std::sync::Mutex::new(Some(saved_tx));
            move |p| {
                if p.stage == connekt_hub::FileStage::Saved && p.peer_id == "fast" {
                    notify.lock().unwrap().take().unwrap().send(()).unwrap();
                }
            }
        })),
        ..options
    };
    let channel = hub.channel("photos");
    let (results, (), ()) = tokio::join!(
        channel.broadcast_file_with(&path, options),
        emulate_recipient(&mut fast, &bytes, true),
        async {
            let offer = read(&mut slow).await;
            reply(
                &mut slow,
                offer,
                json!({"status":"accepted","window":65536}),
            )
            .await;
            let mut got = 0;
            let mut stalled = false;
            while got == 0 || !stalled {
                let f = read(&mut slow).await;
                match f.frame_type {
                    FrameType::StreamOpen => (),
                    FrameType::StreamChunk => {
                        got += f.payload.len();
                        assert!(got <= 65536);
                    }
                    FrameType::Req => {
                        let req: Value = serde_json::from_slice(&f.payload).unwrap();
                        assert_eq!(req["op"], "progress");
                        stalled = true;
                    }
                    _ => panic!("unexpected slow stream frame"),
                }
            }
            tokio::time::timeout(Duration::from_secs(3), saved_rx)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(got, 65536);
            cancel.cancel();
        }
    );
    let statuses: Vec<_> = results.unwrap().into_iter().map(|r| r.status).collect();
    assert_eq!(statuses, [FileStatus::Saved, FileStatus::Cancelled]);
    for _ in 0..100 {
        if hub.active_stream_count().await == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(hub.active_stream_count().await, 0);
    hub.close().await;
}

#[tokio::test]
async fn repeated_lost_commit_replies_leave_source_intact_and_result_unknown() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let path = scratch.0.join("photo");
    std::fs::write(&path, b"abc").unwrap();
    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    let ch = hub.channel("photos");
    let options = FileSendOptions {
        id: Some(ID.into()),
        timeout: Duration::from_millis(600),
        ..Default::default()
    };
    let (result, ()) = tokio::join!(ch.send_file_to_with("a", &path, options), async {
        let offer = read(&mut peer).await;
        reply(
            &mut peer,
            offer,
            json!({"status":"accepted","window":262144}),
        )
        .await;
        let mut first_commit = None;
        loop {
            let frame = read(&mut peer).await;
            if frame.frame_type != FrameType::Req {
                continue;
            }
            let body: Value = serde_json::from_slice(&frame.payload).unwrap();
            assert_eq!(body["op"], "commit");
            if let Some(first) = first_commit {
                assert_eq!(body, first);
                break;
            }
            first_commit = Some(body);
        }
    });
    assert!(matches!(result, Err(ConnektError::ConfirmationUnknown(ref id)) if id == ID));
    assert_eq!(std::fs::read(path).unwrap(), b"abc");
    assert_eq!(hub.active_stream_count().await, 0);
    hub.close().await;
}

#[tokio::test]
async fn disconnect_before_open_and_cancel_without_eof_release_grants() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let inbox = scratch.0.clone();
    hub.channel("photos")
        .on_file(move |file| {
            let dir = inbox.clone();
            async move { file.save_to(dir).await }
        })
        .await
        .unwrap();
    let mut a = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    let offer = json!({"op":"offer","name":"photo","size":10});
    assert_eq!(
        command(&mut a, ID, offer.clone(), "lost").await["status"],
        "accepted"
    );
    a.disconnect.cancel();
    tokio::time::timeout(Duration::from_secs(2), async {
        while hub.get_peer("a").await.is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut a = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    assert_eq!(
        command(&mut a, ID, offer.clone(), "new").await["status"],
        "accepted"
    );
    let mut h = route_header("a", PEER_PC, WIRE);
    h.meta.insert("file".into(), "1".into());
    h.meta.insert("id".into(), ID.into());
    h.meta.insert("attempt".into(), "new".into());
    write(
        &mut a,
        Frame::with_json_header(FrameType::StreamOpen, &h, Bytes::new())
            .unwrap()
            .with_stream_id(7),
    )
    .await;
    assert_eq!(
        command(&mut a, ID, json!({"op":"progress"}), "new").await["status"],
        "receiving"
    );
    assert_eq!(hub.active_stream_count().await, 1);
    let cancel = json!({"id":ID,"attempt":"new","op":"cancel"});
    write(
        &mut a,
        Frame::with_json_header(FrameType::Req, &h, cancel.to_string())
            .unwrap()
            .with_req_id(77),
    )
    .await;
    for _ in 0..2 {
        let reply = read(&mut a).await;
        match reply.frame_type {
            FrameType::StreamClose => {
                assert_eq!(reply.stream_id, 7);
                assert!(reply.is_error());
            }
            FrameType::Resp => {
                assert_eq!(reply.req_id, 77);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(hub.active_stream_count().await, 0);
    assert_eq!(
        command(&mut a, ID, offer, "next").await["status"],
        "accepted"
    );
    hub.close().await;
}

#[tokio::test]
async fn progress_cancels_queued_and_sending_recipients_without_stopping_the_group() {
    use connekt_hub::FileStage;
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let path = scratch.0.join("photo");
    let bytes = vec![7; 65536 * 4 + 1];
    std::fs::write(&path, &bytes).unwrap();
    let mut queued = connect_pipe(&hub, ConnectOpts::legacy("queued", TransportKind::Adb)).await;
    let mut sending = connect_pipe(&hub, ConnectOpts::legacy("sending", TransportKind::Adb)).await;
    let mut other = connect_pipe(&hub, ConnectOpts::legacy("other", TransportKind::Adb)).await;
    let options = FileSendOptions {
        on_progress: Some(std::sync::Arc::new(|event| {
            match (event.peer_id.as_str(), event.stage) {
                ("queued", FileStage::Queued) => event.cancel(),
                ("sending", FileStage::Sending) if event.bytes > 0 => event.cancel(),
                _ => (),
            }
        })),
        ..Default::default()
    };
    let global = options.cancellation.clone();
    let channel = hub.channel("photos");
    let (results, (), ()) = tokio::join!(
        channel.send_file_to_with(["queued", "sending", "other"], &path, options),
        async {
            let offer = read(&mut sending).await;
            reply(
                &mut sending,
                offer,
                json!({"status":"accepted","window":65536}),
            )
            .await;
            loop {
                let f = read(&mut sending).await;
                if f.frame_type == FrameType::Req {
                    let body: Value = serde_json::from_slice(&f.payload).unwrap();
                    assert_eq!(body["op"], "cancel");
                    reply(&mut sending, f, json!({"status":"cancelled"})).await;
                    break;
                }
            }
        },
        emulate_recipient(&mut other, &bytes, true)
    );
    assert!(!global.is_cancelled());
    assert!(
        next_business_timeout(&mut queued, Duration::from_millis(30))
            .await
            .is_none()
    );
    let statuses: Vec<_> = results.unwrap().into_iter().map(|r| r.status).collect();
    assert_eq!(
        statuses,
        [
            FileStatus::Cancelled,
            FileStatus::Cancelled,
            FileStatus::Saved
        ]
    );
    assert_eq!(hub.active_stream_count().await, 0);
    hub.close().await;
}

#[tokio::test]
async fn offer_meta_is_a_bounded_flat_utf8_map_and_missing_means_empty() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let ch = hub.channel("photos");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ch.on_file(move |file| {
        let tx = tx.clone();
        async move {
            tx.send(file.meta.clone()).unwrap();
            file.reject("inspected")
        }
    })
    .await
    .unwrap();
    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    let offer = json!({"op":"offer","name":"item"});
    assert_eq!(
        command(&mut peer, ID, offer.clone(), "missing").await["reason"],
        "inspected"
    );
    assert!(rx.try_recv().unwrap().is_empty());

    // {"k":""} adds eight bytes. The remaining UTF-8 value is exactly 8184 bytes.
    let value = "\u{754c}".repeat(2728);
    let limit = json!({"k":value});
    assert_eq!(serde_json::to_vec(&limit).unwrap().len(), 8192);
    let mut full = offer.clone();
    full["meta"] = limit;
    assert_eq!(
        command(&mut peer, ID, full, "limit").await["reason"],
        "inspected"
    );
    assert_eq!(rx.try_recv().unwrap()["k"], value);
    for (i, bad) in [
        json!(null),
        json!([1]),
        json!("string"),
        json!({"k":1}),
        json!({"k":false}),
        json!({"k":{"nested":"no"}}),
        json!({"k":format!("{value}x")}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut malformed = offer.clone();
        malformed["meta"] = bad;
        assert_eq!(
            command(&mut peer, ID, malformed, &format!("bad{i}")).await["status"],
            "rejected"
        );
    }
    let mut huge = offer;
    huge["mime"] = "x".repeat(16384).into();
    assert_eq!(
        command(&mut peer, ID, huge, "request-limit").await["status"],
        "failed"
    );
    assert!(rx.try_recv().is_err());

    let scratch = Scratch::new();
    let path = scratch.0.join("poster");
    std::fs::write(&path, b"").unwrap();
    let mut options = FileSendOptions::default();
    options.meta.insert("k".into(), value.clone());
    let (outcome, ()) = tokio::join!(ch.send_file_to_with("a", &path, options.clone()), async {
        let req = read(&mut peer).await;
        let body: Value = serde_json::from_slice(&req.payload).unwrap();
        assert_eq!(body["meta"]["k"], value);
        reply(&mut peer, req, json!({"status":"accepted","window":262144})).await;
        let mut opened = false;
        let mut closed = false;
        while !closed {
            let f = read(&mut peer).await;
            match f.frame_type {
                FrameType::StreamOpen => {
                    let header: RouteHeader = f.parse_header().unwrap();
                    assert_eq!(header.meta.len(), 3);
                    assert_eq!(header.meta["file"], "1");
                    assert_eq!(header.meta["id"], body["id"]);
                    assert_eq!(header.meta["attempt"], body["attempt"]);
                    opened = true;
                }
                FrameType::StreamClose => closed = true,
                FrameType::Req => {
                    reply(&mut peer, f, json!({"status":"receiving","bytes":0})).await
                }
                _ => panic!("Unexpected frame"),
            }
        }
        assert!(opened);
        let commit = read(&mut peer).await;
        reply(&mut peer,commit,json!({"status":"saved","id":body["id"],"name":"poster","size":0,"sha256":format!("{:x}",Sha256::digest([]))})).await;
    });
    outcome.unwrap();
    options.meta.get_mut("k").unwrap().push('x');
    assert!(matches!(
        ch.send_file_to_with("a", &path, options.clone()).await,
        Err(ConnektError::InvalidArgument(_))
    ));
    assert!(matches!(
        ch.broadcast_file_with(&path, options).await,
        Err(ConnektError::InvalidArgument(_))
    ));
    assert!(next_business_timeout(&mut peer, Duration::from_millis(30))
        .await
        .is_none());
    hub.close().await;
}

#[tokio::test]
async fn storage_errors_are_recognizable_without_disclosing_the_local_directory() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let blocker = scratch.0.join("private-location");
    std::fs::write(&blocker, b"original").unwrap();
    let inbox = scratch.0.clone();
    let ch = hub.channel("photos");
    ch.on_file(move |file| {
        let dir = inbox.clone();
        async move {
            if file.name == "before" {
                file.save_to(dir.join("private-location")).await
            } else {
                file.save_to_with(
                    dir,
                    FileSaveOptions {
                        name: Some("private-location".into()),
                        ..Default::default()
                    },
                )
                .await
            }
        }
    })
    .await
    .unwrap();
    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;
    let failed = json!({"status":"failed","reason":"DESTINATION_UNAVAILABLE"});
    let before = command(
        &mut peer,
        ID,
        json!({"op":"offer","name":"before"}),
        "before",
    )
    .await;
    assert_eq!(before, failed);
    assert_eq!(
        command(&mut peer, ID, json!({"op":"offer","name":"after"}), "after").await["status"],
        "accepted"
    );
    send_body(&mut peer, ID, "after", b"abc").await;
    assert_eq!(finalize(&mut peer, ID, "after", b"abc").await, failed);
    assert_eq!(std::fs::read(&blocker).unwrap(), b"original");
    for reason in [
        "PERMISSION_DENIED",
        "INSUFFICIENT_STORAGE",
        "DESTINATION_UNAVAILABLE",
        "STORAGE_UNSUPPORTED",
    ] {
        let (outcome, ()) = tokio::join!(ch.send_file_to("a", &blocker), async {
            let req = read(&mut peer).await;
            reply(&mut peer, req, json!({"status":"failed","reason":reason})).await;
        });
        assert!(matches!(outcome,Err(ConnektError::FileTransfer(code)) if code==reason));
    }
    hub.close().await;
}

#[tokio::test]
async fn perpetual_queued_replies_time_out_within_bounded_cap() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let ch = hub.channel("photos");
    let scratch = Scratch::new();
    let path = scratch.0.join("queued.bin");
    std::fs::write(&path, b"hello").unwrap();
    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;

    let options = FileSendOptions {
        timeout: Duration::from_millis(50),
        ..Default::default()
    };
    let responder = tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            let Ok(req) = tokio::time::timeout(Duration::from_millis(200), read(&mut peer)).await
            else {
                break;
            };
            let body: Value = serde_json::from_slice(&req.payload).unwrap_or_default();
            if body["op"] == "cancel" {
                reply(&mut peer, req, json!({"status":"cancelled"})).await;
                break;
            }
            reply(&mut peer, req, json!({"status":"queued"})).await;
        }
    });

    let outcome = tokio::time::timeout(
        Duration::from_secs(3),
        ch.send_file_to_with("a", &path, options),
    )
    .await
    .expect("queued poll loop must terminate before outer timeout");
    assert!(
        matches!(outcome, Err(ConnektError::Timeout(_))),
        "expected Timeout from perpetual queued loop, got: {outcome:?}"
    );
    let _ = responder.await;
    hub.close().await;
}

#[tokio::test]
async fn unknown_size_receive_reports_none_total_bytes_and_default_numbered_collisions() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let inbox = scratch.0.clone();
    std::fs::write(inbox.join("photo.png"), b"existing").unwrap();

    let seen_totals = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Option<u64>>::new()));
    let seen_channels = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let totals_cb = seen_totals.clone();
    let channels_cb = seen_channels.clone();

    hub.channel("photos")
        .on_file(move |file| {
            let dir = inbox.clone();
            let totals = totals_cb.clone();
            let channels = channels_cb.clone();
            async move {
                channels.lock().unwrap().push(file.channel().to_string());
                file.save_to_with(
                    dir,
                    FileSaveOptions {
                        on_progress: Some(std::sync::Arc::new(move |p| {
                            totals.lock().unwrap().push(p.total_bytes);
                        })),
                        ..Default::default()
                    },
                )
                .await
            }
        })
        .await
        .unwrap();

    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;

    // 1. Unknown-size offer -> total_bytes == None, saved as "photo (1).png".
    let unsized_offer = json!({"op":"offer","name":"photo.png","size":null});
    assert_eq!(
        command(&mut peer, "unsized-1", unsized_offer.clone(), "a1").await["status"],
        "accepted"
    );
    send_body(&mut peer, "unsized-1", "a1", b"first-copy").await;
    let r1 = finalize(&mut peer, "unsized-1", "a1", b"first-copy").await;
    assert_eq!(r1["status"], "saved");
    assert_eq!(r1["name"], "photo (1).png");
    assert_eq!(
        std::fs::read(scratch.0.join("photo (1).png")).unwrap(),
        b"first-copy"
    );

    // 2. Sized offer colliding again -> total_bytes == Some(11), saved as "photo (2).png".
    let sized_offer = json!({"op":"offer","name":"photo.png","size":11});
    assert_eq!(
        command(&mut peer, "sized-2", sized_offer, "a2").await["status"],
        "accepted"
    );
    send_body(&mut peer, "sized-2", "a2", b"second-copy").await;
    let r2 = finalize(&mut peer, "sized-2", "a2", b"second-copy").await;
    assert_eq!(r2["status"], "saved");
    assert_eq!(r2["name"], "photo (2).png");
    assert_eq!(
        std::fs::read(scratch.0.join("photo (2).png")).unwrap(),
        b"second-copy"
    );
    assert_eq!(std::fs::read(scratch.0.join("photo.png")).unwrap(), b"existing");

    assert_eq!(*seen_channels.lock().unwrap(), vec!["photos", "photos"]);
    let totals = seen_totals.lock().unwrap().clone();
    assert_eq!(totals, vec![None, Some(11)]);
    hub.close().await;
}

#[tokio::test]
async fn incoming_file_save_as_and_save_as_with_target_exact_paths() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let scratch = Scratch::new();
    let root = scratch.0.clone();

    let ch = hub.channel("photos");
    ch.on_file(move |file| {
        let root = root.clone();
        async move {
            assert_eq!(file.channel(), "photos");
            match file.id.as_str() {
                "exact-ok" => file.save_as(root.join("nested").join("renamed.dat")).await,
                "exact-with" => {
                    file.save_as_with(
                        root.join("nested").join("with-opts.dat"),
                        FileSaveOptions {
                            max_bytes: Some(4),
                            ..Default::default()
                        },
                    )
                    .await
                }
                "exact-collide" => file.save_as(root.join("nested").join("renamed.dat")).await,
                "exact-bad" => file.save_as(format!("{}/", root.display())).await,
                _ => file.reject("unexpected id"),
            }
        }
    })
    .await
    .unwrap();

    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("a", TransportKind::Adb)).await;

    // 1. save_as creates parent directory and saves under exact target name.
    assert_eq!(
        command(&mut peer, "exact-ok", json!({"op":"offer","name":"orig.bin","size":5}), "a1")
            .await["status"],
        "accepted"
    );
    send_body(&mut peer, "exact-ok", "a1", b"hello").await;
    let r = finalize(&mut peer, "exact-ok", "a1", b"hello").await;
    assert_eq!(r["status"], "saved");
    assert_eq!(r["name"], "renamed.dat");
    assert_eq!(
        std::fs::read(scratch.0.join("nested").join("renamed.dat")).unwrap(),
        b"hello"
    );

    // 2. save_as_with enforces FileSaveOptions (e.g. max_bytes).
    let rejected = command(
        &mut peer,
        "exact-with",
        json!({"op":"offer","name":"orig.bin","size":10}),
        "a1",
    )
    .await;
    assert_eq!(rejected["status"], "rejected");

    // 3. save_as refuses to overwrite an existing file at target path.
    assert_eq!(
        command(&mut peer, "exact-collide", json!({"op":"offer","name":"orig.bin","size":3}), "a1")
            .await["status"],
        "accepted"
    );
    send_body(&mut peer, "exact-collide", "a1", b"new").await;
    let failed = finalize(&mut peer, "exact-collide", "a1", b"new").await;
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["reason"], "DESTINATION_UNAVAILABLE");
    assert_eq!(
        std::fs::read(scratch.0.join("nested").join("renamed.dat")).unwrap(),
        b"hello"
    );

    // 4. save_as rejects paths without a valid filename (e.g. trailing separator).
    let bad = command(
        &mut peer,
        "exact-bad",
        json!({"op":"offer","name":"orig.bin","size":3}),
        "a1",
    )
    .await;
    assert_eq!(bad["status"], "rejected");
    assert_eq!(bad["reason"], "Invalid local file name");

    hub.close().await;
}

#[tokio::test]
async fn channel_handle_removes_handlers_cleanly() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let ch = hub.channel("ops");

    // Message handlers: register -> receive -> clear -> no longer invoked.
    let msg_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count_cb = msg_count.clone();
    ch.on_message(move |_| {
        count_cb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    })
    .await;

    // Request handler: register -> remove returns true -> second remove returns false.
    ch.on_request(|req| async move { Ok(req.payload) }).await;

    // Stream handler: register -> remove returns true -> second remove returns false.
    ch.on_stream(|mut s| async move {
        let _ = s.recv().await;
    })
    .await;

    // File handler: register -> remove returns true -> second remove returns false.
    ch.on_file(|f| async move { f.reject("busy") })
        .await
        .unwrap();

    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("p", TransportKind::Adb)).await;

    // Verify message handler fires before clear_message_handlers.
    let data = Frame::with_json_header(FrameType::Data, &route_header("p", PEER_PC, "ops"), "hi")
        .unwrap();
    write(&mut peer, data.clone()).await;
    tokio::time::timeout(Duration::from_secs(1), async {
        while msg_count.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    ch.clear_message_handlers().await;
    write(&mut peer, data).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(msg_count.load(std::sync::atomic::Ordering::SeqCst), 1);

    assert!(ch.remove_request_handler().await);
    assert!(!ch.remove_request_handler().await);
    let req = Frame::with_json_header(FrameType::Req, &route_header("p", PEER_PC, "ops"), "ping")
        .unwrap()
        .with_req_id(1);
    write(&mut peer, req).await;
    let resp = read(&mut peer).await;
    assert!(resp.is_error());
    assert_eq!(
        resp.parse_header::<RouteHeader>().unwrap().err_code,
        Some(connekt_hub::ErrorCode::NoHandler)
    );

    assert!(ch.remove_stream_handler().await);
    assert!(!ch.remove_stream_handler().await);
    let open =
        Frame::with_json_header(FrameType::StreamOpen, &route_header("p", PEER_PC, "ops"), "")
            .unwrap()
            .with_stream_id(1);
    write(&mut peer, open).await;
    let closed = read(&mut peer).await;
    assert_eq!(closed.frame_type, FrameType::StreamClose);
    assert_eq!(
        closed.parse_header::<RouteHeader>().unwrap().err_code,
        Some(connekt_hub::ErrorCode::NoHandler)
    );

    assert!(ch.remove_file_handler().await);
    assert!(!ch.remove_file_handler().await);
    // Re-registering on_file succeeds after remove_file_handler.
    ch.on_file(|f| async move { f.reject("ok-again") })
        .await
        .unwrap();
    assert!(ch.remove_file_handler().await);

    hub.close().await;
}
