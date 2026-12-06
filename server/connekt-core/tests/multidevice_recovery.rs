//! Exercise faults in one conversation while another conversation is still live.
mod common;

use bytes::Bytes;
use common::{
    connect_pipe, next_business_timeout, route_header, wait_suspended, ConnectOpts, PipeHandle,
};
use connekt_core::protocol::{write_frame, PEER_PC};
use connekt_core::{
    ConnektError, ConnektHub, ErrorCode, Frame, FrameType, HubConfig, RouteHeader,
    TransportKind::{self, Adb, Lan, Usbmux},
};
use std::time::Duration;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(3);

async fn connect(hub: &ConnektHub, name: &str, session: &str, kind: TransportKind) -> PipeHandle {
    connect_pipe(hub, ConnectOpts::reliable(name, session, kind)).await
}

async fn receive(peer: &mut PipeHandle, kind: FrameType) -> Frame {
    let frame = next_business_timeout(peer, WAIT)
        .await
        .unwrap_or_else(|| panic!("missing {kind:?}"));
    assert_eq!(frame.frame_type, kind);
    frame
}

async fn send(peer: &mut PipeHandle, frame: Frame) {
    write_frame(&mut peer.stream, &frame).await.unwrap();
}

async fn chunk(peer: &mut PipeHandle, id: u32, bytes: &[u8]) -> u64 {
    let frame = receive(peer, FrameType::StreamChunk).await;
    assert_eq!(frame.stream_id, id);
    assert_eq!(frame.payload.as_ref(), bytes);
    frame.seq
}

async fn eof(peer: &mut PipeHandle, id: u32) {
    let close = receive(peer, FrameType::StreamClose).await;
    assert_eq!(close.stream_id, id);
    assert!(!close.is_error(), "{close:?}");
}

fn reply(request: &Frame, payload: &'static str, seq: u64) -> Frame {
    let route: RouteHeader = request.parse_header().unwrap();
    Frame::with_json_header(
        FrameType::Resp,
        &route_header(&route.dst, &route.src, &route.ch),
        payload,
    )
    .unwrap()
    .with_req_id(request.req_id)
    .with_seq(seq)
}

#[tokio::test]
async fn multicast_survives_repeated_disconnects_while_another_receiver_answers_requests() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut moving = connect(&hub, "moving", "same", Adb).await;
    let mut stable = connect(&hub, "stable", "ios", Usbmux).await;
    let file = hub
        .open_stream(["moving", "stable"], "file", Default::default())
        .await
        .unwrap();
    let open = receive(&mut moving, FrameType::StreamOpen).await;
    let stable_id = receive(&mut stable, FrameType::StreamOpen).await.stream_id;
    let mut cursor = open.seq;

    for (i, kind) in [Lan, Adb, Lan, Adb].into_iter().enumerate() {
        let lost = Bytes::from(vec![i as u8; 8192]);
        let offline = Bytes::from(vec![i as u8 + 20; 8192]);
        file.write(lost.clone()).await.unwrap();
        chunk(&mut stable, stable_id, &lost).await;
        // Simulate loss after the Hub wrote this chunk but before the app committed it.
        assert_eq!(chunk(&mut moving, open.stream_id, &lost).await, cursor + 1);
        moving.disconnect.cancel();
        wait_suspended(&hub, "moving").await;

        file.write(offline.clone()).await.unwrap();
        chunk(&mut stable, stable_id, &offline).await;
        let (result, ()) = tokio::join!(hub.request_to("stable", "status", "ping", WAIT), async {
            let req = receive(&mut stable, FrameType::Req).await;
            send(&mut stable, reply(&req, "alive", i as u64 + 1)).await;
        });
        assert_eq!(result.unwrap(), "alive");

        moving = connect_pipe(
            &hub,
            ConnectOpts {
                last_rx_seq: cursor,
                ..ConnectOpts::reliable("moving", "same", kind)
            },
        )
        .await;
        assert!(moving.ack.resumed);
        assert_eq!(chunk(&mut moving, open.stream_id, &lost).await, cursor + 1);
        assert_eq!(
            chunk(&mut moving, open.stream_id, &offline).await,
            cursor + 2
        );
        cursor += 2;
    }
    file.close().await.unwrap();
    eof(&mut moving, open.stream_id).await;
    eof(&mut stable, stable_id).await;
    assert_eq!(hub.active_stream_count().await, 0);
    hub.shutdown();
}

#[tokio::test]
async fn expiry_prunes_only_the_lost_receiver_and_never_rejoins_it_to_an_old_file() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            session_resume_timeout: Duration::from_millis(100),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let mut gone = connect(&hub, "gone", "s", Adb).await;
    let mut live = connect(&hub, "live", "s", Lan).await;
    let group = hub
        .open_stream(["gone", "live"], "file", Default::default())
        .await
        .unwrap();
    let direct = hub
        .open_stream("gone", "file", Default::default())
        .await
        .unwrap();
    let live_id = receive(&mut live, FrameType::StreamOpen).await.stream_id;
    receive(&mut gone, FrameType::StreamOpen).await;
    receive(&mut gone, FrameType::StreamOpen).await;
    let rpc = hub.request_to("gone", "cmd", "old", WAIT);
    tokio::pin!(rpc);
    tokio::select! {
        result = &mut rpc => panic!("request ended before disconnect: {result:?}"),
        _ = receive(&mut gone, FrameType::Req) => {}
    }
    gone.disconnect.cancel();
    wait_suspended(&hub, "gone").await;
    group.write("during gap").await.unwrap();
    chunk(&mut live, live_id, b"during gap").await;
    assert!(matches!(rpc.await, Err(ConnektError::PeerOffline(id)) if id == "gone"));
    let (code, _) = timeout(WAIT, direct.watch_closed()).await.unwrap().unwrap();
    assert_eq!(code, ErrorCode::PeerOffline);
    assert!(direct
        .write("must not reach the new session")
        .await
        .is_err());
    assert_eq!(hub.active_stream_count().await, 1);

    // Even the original session ID cannot revive a file after the grace period.
    let mut fresh = connect(&hub, "gone", "s", Lan).await;
    assert!(!fresh.ack.resumed);
    group.write("tail").await.unwrap();
    group.close().await.unwrap();
    chunk(&mut live, live_id, b"tail").await;
    eof(&mut live, live_id).await;
    let next = hub
        .open_stream("gone", "file", Default::default())
        .await
        .unwrap();
    next.write("new").await.unwrap();
    next.close().await.unwrap();
    let first = receive(&mut fresh, FrameType::StreamOpen).await;
    assert_eq!(first.seq, 1);
    chunk(&mut fresh, first.stream_id, b"new").await;
    eof(&mut fresh, first.stream_id).await;
    assert_eq!(hub.active_stream_count().await, 0);
    hub.shutdown();
}

fn call(src: &str, payload: &'static str) -> Frame {
    Frame::with_json_header(
        FrameType::Req,
        &route_header(src, "worker", "work"),
        payload,
    )
    .unwrap()
    .with_req_id(7)
    .with_seq(1)
}

async fn expect_reply(peer: &mut PipeHandle, dst: &str, body: &str) {
    let frame = receive(peer, FrameType::Resp).await;
    let route: RouteHeader = frame.parse_header().unwrap();
    assert_eq!(frame.req_id, 7);
    assert!(!frame.is_error());
    assert_eq!(frame.payload.as_ref(), body.as_bytes());
    assert_eq!(route.src, "worker");
    assert_eq!(route.dst, dst);
}

#[tokio::test]
async fn same_request_id_on_two_callers_survives_one_resume_and_one_restart() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut a = connect(&hub, "a", "same", Adb).await;
    let mut b = connect(&hub, "b", "old", Usbmux).await;
    let mut worker = connect(&hub, "worker", "s", Lan).await;
    send(&mut a, call("a", "first")).await;
    let first = receive(&mut worker, FrameType::Req).await;
    send(&mut b, call("b", "stale")).await;
    let stale = receive(&mut worker, FrameType::Req).await;
    assert_ne!(first.req_id, stale.req_id);
    a.disconnect.cancel();
    wait_suspended(&hub, "a").await;
    let mut restarted = connect(&hub, "b", "new", Usbmux).await;
    assert!(!restarted.ack.resumed);
    send(&mut restarted, call("b", "new")).await;
    let new = receive(&mut worker, FrameType::Req).await;
    assert_ne!(stale.req_id, new.req_id);
    assert_eq!(new.payload, "new");

    // The old response arrives when the restarted caller already reused its request ID.
    send(&mut worker, reply(&stale, "stale result", 1)).await;
    send(&mut worker, reply(&new, "new result", 2)).await;
    send(&mut worker, reply(&first, "first result", 3)).await;
    expect_reply(&mut restarted, "b", "new result").await;
    let mut resumed = connect(&hub, "a", "same", Lan).await;
    assert!(resumed.ack.resumed);
    expect_reply(&mut resumed, "a", "first result").await;
    hub.shutdown();
}

#[tokio::test]
async fn suspended_worker_skips_commands_from_a_replaced_caller_without_losing_other_work() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let worker = connect(&hub, "worker", "s", Adb).await;
    let mut old = connect(&hub, "app", "old", Lan).await;
    let mut other = connect(&hub, "other", "s", Usbmux).await;
    worker.disconnect.cancel();
    wait_suspended(&hub, "worker").await;
    // The following DATA frame is a barrier on the same pipe. Its arrival at the PC
    // proves that the previous command has been processed while the worker is offline.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    hub.on_message("queued", move |msg| tx.send(msg.src).unwrap())
        .await;
    let barrier = |src: &str| {
        Frame::with_json_header(FrameType::Data, &route_header(src, PEER_PC, "queued"), "")
            .unwrap()
            .with_seq(2)
    };
    send(&mut old, call("app", "never execute")).await;
    send(&mut old, barrier("app")).await;
    assert_eq!(timeout(WAIT, rx.recv()).await.unwrap().unwrap(), "app");
    send(&mut other, call("other", "keep")).await;
    send(&mut other, barrier("other")).await;
    assert_eq!(timeout(WAIT, rx.recv()).await.unwrap().unwrap(), "other");
    let mut fresh = connect(&hub, "app", "new", Lan).await;
    assert!(!fresh.ack.resumed);
    send(&mut fresh, call("app", "fresh")).await;
    let mut worker = connect(&hub, "worker", "s", Lan).await;
    assert!(worker.ack.resumed);
    let keep = receive(&mut worker, FrameType::Req).await;
    let current = receive(&mut worker, FrameType::Req).await;
    assert_eq!((keep.seq, current.seq), (1, 2));
    assert_eq!(keep.payload, "keep");
    assert_eq!(current.payload, "fresh");
    send(&mut worker, reply(&current, "done", 1)).await;
    send(&mut worker, reply(&keep, "kept", 2)).await;
    expect_reply(&mut other, "other", "kept").await;
    expect_reply(&mut fresh, "app", "done").await;
    hub.shutdown();
}

async fn open_upload(peer: &mut PipeHandle, src: &str, sink: &mut PipeHandle) -> u32 {
    let open = Frame::with_json_header(
        FrameType::StreamOpen,
        &route_header(src, "sink", "file"),
        "",
    )
    .unwrap()
    .with_stream_id(1)
    .with_seq(1);
    send(peer, open).await;
    let forwarded = receive(sink, FrameType::StreamOpen).await;
    assert_eq!(forwarded.parse_header::<RouteHeader>().unwrap().src, src);
    forwarded.stream_id
}

fn upload_chunk(seq: u64, payload: &'static str) -> Frame {
    Frame {
        payload: Bytes::from_static(payload.as_bytes()),
        ..Frame::new(FrameType::StreamChunk)
            .with_stream_id(1)
            .with_seq(seq)
    }
}

fn upload_finished(seq: u64) -> Frame {
    Frame::new(FrameType::StreamClose)
        .with_stream_id(1)
        .with_seq(seq)
}

#[tokio::test]
async fn same_upload_id_survives_one_sender_replaying_chunks_while_the_other_restarts() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut sink = connect(&hub, "sink", "s", Lan).await;
    let mut a = connect(&hub, "a", "same", Adb).await;
    let mut b = connect(&hub, "b", "old", Usbmux).await;
    let a_id = open_upload(&mut a, "a", &mut sink).await;
    let old_id = open_upload(&mut b, "b", &mut sink).await;
    assert_ne!(a_id, old_id);
    send(&mut a, upload_chunk(2, "prefix")).await;
    chunk(&mut sink, a_id, b"prefix").await;
    send(&mut b, upload_chunk(2, "incomplete")).await;
    chunk(&mut sink, old_id, b"incomplete").await;

    a.disconnect.cancel();
    wait_suspended(&hub, "a").await;
    let mut fresh = connect(&hub, "b", "new", Usbmux).await;
    assert!(!fresh.ack.resumed);
    let aborted = receive(&mut sink, FrameType::StreamClose).await;
    assert_eq!(aborted.stream_id, old_id);
    assert!(aborted.is_error());
    let status: RouteHeader = aborted.parse_header().unwrap();
    assert_eq!(status.err_code, Some(ErrorCode::PeerOffline));
    let b_id = open_upload(&mut fresh, "b", &mut sink).await;
    assert_ne!(b_id, a_id);
    assert_eq!(hub.active_stream_count().await, 2);

    let mut resumed = connect(&hub, "a", "same", Lan).await;
    assert!(resumed.ack.resumed);
    assert_eq!(resumed.ack.last_rx_seq, 2);
    // A replayed prefix must not be forwarded. A premature EOF must wait for the gap.
    send(&mut resumed, upload_chunk(2, "prefix")).await;
    send(&mut resumed, upload_finished(4)).await;
    send(&mut fresh, upload_chunk(2, "replacement")).await;
    chunk(&mut sink, b_id, b"replacement").await;
    send(&mut resumed, upload_chunk(3, "tail")).await;
    chunk(&mut sink, a_id, b"tail").await;
    eof(&mut sink, a_id).await;
    send(&mut fresh, upload_finished(3)).await;
    eof(&mut sink, b_id).await;
    assert_eq!(hub.active_stream_count().await, 0);
    hub.shutdown();
}

#[tokio::test]
async fn hub_shutdown_releases_both_live_and_suspended_requests_and_their_shared_stream() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut a = connect(&hub, "a", "one", Adb).await;
    let mut b = connect(&hub, "b", "two", Lan).await;
    let file = hub
        .open_stream(["a", "b"], "file", Default::default())
        .await
        .unwrap();
    receive(&mut a, FrameType::StreamOpen).await;
    receive(&mut b, FrameType::StreamOpen).await;

    // Stop the Hub only after both requests have actually reached the devices.
    // Neither caller should wait for its own deadline or the 10 s reconnect window.
    let deadline = Duration::from_secs(60);
    let (a_result, b_result, closed, ()) = timeout(WAIT, async {
        tokio::join!(
            hub.request_to("a", "work", "first", deadline),
            hub.request_to("b", "work", "second", deadline),
            file.watch_closed(),
            async {
                receive(&mut a, FrameType::Req).await;
                receive(&mut b, FrameType::Req).await;
                a.disconnect.cancel();
                wait_suspended(&hub, "a").await;
                assert_eq!(hub.peer_connection_counts().await, (1, 1));
                hub.shutdown();
            }
        )
    })
    .await
    .expect("shutdown left a request or stream hanging");
    assert!(matches!(a_result, Err(ConnektError::PeerOffline(id)) if id == "a"));
    assert!(matches!(b_result, Err(ConnektError::PeerOffline(id)) if id == "b"));
    assert_eq!(closed.unwrap().0, ErrorCode::PeerOffline);
    assert_eq!(hub.active_stream_count().await, 0);
    assert_eq!(hub.peer_count().await, 0);
}
