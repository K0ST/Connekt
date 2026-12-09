mod common;

use bytes::Bytes;
use common::{connect_pipe, next_business, next_business_timeout, wait_suspended, ConnectOpts};
use connekt_hub::protocol::{
    write_frame, Frame, FrameType, TransportKind, CAP_CONNECTION_POLICY, CAP_MULTIPATH_V1,
    CAP_RELIABLE_FAILOVER,
};
use connekt_hub::{ConnektHub, HubConfig};
use serde_json::json;
use std::time::Duration;

fn multipath(kind: TransportKind) -> ConnectOpts<'static> {
    ConnectOpts {
        hello_fields: Some(
            json!({"caps":[CAP_RELIABLE_FAILOVER,CAP_MULTIPATH_V1,CAP_CONNECTION_POLICY]}),
        ),
        ..ConnectOpts::reliable("p", "stable", kind)
    }
}

#[tokio::test]
async fn last_link_probes_then_recovers_despite_inbound_heartbeats() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            ack_stall_timeout: Duration::from_millis(70),
            idle_timeout: Duration::from_secs(5),
            ..Default::default()
        })
        .start()
        .await
        .unwrap();
    let mut pipe = connect_pipe(&hub, multipath(TransportKind::Adb)).await;
    hub.send_to("p", "message", "one").await.unwrap();
    let original = next_business(&mut pipe).await.unwrap();
    write_frame(&mut pipe.stream, &Frame::new(FrameType::Ping))
        .await
        .unwrap();
    let retry = next_business(&mut pipe).await.unwrap();
    assert_eq!(retry.seq, original.seq);
    assert_eq!(retry.payload, original.payload);
    write_frame(&mut pipe.stream, &Frame::new(FrameType::Ping))
        .await
        .unwrap();
    wait_suspended(&hub, "p").await;
    let mut recovered = connect_pipe(&hub, multipath(TransportKind::Lan)).await;
    assert!(recovered.ack.resumed);
    assert_eq!(next_business(&mut recovered).await.unwrap().payload, "one");
    hub.close().await;
}

#[tokio::test]
async fn ack_to_last_link_probe_keeps_session_active() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            ack_stall_timeout: Duration::from_millis(70),
            ..Default::default()
        })
        .start()
        .await
        .unwrap();
    let mut pipe = connect_pipe(&hub, multipath(TransportKind::Lan)).await;
    hub.send_to("p", "test", "first").await.unwrap();
    let original = next_business(&mut pipe).await.unwrap();
    let retry = next_business(&mut pipe).await.unwrap();
    assert_eq!(original.seq, retry.seq);
    write_frame(&mut pipe.stream, &Frame::ack(retry.seq))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    hub.send_to("p", "test", "second").await.unwrap();
    assert_eq!(next_business(&mut pipe).await.unwrap().payload, "second");
    hub.close().await;
}

#[tokio::test]
async fn buffered_ordinary_messages_yield_to_a_queued_stream() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut opts = multipath(TransportKind::Adb);
    opts.start_blocked = true;
    let mut pipe = connect_pipe(&hub, opts).await;
    let stream = hub
        .open_stream("p", "file", Default::default())
        .await
        .unwrap();
    stream.write(Bytes::from_static(b"a")).await.unwrap();
    for _ in 0..96 {
        hub.send_to("p", "small", "x").await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    pipe.resume_writes();
    let mut ordinary = 0;
    loop {
        let frame = next_business(&mut pipe).await.unwrap();
        match frame.frame_type {
            FrameType::StreamChunk => break,
            FrameType::Data => ordinary += 1,
            _ => {}
        }
    }
    // Opening the stream and delivering its first chunk are two scheduled operations.
    assert!(
        ordinary <= 2 * HubConfig::default().high_priority_burst_limit,
        "{ordinary} messages bypassed the file"
    );
    hub.close().await;
}

#[tokio::test]
async fn explicit_preference_selects_healthy_lane_for_ordinary_messages() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let settings = json!({"allow":["usb","lan"],"prefer":["lan","usb"]});
    let mut usb = multipath(TransportKind::Adb);
    usb.hello_fields.as_mut().unwrap()["connection"] = settings.clone();
    let mut lan = multipath(TransportKind::Lan);
    lan.hello_fields.as_mut().unwrap()["connection"] = settings;
    let mut usb = connect_pipe(&hub, usb).await;
    let mut lan = connect_pipe(&hub, lan).await;
    hub.send_to("p", "message", "one").await.unwrap();
    assert_eq!(next_business(&mut lan).await.unwrap().payload, "one");
    assert!(next_business_timeout(&mut usb, Duration::from_millis(20))
        .await
        .is_none());
    lan.disconnect.cancel();
    assert_eq!(next_business(&mut usb).await.unwrap().payload, "one");
    hub.close().await;
}

#[tokio::test]
async fn inbound_requests_are_bounded_and_dropped_on_close() {
    use common::route_header;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    struct Handler(Arc<AtomicUsize>);
    impl Drop for Handler {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let hub = ConnektHub::builder().start().await.unwrap();
    let active = Arc::new(AtomicUsize::new(0));
    let count = active.clone();
    hub.on_request("slow", move |_| {
        let count = count.clone();
        async move {
            count.fetch_add(1, Ordering::SeqCst);
            let _handler = Handler(count);
            std::future::pending().await
        }
    })
    .await;
    let mut peer = connect_pipe(&hub, multipath(TransportKind::Lan)).await;
    for n in 1..=65u32 {
        let frame = Frame::with_json_header(
            FrameType::Req,
            &route_header("p", "pc", "slow"),
            Bytes::new(),
        )
        .unwrap()
        .with_req_id(n)
        .with_seq(n.into());
        write_frame(&mut peer.stream, &frame).await.unwrap();
    }
    let rejected = next_business(&mut peer).await.unwrap();
    assert_eq!(rejected.req_id, 65);
    assert_eq!(rejected.frame_type, FrameType::Resp);
    assert_ne!(rejected.flags & connekt_hub::protocol::FLAG_IS_ERROR, 0);
    assert_eq!(active.load(Ordering::SeqCst), 64);
    hub.close().await;
    assert_eq!(active.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn independent_stream_opens_while_message_handler_is_blocked() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut usb = connect_pipe(&hub, multipath(TransportKind::Adb)).await;
    let mut lan = connect_pipe(&hub, multipath(TransportKind::Lan)).await;

    let release = Arc::new(AtomicBool::new(false));
    let release_clone = release.clone();
    hub.on_message("slow", move |_| {
        let until = std::time::Instant::now() + Duration::from_secs(2);
        while !release_clone.load(Ordering::Acquire) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
    })
    .await;
    let (ready_tx, mut ready_rx) = tokio::sync::mpsc::channel::<()>(1);
    hub.on_stream("probe", move |_| {
        let tx = ready_tx.clone();
        async move {
            let _ = tx.send(()).await;
        }
    })
    .await;
    for n in 1..=128 {
        let f = Frame::with_json_header(
            FrameType::Data,
            &common::route_header("p", "pc", "slow"),
            Bytes::new(),
        )
        .unwrap()
        .with_seq(n);
        write_frame(&mut usb.stream, &f).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(25)).await;
    let mut f = Frame::with_json_header(
        FrameType::StreamOpen,
        &common::route_header("p", "pc", "probe"),
        Bytes::new(),
    )
    .unwrap()
    .with_seq(1);
    f.stream_id = 1;
    write_frame(&mut lan.stream, &f).await.unwrap();
    let while_blocked = tokio::time::timeout(Duration::from_millis(180), ready_rx.recv()).await;
    hub.on_request("echo", |request| async move { Ok(request.payload) })
        .await;
    let rpc = Frame::with_json_header(
        FrameType::Req,
        &common::route_header("p", "pc", "echo"),
        Bytes::from_static(b"same-link"),
    )
    .unwrap()
    .with_req_id(42)
    .with_seq(129);
    write_frame(&mut usb.stream, &rpc).await.unwrap();
    let replied = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            let frame = tokio::select! {
                frame = next_business(&mut usb) => frame,
                frame = next_business(&mut lan) => frame,
            }
            .unwrap();
            if frame.frame_type == FrameType::Resp {
                break frame.payload;
            }
        }
    })
    .await;
    let rejected = hub.message_handler_rejections("slow").await;
    release.store(true, Ordering::Release);
    assert_eq!(replied.unwrap(), "same-link");
    assert!(rejected > 0);
    assert_eq!(while_blocked.unwrap(), Some(()));
    hub.shutdown();
}

#[test]
fn cancelled_file_preparation_does_not_wait_for_a_blocking_thread() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let hub = ConnektHub::builder().start().await.unwrap();
        let file = tempfile::NamedTempFile::new().unwrap();
        let channel = hub.channel("docs");
        let opts = connekt_hub::FileSendOptions::default();
        let stop = opts.cancellation.clone();
        let (release, held) = std::sync::mpsc::channel();
        let (ready, started) = tokio::sync::oneshot::channel();
        let busy = tokio::task::spawn_blocking(move || {
            ready.send(()).unwrap();
            let _ = held.recv_timeout(Duration::from_secs(5));
        });
        started.await.unwrap();
        let mut send = Box::pin(channel.send_file_to_with("p", file.path(), opts));
        assert!(tokio::time::timeout(Duration::from_millis(20), &mut send)
            .await
            .is_err());
        stop.cancel();
        let result = tokio::time::timeout(Duration::from_millis(150), send)
            .await
            .unwrap();
        assert!(matches!(
            result,
            Err(connekt_hub::ConnektError::FileCancelled)
        ));
        use futures_util::FutureExt;
        let stop_all = tokio_util::sync::CancellationToken::new();
        let mut waiting = Vec::new();
        let mut rejected = 0;
        for _ in 0..1000 {
            let options = connekt_hub::FileSendOptions {
                cancellation: stop_all.clone(),
                ..Default::default()
            };
            let mut attempt = Box::pin(channel.send_file_to_with("p", file.path(), options));
            match attempt.as_mut().now_or_never() {
                None => waiting.push(attempt),
                Some(Err(connekt_hub::ConnektError::FileQueueFull)) => rejected += 1,
                result => panic!("unexpected result {result:?}"),
            }
        }
        assert_eq!((waiting.len(), rejected), (68, 932));
        stop_all.cancel();
        for attempt in waiting {
            assert!(matches!(
                attempt.await,
                Err(connekt_hub::ConnektError::FileCancelled)
            ));
        }
        release.send(()).unwrap();
        busy.await.unwrap();
        hub.close().await;
    });
}

#[tokio::test]
async fn wireless_adb_shares_its_physical_group_with_lan() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut adb = multipath(TransportKind::Adb);
    adb.unverified_usb = true;
    let _a = connect_pipe(&hub, adb).await;
    let _l = connect_pipe(&hub, multipath(TransportKind::Lan)).await;
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let p = hub.get_peer("p").await.unwrap();
            if p.connection.paths.len() == 2 {
                assert!(p.connection.paths.iter().all(|p| p.group == "lan"));
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    hub.close().await;
}
