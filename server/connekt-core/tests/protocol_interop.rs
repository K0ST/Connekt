mod common;

use bytes::Bytes;
use common::{connect_pipe, next_business, route_header, ConnectOpts};
use connekt_core::error::ErrorCode;
use connekt_core::protocol::{
    write_frame, Frame, FrameType, RouteHeader, TransportKind, FIXED_HEADER_LEN, FLAG_HAS_SEQ,
    FLAG_IS_ERROR,
};
use connekt_core::ConnektHub;

/// Bug 01: Browser Peer SDK (CK v1 without `reliable_failover`) sends `REQ` to a reliable mobile
/// peer. The mobile peer replies with `FLAG_HAS_SEQ` (`flags=0x02, seq=1`). Hub MUST strip the
/// source link's session flag and emit a clean CK v1 `RESP` (`flags=0x00, seq=0`, 19-byte header).
/// Supports `REVIEW_RESPONSE_BIN` for external TypeScript `decodeFrame()` cross-verification.
#[tokio::test]
async fn legacy_browser_peer_receives_clean_v1_success_reply_from_reliable_mobile() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut browser = connect_pipe(&hub, ConnectOpts::legacy("browser", TransportKind::Lan)).await;
    let mut phone = connect_pipe(
        &hub,
        ConnectOpts::reliable("phone", "phone-sess-1", TransportKind::Adb),
    )
    .await;

    let ask = Frame::with_json_header(
        FrameType::Req,
        &route_header("browser", "phone", "echo"),
        Bytes::from_static(b"hello"),
    )
    .unwrap()
    .with_req_id(2);
    write_frame(&mut browser.stream, &ask).await.unwrap();

    let call = next_business(&mut phone).await.expect("phone receives REQ");
    assert_eq!(call.frame_type, FrameType::Req);
    assert!(call.has_seq(), "reliable phone must receive sequenced REQ");
    assert_eq!(call.seq, 1);

    let reply = Frame::with_json_header(
        FrameType::Resp,
        &route_header("phone", "browser", "echo"),
        Bytes::from_static(b"hello"),
    )
    .unwrap()
    .with_req_id(call.req_id)
    .with_seq(1);
    write_frame(&mut phone.stream, &reply).await.unwrap();

    let out = next_business(&mut browser)
        .await
        .expect("browser receives RESP");
    assert_eq!(out.frame_type, FrameType::Resp);
    assert_eq!(out.req_id, 2);
    assert_eq!(out.payload, Bytes::from_static(b"hello"));

    let encoded = out.encode().unwrap();
    if let Ok(path) = std::env::var("REVIEW_RESPONSE_BIN") {
        std::fs::write(path, &encoded).unwrap();
    }

    assert_eq!(out.flags, 0, "legacy v1 success reply must have flags=0");
    assert_eq!(out.seq, 0);
    assert!(
        !out.has_seq(),
        "legacy browser peer must receive a CK v1 reply without FLAG_HAS_SEQ"
    );
    assert_eq!(
        encoded.len(),
        FIXED_HEADER_LEN + out.header.len() + out.payload.len(),
        "v1 wire length must NOT include 8-byte seq extension"
    );
    hub.shutdown();
}

/// Bug 01 edge case: When a reliable mobile peer replies with an error (`FLAG_IS_ERROR | FLAG_HAS_SEQ`),
/// Hub MUST preserve `FLAG_IS_ERROR` while stripping `FLAG_HAS_SEQ` for the legacy browser peer.
#[tokio::test]
async fn legacy_browser_peer_receives_clean_v1_error_reply_preserving_error_flag_only() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut browser = connect_pipe(&hub, ConnectOpts::legacy("browser", TransportKind::Lan)).await;
    let mut phone = connect_pipe(
        &hub,
        ConnectOpts::reliable("phone", "phone-sess-err", TransportKind::Adb),
    )
    .await;

    let ask = Frame::with_json_header(
        FrameType::Req,
        &route_header("browser", "phone", "fail_op"),
        Bytes::from_static(b"bad"),
    )
    .unwrap()
    .with_req_id(7);
    write_frame(&mut browser.stream, &ask).await.unwrap();

    let call = next_business(&mut phone).await.expect("phone receives REQ");
    let mut err_hdr = route_header("phone", "browser", "fail_op");
    err_hdr.err_code = Some(ErrorCode::HandlerError);
    err_hdr.err_msg = Some("boom".into());
    let err_reply = Frame::with_json_header(FrameType::Resp, &err_hdr, Bytes::new())
        .unwrap()
        .with_req_id(call.req_id)
        .with_flags(FLAG_IS_ERROR | FLAG_HAS_SEQ | 0x80) // include unknown bit too
        .with_seq(1);
    write_frame(&mut phone.stream, &err_reply).await.unwrap();

    let out = next_business(&mut browser)
        .await
        .expect("browser receives error RESP");
    assert_eq!(out.frame_type, FrameType::Resp);
    assert_eq!(out.req_id, 7);
    assert_eq!(
        out.flags, FLAG_IS_ERROR,
        "only FLAG_IS_ERROR may propagate across connections"
    );
    assert!(out.is_error());
    assert!(!out.has_seq());
    assert_eq!(out.seq, 0);
    let parsed: RouteHeader = out.parse_header().unwrap();
    assert_eq!(parsed.err_code, Some(ErrorCode::HandlerError));
    assert_eq!(parsed.err_msg.as_deref(), Some("boom"));
    hub.shutdown();
}

/// Bug 01 edge case: When TWO reliable peers exchange requests/replies (both success and error),
/// Hub re-sequences each forwarded reply under the destination session's own monotonic sequence
/// numbers rather than reusing the source link's sequence number.
#[tokio::test]
async fn reliable_to_reliable_p2p_request_reply_resequences_cleanly_on_target_session() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut peer_a = connect_pipe(
        &hub,
        ConnectOpts::reliable("peer-a", "sess-a", TransportKind::Adb),
    )
    .await;
    let mut peer_b = connect_pipe(
        &hub,
        ConnectOpts::reliable("peer-b", "sess-b", TransportKind::Lan),
    )
    .await;

    // 1. Success reply (peer_b stamps seq=1 after receiving req, plus a prior dummy seq=1 so reply has seq=2).
    let ask1 = Frame::with_json_header(
        FrameType::Req,
        &route_header("peer-a", "peer-b", "echo"),
        Bytes::from_static(b"ping1"),
    )
    .unwrap()
    .with_req_id(11)
    .with_seq(1);
    write_frame(&mut peer_a.stream, &ask1).await.unwrap();
    let call1 = next_business(&mut peer_b).await.expect("peer_b gets req1");

    // Advance peer_b's outbound seq with an unrelated DATA to pc so its reply uses seq=2 while peer_a expects seq=1.
    let noise = Frame::with_json_header(
        FrameType::Data,
        &route_header("peer-b", "pc", "noop"),
        Bytes::from_static(b"x"),
    )
    .unwrap()
    .with_seq(1);
    write_frame(&mut peer_b.stream, &noise).await.unwrap();

    let reply1 = Frame::with_json_header(
        FrameType::Resp,
        &route_header("peer-b", "peer-a", "echo"),
        Bytes::from_static(b"pong1"),
    )
    .unwrap()
    .with_req_id(call1.req_id)
    .with_seq(2);
    write_frame(&mut peer_b.stream, &reply1).await.unwrap();

    let out1 = next_business(&mut peer_a).await.expect("peer_a gets resp1");
    assert_eq!(out1.frame_type, FrameType::Resp);
    assert_eq!(out1.req_id, 11);
    assert!(!out1.is_error());
    assert!(out1.has_seq());
    assert_eq!(
        out1.seq, 1,
        "destination reliable session must stamp its own monotonic seq=1"
    );
    assert_eq!(out1.payload, Bytes::from_static(b"pong1"));

    // 2. Error reply from peer_b -> peer_a must preserve FLAG_IS_ERROR AND get destination seq=2.
    let ask2 = Frame::with_json_header(
        FrameType::Req,
        &route_header("peer-a", "peer-b", "echo"),
        Bytes::from_static(b"ping2"),
    )
    .unwrap()
    .with_req_id(12)
    .with_seq(2);
    write_frame(&mut peer_a.stream, &ask2).await.unwrap();
    let call2 = next_business(&mut peer_b).await.expect("peer_b gets req2");

    let mut err_hdr = route_header("peer-b", "peer-a", "echo");
    err_hdr.err_code = Some(ErrorCode::NoHandler);
    err_hdr.err_msg = Some("missing".into());
    let reply2 = Frame::with_json_header(FrameType::Resp, &err_hdr, Bytes::new())
        .unwrap()
        .with_req_id(call2.req_id)
        .with_flags(FLAG_IS_ERROR)
        .with_seq(3);
    write_frame(&mut peer_b.stream, &reply2).await.unwrap();

    let out2 = next_business(&mut peer_a).await.expect("peer_a gets resp2");
    assert_eq!(out2.frame_type, FrameType::Resp);
    assert_eq!(out2.req_id, 12);
    assert!(out2.is_error());
    assert!(out2.has_seq());
    assert_eq!(out2.seq, 2);
    assert_eq!(
        out2.parse_header::<RouteHeader>().unwrap().err_code,
        Some(ErrorCode::NoHandler)
    );
    hub.shutdown();
}
