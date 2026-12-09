//! A frame's claimed sender must never override its connection or Hub.
mod common;

use common::{
    connect_pipe, next_business_timeout, route_header, wait_suspended, ConnectOpts, PipeHandle,
};
use connekt_hub::protocol::{
    read_frame, write_frame, CAP_RELIABLE_FAILOVER, DEFAULT_MAX_PAYLOAD_LEN, FLAG_IS_ERROR,
    PEER_BROADCAST, PEER_PC,
};
use connekt_hub::transport::into_stream_frame_connection;
use connekt_hub::{
    ConnectionMeta, ConnektHub, Frame, FrameType, RouteHeader,
    TransportKind::{Adb, Lan, Usbmux},
};
use serde_json::json;
use std::time::Duration;
use tokio::{sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;

const WAIT: Duration = Duration::from_secs(3);

async fn send(peer: &mut PipeHandle, frame: Frame) {
    write_frame(&mut peer.stream, &frame).await.unwrap();
}

async fn receive(peer: &mut PipeHandle, expected: FrameType) -> Frame {
    let frame = next_business_timeout(peer, WAIT)
        .await
        .expect("missing frame");
    assert_eq!(frame.frame_type, expected);
    frame
}

fn routed(kind: FrameType, src: &str, dst: &str, body: &'static str) -> Frame {
    Frame::with_json_header(kind, &route_header(src, dst, "work"), body).unwrap()
}

// Observe a subsequent frame on the same connection before checking for damage.
// This avoids treating slow delivery of a forged frame as successful rejection.
async fn barrier(hub: &ConnektHub, peer: &mut PipeHandle, seq: u64) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.on_message("barrier", move |msg| tx.send(msg.payload).unwrap())
        .await;
    let frame = Frame::with_json_header(
        FrameType::Data,
        &route_header("", PEER_PC, "barrier"),
        "processed",
    )
    .unwrap();
    send(peer, frame.with_seq(seq)).await;
    assert_eq!(
        timeout(WAIT, rx.recv()).await.unwrap().unwrap(),
        "processed"
    );
}

fn claimed_hello(peer_id: &str, reliable: bool) -> Frame {
    let mut hello = json!({
        "peer_id": peer_id, "device_id": "dev-phone",
        "package_name": "com.test.phone", "transport": "adb",
    });
    if reliable {
        hello["session_id"] = json!("impostor");
        hello["caps"] = json!([CAP_RELIABLE_FAILOVER]);
        hello["last_rx_seq"] = json!(1);
    }
    Frame::with_json_header(FrameType::Hello, &hello, "").unwrap()
}

#[tokio::test]
async fn lan_claiming_usb_cannot_register_reserved_ids_or_take_over_a_suspended_phone() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut phone = connect_pipe(&hub, ConnectOpts::reliable("phone", "real", Adb)).await;
    hub.send_to("phone", "work", "unconfirmed").await.unwrap();
    let original = receive(&mut phone, FrameType::Data).await;
    phone.disconnect.cancel();
    wait_suspended(&hub, "phone").await;

    let mut accepted = Vec::new();
    for id in [PEER_PC, PEER_BROADCAST, "", " \t\n", " pc ", " * ", "phone"] {
        for reliable in [true, false] {
            let (mut remote, server) = tokio::io::duplex(8192);
            hub.accept_connection(into_stream_frame_connection(
                server,
                ConnectionMeta {
                    adb_pairing: false,
                    wired_usb: false,
                    transport: Lan,
                    serial: None,
                    remote_addr: None,
                },
                CancellationToken::new(),
                None,
            ))
            .await
            .unwrap();
            write_frame(&mut remote, &claimed_hello(id, reliable))
                .await
                .unwrap();
            let reply = timeout(WAIT, read_frame(&mut remote, DEFAULT_MAX_PAYLOAD_LEN))
                .await
                .unwrap()
                .unwrap();
            if reply.is_some() {
                accepted.push((id, reliable));
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "accepted invalid LAN claims: {accepted:?}"
    );
    assert_eq!(hub.peer_count().await, 1);
    let mut resumed = connect_pipe(&hub, ConnectOpts::reliable("phone", "real", Lan)).await;
    assert!(resumed.ack.resumed);
    assert_eq!(receive(&mut resumed, FrameType::Data).await, original);
    // Only the complete reserved name is special. Spaces inside a name are valid.
    let mut helper = connect_pipe(&hub, ConnectOpts::legacy("pc helper", Lan)).await;
    hub.send_to("pc helper", "work", "hello").await.unwrap();
    assert_eq!(receive(&mut helper, FrameType::Data).await.payload, "hello");
    hub.shutdown();
}

#[tokio::test]
async fn identical_peers_on_two_hubs_cannot_acknowledge_or_answer_each_others_requests() {
    let a = ConnektHub::builder().start().await.unwrap();
    let b = ConnektHub::builder().start().await.unwrap();
    let mut first = connect_pipe(&a, ConnectOpts::reliable("phone", "same", Adb)).await;
    let mut other = connect_pipe(&b, ConnectOpts::reliable("phone", "same", Lan)).await;
    assert_ne!(first.ack.hub_id, other.ack.hub_id);

    let rpc = a.request_to("phone", "work", "only A", WAIT);
    tokio::pin!(rpc);
    let request = tokio::select! {
        result = &mut rpc => panic!("request ended before delivery: {result:?}"),
        frame = receive(&mut first, FrameType::Req) => frame,
    };
    first.disconnect.cancel();
    wait_suspended(&a, "phone").await;
    // Make the same ACK valid on B, not just an out-of-range number.
    b.send_to("phone", "work", "only B").await.unwrap();
    let local = receive(&mut other, FrameType::Data).await;
    assert_eq!(local.seq, request.seq);
    send(&mut other, Frame::ack(request.seq)).await;
    let fake = routed(FrameType::Resp, "phone", PEER_PC, "from B")
        .with_req_id(request.req_id)
        .with_seq(1);
    send(&mut other, fake).await;
    barrier(&b, &mut other, 2).await;
    b.shutdown_and_wait(WAIT).await;

    let mut resumed = connect_pipe(&a, ConnectOpts::reliable("phone", "same", Lan)).await;
    assert!(resumed.ack.resumed);
    assert_eq!(receive(&mut resumed, FrameType::Req).await, request);
    let reply = routed(FrameType::Resp, "phone", PEER_PC, "from A")
        .with_req_id(request.req_id)
        .with_seq(1);
    send(&mut resumed, reply).await;
    assert_eq!(rpc.await.unwrap(), "from A");
    a.shutdown();
}

#[tokio::test]
async fn second_hello_and_forged_routes_cannot_change_the_sender_or_redirect_a_reply() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut sender = connect_pipe(&hub, ConnectOpts::legacy("caller", Lan)).await;
    let mut worker = connect_pipe(&hub, ConnectOpts::reliable("worker", "s", Adb)).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.on_message("work", move |msg| tx.send(msg.src).unwrap())
        .await;
    send(&mut sender, claimed_hello(PEER_PC, true)).await;
    let mut route = route_header(PEER_PC, "", "work");
    route.dsts = vec![PEER_PC.into(), "worker".into()];
    send(
        &mut sender,
        Frame::with_json_header(FrameType::Data, &route, "msg").unwrap(),
    )
    .await;
    assert_eq!(timeout(WAIT, rx.recv()).await.unwrap().unwrap(), "caller");
    let msg = receive(&mut worker, FrameType::Data).await;
    assert_eq!(msg.parse_header::<RouteHeader>().unwrap().src, "caller");

    let query = routed(FrameType::Req, "worker", "worker", "ask").with_req_id(42);
    send(&mut sender, query).await;
    let forwarded = receive(&mut worker, FrameType::Req).await;
    assert_eq!(
        forwarded.parse_header::<RouteHeader>().unwrap().src,
        "caller"
    );
    // The correct responder attempts to attribute its reply to the PC and
    // send it back to itself. The original caller must receive it as worker.
    let reply = routed(FrameType::Resp, PEER_PC, "worker", "answer")
        .with_req_id(forwarded.req_id)
        .with_seq(1);
    send(&mut worker, reply).await;
    let received = receive(&mut sender, FrameType::Resp).await;
    assert_eq!(received.req_id, 42);
    assert_eq!(received.payload, "answer");
    let route: RouteHeader = received.parse_header().unwrap();
    assert_eq!(route.src, "worker");
    assert_eq!(route.dst, "caller");
    hub.shutdown();
}

#[tokio::test]
async fn forged_pc_success_and_error_do_not_complete_two_callers_sharing_a_request_id() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut a = connect_pipe(&hub, ConnectOpts::reliable("a", "one", Adb)).await;
    let mut b = connect_pipe(&hub, ConnectOpts::reliable("b", "two", Lan)).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.on_request("work", move |req| {
        let (release, wait) = tokio::sync::oneshot::channel();
        tx.send((req.src, release)).unwrap();
        async move {
            wait.await.unwrap();
            Ok(req.payload)
        }
    })
    .await;
    // Each caller claims the other's identity and tries to answer for the PC.
    let mut pending = Vec::new();
    for (peer, actual, claimed) in [(&mut a, "a", "b"), (&mut b, "b", "a")] {
        let query = routed(FrameType::Req, claimed, PEER_PC, actual)
            .with_req_id(77)
            .with_seq(1);
        send(peer, query).await;
        let (src, release) = timeout(WAIT, rx.recv()).await.unwrap().unwrap();
        assert_eq!(src, actual);
        pending.push((peer, actual, claimed, release));
    }
    for (peer, actual, claimed, _) in &mut pending {
        let flags = if *actual == "a" { FLAG_IS_ERROR } else { 0 };
        let fake = routed(FrameType::Resp, PEER_PC, claimed, "forged")
            .with_req_id(77)
            .with_flags(flags)
            .with_seq(2);
        send(peer, fake).await;
        barrier(&hub, peer, 3).await;
    }
    for (peer, actual, _, release) in pending.into_iter().rev() {
        release.send(()).unwrap();
        let reply = receive(peer, FrameType::Resp).await;
        assert_eq!(reply.req_id, 77);
        assert!(!reply.is_error());
        assert_eq!(reply.payload, actual);
        let route: RouteHeader = reply.parse_header().unwrap();
        assert_eq!(route.src, PEER_PC);
        assert_eq!(route.dst, actual);
    }
    hub.shutdown();
}

#[tokio::test]
async fn forged_chunks_eof_and_cancellations_cannot_change_someone_elses_multicast() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut sender = connect_pipe(&hub, ConnectOpts::reliable("sender", "a", Adb)).await;
    let mut sink = connect_pipe(&hub, ConnectOpts::reliable("sink", "b", Usbmux)).await;
    let mut other = connect_pipe(&hub, ConnectOpts::reliable("other", "c", Lan)).await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    hub.on_stream("work", move |stream| {
        let _ = tx.send(stream);
        async {}
    })
    .await;
    let mut route = route_header(PEER_PC, "", "work");
    route.dsts = vec![PEER_PC.into(), "sink".into()];
    let open = Frame::with_json_header(FrameType::StreamOpen, &route, "")
        .unwrap()
        .with_stream_id(1)
        .with_seq(1);
    send(&mut sender, open).await;
    let mut pc = timeout(WAIT, rx.recv()).await.unwrap().unwrap();
    assert_eq!(pc.src(), "sender");
    let downstream = receive(&mut sink, FrameType::StreamOpen).await;
    assert_eq!(
        downstream.parse_header::<RouteHeader>().unwrap().src,
        "sender"
    );

    // The third peer knows both endpoints' IDs, including the PC's local ID.
    let fake = routed(FrameType::StreamChunk, "sender", "sink", "injected").with_stream_id(1);
    send(&mut other, fake.with_seq(1)).await;
    let close = routed(FrameType::StreamClose, "sender", "sink", "").with_stream_id(1);
    send(&mut other, close.clone().with_seq(2)).await;
    send(&mut other, close.with_flags(FLAG_IS_ERROR).with_seq(3)).await;
    for (seq, src, id) in [
        (4, "sink", downstream.stream_id),
        (5, PEER_PC, pc.stream_id()),
    ] {
        let cancel = routed(FrameType::StreamClose, src, "sender", "")
            .with_stream_id(id)
            .with_flags(FLAG_IS_ERROR)
            .with_seq(seq);
        send(&mut other, cancel).await;
    }
    barrier(&hub, &mut other, 6).await;
    assert_eq!(hub.active_stream_count().await, 1);
    let chunk = Frame {
        payload: "original".into(),
        ..Frame::new(FrameType::StreamChunk)
            .with_stream_id(1)
            .with_seq(2)
    };
    send(&mut sender, chunk).await;
    send(
        &mut sender,
        Frame::new(FrameType::StreamClose)
            .with_stream_id(1)
            .with_seq(3),
    )
    .await;
    let actual = receive(&mut sink, FrameType::StreamChunk).await;
    assert_eq!(actual.stream_id, downstream.stream_id);
    assert_eq!(actual.payload, "original");
    let eof = receive(&mut sink, FrameType::StreamClose).await;
    assert_eq!(eof.stream_id, downstream.stream_id);
    assert!(!eof.is_error());
    assert_eq!(
        timeout(WAIT, pc.recv()).await.unwrap().unwrap().unwrap(),
        "original"
    );
    assert!(timeout(WAIT, pc.recv()).await.unwrap().is_none());
    assert_eq!(hub.active_stream_count().await, 0);
    hub.shutdown();
}
