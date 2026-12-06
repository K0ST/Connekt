mod common;

use bytes::Bytes;
use common::{
    connect_pipe, next_business, next_business_timeout, route_header, wait_suspended, ConnectOpts,
};
use connekt_core::error::ConnektError;
use connekt_core::protocol::{write_frame, Frame, FrameType, TransportKind, PEER_PC};
use connekt_core::{ConnektHub, HubConfig};
use std::time::{Duration, Instant};

/// Bug 04: A `hub.request_to` that times out while the peer is offline (suspended in grace window)
/// MUST NOT be delivered after the peer reconnects, and skipping it before sequencing MUST NOT
/// leave a sequence number gap for subsequent frames.
#[tokio::test]
async fn timed_out_pc_request_while_offline_is_never_delivered_after_reconnect() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let old = connect_pipe(&hub, ConnectOpts::reliable("p", "same", TransportKind::Adb)).await;
    old.disconnect.cancel();
    wait_suspended(&hub, "p").await;

    let result = hub
        .request_to("p", "sample", "expired", Duration::from_millis(40))
        .await;
    assert!(matches!(result, Err(ConnektError::Timeout(_))));

    let mut new = connect_pipe(&hub, ConnectOpts::reliable("p", "same", TransportKind::Lan)).await;
    assert!(new.ack.resumed);

    let delivered = next_business_timeout(&mut new, Duration::from_millis(120)).await;
    assert!(
        delivered.is_none(),
        "unsent expired request must not be delivered after reconnection: {:?}",
        delivered.as_ref().map(|f| (&f.frame_type, &f.payload))
    );

    // Next fresh message must receive seq=1 (zero sequence gap left by the skipped expired REQ).
    hub.send_to("p", "sample", "fresh-after-timeout")
        .await
        .unwrap();
    let fresh = next_business(&mut new)
        .await
        .expect("fresh message must arrive");
    assert_eq!(fresh.frame_type, FrameType::Data);
    assert_eq!(fresh.seq, 1, "skipping expired unsent REQ must not leave a seq gap");
    assert_eq!(fresh.payload, Bytes::from_static(b"fresh-after-timeout"));
    hub.shutdown();
}

/// Bug 04 edge case: When the peer's outbound queue is completely full, `hub.request_to` MUST share
/// a single end-to-end deadline covering queueing + sending + reply wait, return `Timeout`
/// promptly instead of hanging, and never deliver the timed-out request once the queue drains.
#[tokio::test]
async fn pc_request_shares_single_deadline_across_full_queue_and_reply_wait() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            outbound_queue_capacity: 2,
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    // Connect peer and suspend it (0 active pipes -> pump parks without draining `high` lane).
    let old = connect_pipe(&hub, ConnectOpts::reliable("p", "sess-full", TransportKind::Adb)).await;
    old.disconnect.cancel();
    wait_suspended(&hub, "p").await;

    // Fill all 2 slots of the high-priority outbound queue deterministically.
    hub.send_to("p", "fill", "f1").await.unwrap();
    hub.send_to("p", "fill", "f2").await.unwrap();

    // Queue is now full; a 60 ms request MUST time out around 60 ms rather than blocking forever.
    let t0 = Instant::now();
    let res = hub
        .request_to("p", "rpc", "must-timeout", Duration::from_millis(60))
        .await;
    let elapsed = t0.elapsed();
    assert!(matches!(res, Err(ConnektError::Timeout(_))));
    assert!(
        elapsed < Duration::from_millis(300),
        "request on full queue took too long: {elapsed:?}"
    );

    // Reconnect peer and drain all delivered frames -> only f1 and f2 should appear, NEVER "must-timeout".
    let mut peer =
        connect_pipe(&hub, ConnectOpts::reliable("p", "sess-full", TransportKind::Lan)).await;
    assert!(peer.ack.resumed);
    let mut payloads = Vec::new();
    for _ in 0..2 {
        let f = next_business(&mut peer).await.expect("fill frame");
        assert_eq!(f.frame_type, FrameType::Data);
        payloads.push(f.payload);
    }
    assert_eq!(
        payloads,
        vec![Bytes::from_static(b"f1"), Bytes::from_static(b"f2")]
    );
    let extra = next_business_timeout(&mut peer, Duration::from_millis(100)).await;
    assert!(
        extra.is_none(),
        "timed-out request must never leak after full queue drains: {extra:?}"
    );
    hub.shutdown();
}

/// Bug 05: A `RESP` from a different connected peer (even if it spoofs `route.src` in the JSON
/// header) MUST be ignored and MUST NOT consume or complete a pending PC `hub.request_to`.
#[tokio::test]
async fn wrong_responder_cannot_complete_pc_request() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut target = connect_pipe(
        &hub,
        ConnectOpts::reliable("target", "target-session", TransportKind::Adb),
    )
    .await;
    let mut other = connect_pipe(
        &hub,
        ConnectOpts::reliable("other", "other-session", TransportKind::Lan),
    )
    .await;

    let request = hub.request_to("target", "sample", "query", Duration::from_millis(750));
    tokio::pin!(request);
    let req = tokio::select! {
        r = &mut request => panic!("request completed too early: {r:?}"),
        f = next_business(&mut target) => f.unwrap()
    };
    assert_eq!(req.frame_type, FrameType::Req);

    let make_reply = |header_src: &str, body: &'static [u8], seq: u64| {
        Frame::with_json_header(
            FrameType::Resp,
            &route_header(header_src, PEER_PC, "sample"),
            Bytes::from_static(body),
        )
        .unwrap()
        .with_req_id(req.req_id)
        .with_seq(seq)
    };

    // 1. Other peer replies honestly with its own src -> must be ignored.
    write_frame(&mut other.stream, &make_reply("other", b"other", 1))
        .await
        .unwrap();
    // 2. Other peer replies while spoofing `route.src = "target"` -> MUST STILL be ignored!
    write_frame(&mut other.stream, &make_reply("target", b"spoofed", 2))
        .await
        .unwrap();

    let early = tokio::time::timeout(Duration::from_millis(80), &mut request).await;
    assert!(
        early.is_err(),
        "replies from another device must leave the original PC request pending: {early:?}"
    );

    // 3. Real target peer replies -> succeeds with target's payload!
    write_frame(&mut target.stream, &make_reply("target", b"target", 1))
        .await
        .unwrap();
    assert_eq!(request.await.unwrap(), Bytes::from_static(b"target"));
    hub.shutdown();
}

/// Bug 05 edge case: On the Peer -> Peer forwarded request path, a third device replying with the
/// Hub-allocated `req_id` (both honestly and with spoofed `route.src`) MUST be ignored so the
/// intended target peer's real reply is delivered to the caller.
#[tokio::test]
async fn wrong_responder_cannot_complete_forwarded_p2p_request() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut caller = connect_pipe(
        &hub,
        ConnectOpts::reliable("caller", "caller-sess", TransportKind::Lan),
    )
    .await;
    let mut target = connect_pipe(
        &hub,
        ConnectOpts::reliable("target", "target-sess", TransportKind::Adb),
    )
    .await;
    let mut intruder = connect_pipe(
        &hub,
        ConnectOpts::reliable("intruder", "intruder-sess", TransportKind::Lan),
    )
    .await;

    let ask = Frame::with_json_header(
        FrameType::Req,
        &route_header("caller", "target", "secret"),
        Bytes::from_static(b"hello"),
    )
    .unwrap()
    .with_req_id(42)
    .with_seq(1);
    write_frame(&mut caller.stream, &ask).await.unwrap();

    let forwarded = next_business(&mut target)
        .await
        .expect("target receives forwarded REQ");
    assert_eq!(forwarded.frame_type, FrameType::Req);

    // Intruder attempts to hijack using the hub-allocated req_id (with honest and spoofed src).
    for (seq, src_hdr, body) in [
        (1u64, "intruder", b"hijack-1".as_slice()),
        (2u64, "target", b"hijack-spoof".as_slice()),
    ] {
        let bad = Frame::with_json_header(
            FrameType::Resp,
            &route_header(src_hdr, "caller", "secret"),
            Bytes::copy_from_slice(body),
        )
        .unwrap()
        .with_req_id(forwarded.req_id)
        .with_seq(seq);
        write_frame(&mut intruder.stream, &bad).await.unwrap();
    }

    let premature = next_business_timeout(&mut caller, Duration::from_millis(80)).await;
    assert!(
        premature.is_none(),
        "intruder RESP must not be forwarded to caller: {premature:?}"
    );

    // Real target replies -> caller receives the authentic response with original req_id=42.
    let good = Frame::with_json_header(
        FrameType::Resp,
        &route_header("target", "caller", "secret"),
        Bytes::from_static(b"authentic"),
    )
    .unwrap()
    .with_req_id(forwarded.req_id)
    .with_seq(1);
    write_frame(&mut target.stream, &good).await.unwrap();

    let delivered = next_business(&mut caller)
        .await
        .expect("caller receives authentic RESP");
    assert_eq!(delivered.frame_type, FrameType::Resp);
    assert_eq!(delivered.req_id, 42);
    assert_eq!(delivered.payload, Bytes::from_static(b"authentic"));
    hub.shutdown();
}

/// Round 3 A1: Late PC responses (`on_request` Ok/Err, external `reply_to_request`, and P2P
/// forwarded `RESP`) MUST remain bound to the originating peer session/epoch:
/// 1) Across `resumed=false` session replacement (`Lan("old") -> Lan("new")`,
///    `Adb("old") -> Adb("new")`, and legacy epoch replacement), late replies are dropped cleanly.
/// 2) `ConnektHub::reply_to_request` rejects stale-session replies with `PeerOffline`.
/// 3) Across same-session failover (`Adb("same") -> Lan("same")`, `resumed=true`), late replies
///    ARE delivered cleanly to the resumed session.
#[tokio::test]
async fn late_handler_and_reply_to_request_responses_stay_isolated_in_original_session() {
    use connekt_core::error::ErrorCode;
    use std::sync::Arc;
    use tokio::sync::Notify;

    let hub = ConnektHub::builder().start().await.unwrap();

    // 1. Reliable LAN -> LAN session replacement (`resumed=false`): late Ok response must be dropped.
    let start_ok = Arc::new(Notify::new());
    let finish_ok = Arc::new(Notify::new());
    let (s_ok, f_ok) = (start_ok.clone(), finish_ok.clone());
    hub.on_request("work_ok", move |_| {
        let s = s_ok.clone();
        let f = f_ok.clone();
        async move {
            s.notify_one();
            f.notified().await;
            Ok(Bytes::from_static(b"old-ok-result"))
        }
    })
    .await;

    let mut old_lan =
        connect_pipe(&hub, ConnectOpts::reliable("p-lan", "old", TransportKind::Lan)).await;
    let req_ok = Frame::with_json_header(
        FrameType::Req,
        &route_header("p-lan", PEER_PC, "work_ok"),
        Bytes::new(),
    )
    .unwrap()
    .with_req_id(1)
    .with_seq(1);
    write_frame(&mut old_lan.stream, &req_ok).await.unwrap();
    tokio::time::timeout(Duration::from_millis(500), start_ok.notified())
        .await
        .unwrap();

    old_lan.disconnect.cancel();
    wait_suspended(&hub, "p-lan").await;
    let mut new_lan =
        connect_pipe(&hub, ConnectOpts::reliable("p-lan", "new", TransportKind::Lan)).await;
    assert!(!new_lan.ack.resumed);
    hub.send_to("p-lan", "probe", "ready").await.unwrap();
    assert_eq!(
        next_business(&mut new_lan).await.unwrap().payload,
        Bytes::from_static(b"ready")
    );

    finish_ok.notify_one();
    let leaked_ok = next_business_timeout(&mut new_lan, Duration::from_millis(160)).await;
    assert!(
        leaked_ok.is_none(),
        "late Ok RESP from old session must not leak into new session: {leaked_ok:?}"
    );

    // 2. Reliable USB -> USB app restart (`resumed=false`): late Err response must also be dropped.
    let start_err = Arc::new(Notify::new());
    let finish_err = Arc::new(Notify::new());
    let (s_err, f_err) = (start_err.clone(), finish_err.clone());
    hub.on_request("work_err", move |_| {
        let s = s_err.clone();
        let f = f_err.clone();
        async move {
            s.notify_one();
            f.notified().await;
            Err((ErrorCode::HandlerError, "old-session-error".into()))
        }
    })
    .await;

    let mut old_usb = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-usb", "usb-old", TransportKind::Adb),
    )
    .await;
    let req_err = Frame::with_json_header(
        FrameType::Req,
        &route_header("p-usb", PEER_PC, "work_err"),
        Bytes::new(),
    )
    .unwrap()
    .with_req_id(7)
    .with_seq(1);
    write_frame(&mut old_usb.stream, &req_err).await.unwrap();
    tokio::time::timeout(Duration::from_millis(500), start_err.notified())
        .await
        .unwrap();

    old_usb.disconnect.cancel();
    wait_suspended(&hub, "p-usb").await;
    let mut new_usb = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-usb", "usb-new", TransportKind::Adb),
    )
    .await;
    assert!(!new_usb.ack.resumed);

    finish_err.notify_one();
    let leaked_err = next_business_timeout(&mut new_usb, Duration::from_millis(160)).await;
    assert!(
        leaked_err.is_none(),
        "late Err RESP from old USB session must not leak into restarted USB session: {leaked_err:?}"
    );

    // 3. External Control API `reply_to_request` path: old peer request cannot be answered into a
    //    newly connected session with the same peer_id.
    let ext_seen = Arc::new(Notify::new());
    let ext_seen_cb = ext_seen.clone();
    let ext_release = Arc::new(Notify::new());
    let ext_release_cb = ext_release.clone();
    hub.set_fallback_request_handler(move |_req| {
        let seen = ext_seen_cb.clone();
        let rel = ext_release_cb.clone();
        async move {
            seen.notify_one();
            rel.notified().await;
            Err((ErrorCode::Timeout, "fallback released".into()))
        }
    })
    .await;

    let mut ctrl_old = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-ctrl", "ctrl-old", TransportKind::Lan),
    )
    .await;
    let ext_req = Frame::with_json_header(
        FrameType::Req,
        &route_header("p-ctrl", PEER_PC, "ext_rpc"),
        Bytes::from_static(b"ask"),
    )
    .unwrap()
    .with_req_id(19)
    .with_seq(1);
    write_frame(&mut ctrl_old.stream, &ext_req).await.unwrap();
    tokio::time::timeout(Duration::from_millis(500), ext_seen.notified())
        .await
        .unwrap();

    ctrl_old.disconnect.cancel();
    wait_suspended(&hub, "p-ctrl").await;
    let mut ctrl_new = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-ctrl", "ctrl-new", TransportKind::Lan),
    )
    .await;
    assert!(!ctrl_new.ack.resumed);

    let stale_reply = hub
        .reply_to_request("p-ctrl", 19, "ext_rpc", Ok(Bytes::from_static(b"stale")))
        .await;
    assert!(
        matches!(stale_reply, Err(ConnektError::PeerOffline(_))),
        "reply_to_request for superseded session must return PeerOffline, got {stale_reply:?}"
    );
    assert!(
        next_business_timeout(&mut ctrl_new, Duration::from_millis(120))
            .await
            .is_none(),
        "superseded reply_to_request must not deliver to new session"
    );
    ext_release.notify_one();

    // 4. Positive same-session failover (`resumed=true`): late handler reply MUST still arrive!
    let start_same = Arc::new(Notify::new());
    let finish_same = Arc::new(Notify::new());
    let (s_same, f_same) = (start_same.clone(), finish_same.clone());
    hub.on_request("work_same", move |_| {
        let s = s_same.clone();
        let f = f_same.clone();
        async move {
            s.notify_one();
            f.notified().await;
            Ok(Bytes::from_static(b"same-session-ok"))
        }
    })
    .await;

    let mut same_usb = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-same", "sess-same", TransportKind::Adb),
    )
    .await;
    let same_req = Frame::with_json_header(
        FrameType::Req,
        &route_header("p-same", PEER_PC, "work_same"),
        Bytes::new(),
    )
    .unwrap()
    .with_req_id(33)
    .with_seq(1);
    write_frame(&mut same_usb.stream, &same_req).await.unwrap();
    tokio::time::timeout(Duration::from_millis(500), start_same.notified())
        .await
        .unwrap();

    same_usb.disconnect.cancel();
    wait_suspended(&hub, "p-same").await;
    let mut same_lan = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-same", "sess-same", TransportKind::Lan),
    )
    .await;
    assert!(same_lan.ack.resumed);

    finish_same.notify_one();
    let delivered_same = next_business(&mut same_lan)
        .await
        .expect("late reply MUST deliver after same-session failover");
    assert_eq!(delivered_same.frame_type, FrameType::Resp);
    assert_eq!(delivered_same.req_id, 33);
    assert_eq!(
        delivered_same.payload,
        Bytes::from_static(b"same-session-ok")
    );

    // 5. Legacy epoch replacement: late response from old legacy connection must be dropped.
    let start_leg = Arc::new(Notify::new());
    let finish_leg = Arc::new(Notify::new());
    let (s_leg, f_leg) = (start_leg.clone(), finish_leg.clone());
    hub.on_request("work_leg", move |_| {
        let s = s_leg.clone();
        let f = f_leg.clone();
        async move {
            s.notify_one();
            f.notified().await;
            Ok(Bytes::from_static(b"old-legacy-reply"))
        }
    })
    .await;

    let mut leg_old = connect_pipe(&hub, ConnectOpts::legacy("p-leg", TransportKind::Lan)).await;
    let leg_req = Frame::with_json_header(
        FrameType::Req,
        &route_header("p-leg", PEER_PC, "work_leg"),
        Bytes::new(),
    )
    .unwrap()
    .with_req_id(5);
    write_frame(&mut leg_old.stream, &leg_req).await.unwrap();
    tokio::time::timeout(Duration::from_millis(500), start_leg.notified())
        .await
        .unwrap();

    let mut leg_new = connect_pipe(&hub, ConnectOpts::legacy("p-leg", TransportKind::Lan)).await;
    finish_leg.notify_one();
    let leaked_leg = next_business_timeout(&mut leg_new, Duration::from_millis(160)).await;
    assert!(
        leaked_leg.is_none(),
        "late legacy RESP must not leak into replacement legacy connection: {leaked_leg:?}"
    );

    // 6. P2P forwarded REQ isolation: caller replaced by a new session must not receive stale RESP.
    let mut caller_old = connect_pipe(
        &hub,
        ConnectOpts::reliable("p2p-caller", "c-old", TransportKind::Lan),
    )
    .await;
    let mut target = connect_pipe(
        &hub,
        ConnectOpts::reliable("p2p-target", "t-1", TransportKind::Lan),
    )
    .await;
    let p2p_req = Frame::with_json_header(
        FrameType::Req,
        &route_header("p2p-caller", "p2p-target", "p2p_ch"),
        Bytes::from_static(b"ask"),
    )
    .unwrap()
    .with_req_id(55)
    .with_seq(1);
    write_frame(&mut caller_old.stream, &p2p_req).await.unwrap();
    let fwd = next_business(&mut target)
        .await
        .expect("target receives forwarded REQ");

    caller_old.disconnect.cancel();
    wait_suspended(&hub, "p2p-caller").await;
    let mut caller_new = connect_pipe(
        &hub,
        ConnectOpts::reliable("p2p-caller", "c-new", TransportKind::Lan),
    )
    .await;
    assert!(!caller_new.ack.resumed);

    let target_resp = Frame::with_json_header(
        FrameType::Resp,
        &route_header("p2p-target", "p2p-caller", "p2p_ch"),
        Bytes::from_static(b"late-p2p-reply"),
    )
    .unwrap()
    .with_req_id(fwd.req_id)
    .with_seq(1);
    write_frame(&mut target.stream, &target_resp).await.unwrap();

    let leaked_p2p = next_business_timeout(&mut caller_new, Duration::from_millis(160)).await;
    assert!(
        leaked_p2p.is_none(),
        "late P2P RESP must not leak into caller's replacement session: {leaked_p2p:?}"
    );

    hub.shutdown();
}

/// Round 3 A1 regression (#93): A P2P `RESP` queued inside `forward_backlogs[peer_id]` while a
/// legacy peer's outbound lane is congested MUST NOT leak into a same-transport replacement legacy
/// connection (epoch 1 -> epoch 2) when the backlog worker drains.
#[tokio::test]
async fn queued_p2p_reply_in_forward_backlog_never_leaks_across_legacy_epoch_replacement() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            outbound_queue_capacity: 1,
            slow_consumer_timeout: Duration::from_secs(5),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    // Connect both peers unblocked first so initial PEER_LIST snapshots drain cleanly, then pause
    // epoch-1 caller writes so forwarded frames deterministically fill its 1-slot high lane and
    // queue inside `forward_backlogs["leg-caller"]`.
    let mut caller_v1 =
        connect_pipe(&hub, ConnectOpts::legacy("leg-caller", TransportKind::Lan)).await;
    let mut target = connect_pipe(
        &hub,
        ConnectOpts::reliable("leg-target", "t-sess", TransportKind::Lan),
    )
    .await;

    // 1. Caller (epoch 1) sends a P2P REQ to target.
    let ask = Frame::with_json_header(
        FrameType::Req,
        &route_header("leg-caller", "leg-target", "rpc"),
        Bytes::from_static(b"q1"),
    )
    .unwrap()
    .with_req_id(77);
    write_frame(&mut caller_v1.stream, &ask).await.unwrap();
    let fwd = next_business(&mut target)
        .await
        .expect("target receives forwarded REQ");

    // 2. Pause epoch-1 writes and send 3 non-blocking forwarded DATA frames from target:
    //    f1 enters the blocked writer, f2 fills the 1-slot high queue, and f3 sits at the head of
    //    `forward_backlogs["leg-caller"]` with the lane worker running.
    caller_v1.pause_writes();
    for (seq, body) in [(1u64, "f1"), (2u64, "f2"), (3u64, "f3-backlog-head")] {
        let filler = Frame::with_json_header(
            FrameType::Data,
            &route_header("leg-target", "leg-caller", "fill"),
            Bytes::from_static(body.as_bytes()),
        )
        .unwrap()
        .with_seq(seq);
        write_frame(&mut target.stream, &filler).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(30)).await;

    // 3. Target sends RESP for epoch 1's REQ -> queues behind f3 in `forward_backlogs["leg-caller"]`.
    let resp = Frame::with_json_header(
        FrameType::Resp,
        &route_header("leg-target", "leg-caller", "rpc"),
        Bytes::from_static(b"stale-epoch1-resp"),
    )
    .unwrap()
    .with_req_id(fwd.req_id)
    .with_seq(4);
    write_frame(&mut target.stream, &resp).await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;

    // 4. Same-transport replacement legacy caller (epoch 2) connects before epoch 1 drains!
    let mut caller_v2 =
        connect_pipe(&hub, ConnectOpts::legacy("leg-caller", TransportKind::Lan)).await;
    caller_v1.resume_writes();

    // Send a probe to epoch 2 to prove epoch 2 is live and ordered; stale RESP must NEVER appear!
    hub.send_to("leg-caller", "probe", "epoch2-ok").await.unwrap();
    let mut saw_probe = false;
    for _ in 0..4 {
        let Some(f) = next_business_timeout(&mut caller_v2, Duration::from_millis(180)).await else {
            break;
        };
        assert_ne!(
            f.frame_type,
            FrameType::Resp,
            "queued epoch-1 P2P RESP leaked into epoch-2 legacy connection: {f:?}"
        );
        if f.payload == Bytes::from_static(b"epoch2-ok") {
            saw_probe = true;
        }
    }
    assert!(saw_probe, "epoch-2 replacement connection must stay healthy");
    hub.shutdown();
}

#[tokio::test]
async fn explicit_reply_and_async_handler_share_one_response() {
    use std::sync::Arc;
    use tokio::sync::Notify;

    let hub = ConnektHub::builder().start().await.unwrap();
    let mut peer = connect_pipe(&hub, ConnectOpts::legacy("p", TransportKind::Lan)).await;
    let started = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let (ready, release) = (started.clone(), finish.clone());
    hub.on_request("work", move |_| {
        let (ready, release) = (ready.clone(), release.clone());
        async move {
            ready.notify_one();
            release.notified().await;
            Ok(Bytes::from_static(b"late handler reply"))
        }
    })
    .await;
    let request = Frame::with_json_header(
        FrameType::Req,
        &route_header("p", PEER_PC, "work"),
        Bytes::new(),
    )
    .unwrap()
    .with_req_id(55);
    write_frame(&mut peer.stream, &request).await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), started.notified())
        .await
        .unwrap();
    hub.reply_to_request("p", 55, "work", Ok(Bytes::from_static(b"first")))
        .await
        .unwrap();
    assert_eq!(next_business(&mut peer).await.unwrap().payload, "first");
    finish.notify_one();
    assert!(next_business_timeout(&mut peer, Duration::from_millis(100))
        .await
        .is_none());
    hub.shutdown();
}
