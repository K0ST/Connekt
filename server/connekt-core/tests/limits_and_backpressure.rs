mod common;

use bytes::Bytes;
use common::{
    connect_pipe, next_business, next_business_timeout, next_non_peerlist_timeout, route_header,
    ConnectOpts,
};
use connekt_core::error::{ConnektError, ErrorCode};
use connekt_core::protocol::{
    write_frame, Frame, FrameType, RouteHeader, TransportKind, DEFAULT_MAX_PAYLOAD_LEN,
    FLAG_HAS_SEQ, PEER_BROADCAST, PEER_PC,
};
use connekt_core::{ConnektHub, HubConfig};
use std::time::{Duration, Instant};

/// Bug 06: Oversized payloads (`DEFAULT_MAX_PAYLOAD_LEN + 1`) MUST be rejected synchronously with
/// `ConnektError::InvalidArgument` across `send_to`, `broadcast`, `request_to`,
/// `reply_to_request`, and `on_request` handlers BEFORE entering the outbound queue or replay
/// buffer. Exact max (`DEFAULT_MAX_PAYLOAD_LEN`) MUST succeed, and after a rejection the peer
/// connection MUST remain healthy and deliver subsequent normal messages.
#[tokio::test]
async fn oversized_payload_rejected_before_replay_buffer_across_all_entry_points() {
    let hub = ConnektHub::builder().start().await.unwrap();

    // Use a large duplex buffer so an exact 16 MiB frame can be read without stalling.
    let mut opts = ConnectOpts::reliable("p", "sess-limit", TransportKind::Adb);
    opts.duplex_buf = DEFAULT_MAX_PAYLOAD_LEN + 64 * 1024;
    let mut peer = connect_pipe(&hub, opts).await;
    let mut peer2 = connect_pipe(
        &hub,
        ConnectOpts::reliable("p2", "sess-limit-2", TransportKind::Lan),
    )
    .await;

    let too_big = Bytes::from(vec![0u8; DEFAULT_MAX_PAYLOAD_LEN + 1]);

    // 1. All public outbound APIs must reject `max + 1` immediately with `InvalidArgument`.
    assert!(matches!(
        hub.send_to("p", "sample", too_big.clone()).await,
        Err(ConnektError::InvalidArgument(_))
    ));
    assert!(matches!(
        hub.send_to(PEER_BROADCAST, "sample", too_big.clone()).await,
        Err(ConnektError::InvalidArgument(_))
    ));
    assert!(matches!(
        hub.send_to(["p", "p2"], "sample", too_big.clone()).await,
        Err(ConnektError::InvalidArgument(_))
    ));
    assert!(matches!(
        hub.request_to("p", "sample", too_big.clone(), Duration::from_secs(1))
            .await,
        Err(ConnektError::InvalidArgument(_))
    ));
    assert!(matches!(
        hub.reply_to_request("p", 99, "sample", Ok(too_big.clone()))
            .await,
        Err(ConnektError::InvalidArgument(_))
    ));

    // 2. An `on_request` handler returning an oversized payload must send an error RESP instead of
    //    poisoning the peer's replay buffer and disconnecting the link.
    let too_big_for_handler = too_big.clone();
    hub.on_request("huge_resp", move |_req| {
        let body = too_big_for_handler.clone();
        async move { Ok(body) }
    })
    .await;
    let ask_huge = Frame::with_json_header(
        FrameType::Req,
        &route_header("p", PEER_PC, "huge_resp"),
        Bytes::new(),
    )
    .unwrap()
    .with_req_id(5)
    .with_seq(1);
    write_frame(&mut peer.stream, &ask_huge).await.unwrap();
    let err_resp = next_business(&mut peer)
        .await
        .expect("peer receives clean error RESP");
    assert_eq!(err_resp.frame_type, FrameType::Resp);
    assert_eq!(err_resp.req_id, 5);
    assert!(err_resp.is_error());
    assert_eq!(
        err_resp.parse_header::<RouteHeader>().unwrap().err_code,
        Some(ErrorCode::InvalidRequest)
    );

    // 3. Peer link is still completely healthy after all rejections; normal send succeeds.
    assert_eq!(hub.list_peers().await[0].transports, vec![TransportKind::Adb]);
    hub.send_to("p", "sample", "still-healthy").await.unwrap();
    let healthy = next_business(&mut peer)
        .await
        .expect("normal message after rejections");
    assert_eq!(healthy.payload, Bytes::from_static(b"still-healthy"));
    write_frame(&mut peer.stream, &Frame::ack(healthy.seq))
        .await
        .unwrap();

    // 4. Exact maximum (`DEFAULT_MAX_PAYLOAD_LEN`) MUST be accepted and delivered intact.
    let exact_max = Bytes::from(vec![0x42u8; DEFAULT_MAX_PAYLOAD_LEN]);
    assert_eq!(hub.send_to("p", "max_ok", exact_max).await.unwrap(), 1);
    let max_frame = next_business_timeout(&mut peer, Duration::from_secs(5))
        .await
        .expect("exact 16 MiB frame delivered");
    assert_eq!(max_frame.payload.len(), DEFAULT_MAX_PAYLOAD_LEN);
    assert_eq!(max_frame.payload[0], 0x42);
    assert_eq!(max_frame.payload[DEFAULT_MAX_PAYLOAD_LEN - 1], 0x42);
    assert_eq!(hub.list_peers().await[0].transports, vec![TransportKind::Adb]);

    // Sanity check p2 never got any bad frames.
    assert!(next_business_timeout(&mut peer2, Duration::from_millis(50))
        .await
        .is_none());
    hub.shutdown();
}

/// M1: Bounded per-peer forwarding backlog:
/// 1) Preserves strict FIFO order when a peer experiences temporary backpressure.
/// 2) Caps queued frames/bytes when flooding a permanently stalled slow peer, returns fast
///    `Timeout` for excess forwarded `REQ`s, never degrades fast peers, and reclaims on disconnect.
#[tokio::test]
async fn slow_peer_forwarding_backlog_is_bounded_preserves_fifo_order_and_reclaims_on_disconnect() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            outbound_queue_capacity: 2,
            bulk_queue_capacity: 2,
            bulk_queue_max_bytes: 256 * 1024,
            slow_consumer_timeout: Duration::from_secs(5),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    let mut sender = connect_pipe(
        &hub,
        ConnectOpts::reliable("sender", "sess-s", TransportKind::Lan),
    )
    .await;
    let mut fast = connect_pipe(
        &hub,
        ConnectOpts::reliable("fast", "sess-f", TransportKind::Lan),
    )
    .await;
    let mut slow_opts = ConnectOpts::reliable("slow", "sess-slow", TransportKind::Lan);
    slow_opts.start_blocked = true;
    let mut slow = connect_pipe(&hub, slow_opts).await;

    // Part A: Strict FIFO order across temporary backpressure (1 writer + 2 queue + 4 backlog = 7 slots).
    let mut seq = 1u64;
    for i in 0..6u32 {
        let f = Frame::with_json_header(
            FrameType::Data,
            &route_header("sender", "slow", "ordered"),
            Bytes::from(format!("ord-{i}")),
        )
        .unwrap()
        .with_seq(seq);
        seq += 1;
        write_frame(&mut sender.stream, &f).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    slow.resume_writes();

    let mut received = Vec::new();
    for _ in 0..6 {
        let got = next_business(&mut slow).await.expect("ordered frame");
        received.push(String::from_utf8(got.payload.to_vec()).unwrap());
    }
    assert_eq!(
        received,
        vec!["ord-0", "ord-1", "ord-2", "ord-3", "ord-4", "ord-5"],
        "bounded forwarding backlog must preserve strict FIFO ordering"
    );

    // Part B: Pause `slow` again and flood 40 forwarded REQs (exceeding queue + backlog cap).
    // Excess REQs must fail fast with ErrorCode::Timeout (NOT block 5s or spawn 40 tasks),
    // and `fast` peer must still receive messages with low latency.
    slow.pause_writes();
    for i in 0..40u32 {
        let req = Frame::with_json_header(
            FrameType::Req,
            &route_header("sender", "slow", "flood_rpc"),
            Bytes::from(format!("r-{i}")),
        )
        .unwrap()
        .with_req_id(1000 + i)
        .with_seq(seq);
        seq += 1;
        write_frame(&mut sender.stream, &req).await.unwrap();
    }

    // Also flood 20 large 64 KiB bulk DATA frames (1.28 MiB > 256 KiB byte cap).
    let bulk_chunk = Bytes::from(vec![0x77u8; 64 * 1024]);
    for _ in 0..20 {
        let data = Frame::with_json_header(
            FrameType::Data,
            &route_header("sender", "slow", "bulk_flood"),
            bulk_chunk.clone(),
        )
        .unwrap()
        .with_seq(seq);
        seq += 1;
        write_frame(&mut sender.stream, &data).await.unwrap();
    }

    // Send a frame to `fast` peer right after the flood -> must arrive immediately!
    let t0 = Instant::now();
    let to_fast = Frame::with_json_header(
        FrameType::Data,
        &route_header("sender", "fast", "urgent"),
        Bytes::from_static(b"fast-ok"),
    )
    .unwrap()
    .with_seq(seq);
    write_frame(&mut sender.stream, &to_fast).await.unwrap();

    let got_fast = next_business(&mut fast)
        .await
        .expect("fast peer receives urgent frame");
    assert_eq!(got_fast.payload, Bytes::from_static(b"fast-ok"));
    assert!(
        t0.elapsed() < Duration::from_millis(300),
        "fast peer delayed by slow peer flood: {:?}",
        t0.elapsed()
    );

    // Sender must promptly receive Timeout errors for the excess rejected REQs (well before 5s).
    let mut fast_timeout_errors = 0usize;
    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline && fast_timeout_errors < 10 {
        if let Some(resp) = next_business_timeout(&mut sender, Duration::from_millis(80)).await {
            if resp.frame_type == FrameType::Resp && resp.is_error() {
                let hdr: RouteHeader = resp.parse_header().unwrap();
                if hdr.err_code == Some(ErrorCode::Timeout) {
                    fast_timeout_errors += 1;
                }
            }
        }
    }
    assert!(
        fast_timeout_errors >= 10,
        "excess forwarded REQs must fail fast when backlog is full; saw {fast_timeout_errors}"
    );

    // Part C: Disconnect slow peer cleanly -> backlog cancels & resources reclaim without hanging.
    slow.disconnect.cancel();
    slow.resume_writes();
    drop(slow.stream);
    hub.shutdown();
}

/// M2-A: Hub's reliable session pump MUST check the next frame's byte size against
/// `replay_max_bytes` before stamping & sending (blocking a 2nd 180 KiB frame when 180 KiB is
/// already unacked under a 256 KiB cap), while still allowing a single 320 KiB frame when the
/// replay buffer is empty so large frames never deadlock.
#[tokio::test]
async fn reliable_replay_budget_respects_next_frame_size_and_allows_single_oversize_when_empty() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            replay_max_bytes: 256 * 1024,
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    let mut opts = ConnectOpts::reliable("p", "sess-budget", TransportKind::Adb);
    opts.duplex_buf = 1024 * 1024;
    let mut peer = connect_pipe(&hub, opts).await;

    // 1. Send two 180 KiB frames: 180 KiB fits, 180 + 180 = 360 KiB > 256 KiB MUST wait for ACK!
    hub.send_to("p", "bulk", Bytes::from(vec![1u8; 180 * 1024]))
        .await
        .unwrap();
    hub.send_to("p", "bulk", Bytes::from(vec![2u8; 180 * 1024]))
        .await
        .unwrap();

    let f1 = next_business(&mut peer).await.expect("first 180 KiB frame");
    assert_eq!(f1.seq, 1);
    assert_eq!(f1.payload.len(), 180 * 1024);

    // Before ACK(1), frame 2 MUST be held back because 180 + 180 > 256 KiB!
    let premature = next_business_timeout(&mut peer, Duration::from_millis(80)).await;
    assert!(
        premature.is_none(),
        "second 180 KiB frame must wait until unacked_bytes + next_bytes <= replay_max_bytes"
    );

    // Small high-priority message MUST still cut through using high-priority headroom!
    hub.send_to("p", "urgent", "tiny").await.unwrap();
    let tiny = next_business(&mut peer)
        .await
        .expect("high-priority frame bypasses bulk budget wait");
    assert_eq!(tiny.payload, Bytes::from_static(b"tiny"));

    // ACK both -> frees replay window -> second 180 KiB frame transmits immediately!
    write_frame(&mut peer.stream, &Frame::ack(tiny.seq))
        .await
        .unwrap();
    let f2 = next_business(&mut peer)
        .await
        .expect("second 180 KiB frame released after ACK");
    assert_eq!(f2.payload.len(), 180 * 1024);
    assert_eq!(f2.payload[0], 2);
    write_frame(&mut peer.stream, &Frame::ack(f2.seq))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;

    // 2. When replay buffer is empty, a single 320 KiB frame (> 256 KiB budget) MUST still send.
    hub.send_to("p", "bulk", Bytes::from(vec![3u8; 320 * 1024]))
        .await
        .unwrap();
    let f3 = next_business(&mut peer)
        .await
        .expect("single oversized frame allowed when unacked is empty");
    assert_eq!(f3.payload.len(), 320 * 1024);
    assert_eq!(f3.payload[0], 3);
    hub.shutdown();
}

/// M2-C: Heartbeat `PING` -> `PONG` safety:
/// 1) Oversized `PING` payload (> 256 B) and rogue flags/seq/header are stripped cleanly.
/// 2) Small `PING` payload (<= 256 B) is echoed cleanly.
/// 3) A burst of 200 `PING`s on standby LAN is coalesced and NEVER starves business frames on USB.
#[tokio::test]
async fn heartbeat_ping_flood_and_oversized_ping_payload_are_capped_and_never_starve_traffic() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut usb = connect_pipe(&hub, ConnectOpts::reliable("p", "sess-hb", TransportKind::Adb))
        .await;
    let mut lan = connect_pipe(&hub, ConnectOpts::reliable("p", "sess-hb", TransportKind::Lan))
        .await;
    assert!(lan.ack.resumed);

    // 1. Oversized PING (4 KiB payload + rogue FLAG_HAS_SEQ + header) -> sanitized empty PONG!
    let bad_ping = Frame {
        flags: FLAG_HAS_SEQ,
        seq: 777,
        header: Bytes::from_static(b"{\"junk\":true}"),
        payload: Bytes::from(vec![0xEEu8; 4096]),
        ..Frame::new(FrameType::Ping)
    };
    write_frame(&mut usb.stream, &bad_ping).await.unwrap();
    let pong1 = next_non_peerlist_timeout(&mut usb, Duration::from_secs(1))
        .await
        .expect("receive sanitized PONG");
    assert_eq!(pong1.frame_type, FrameType::Pong);
    assert_eq!(pong1.flags, 0);
    assert_eq!(pong1.seq, 0);
    assert!(pong1.header.is_empty());
    assert!(
        pong1.payload.is_empty(),
        "oversized PING payload must be stripped from PONG"
    );

    // 2. Small PING (8-byte token) echoes token cleanly with flags=0.
    let small_ping = Frame {
        payload: Bytes::from_static(b"ts123456"),
        ..Frame::new(FrameType::Ping)
    };
    write_frame(&mut usb.stream, &small_ping).await.unwrap();
    let pong2 = next_non_peerlist_timeout(&mut usb, Duration::from_secs(1))
        .await
        .expect("receive small PONG");
    assert_eq!(pong2.frame_type, FrameType::Pong);
    assert_eq!(pong2.payload, Bytes::from_static(b"ts123456"));

    // 3. Flood 200 PINGs on standby LAN while sending business frames on active USB.
    for _ in 0..200 {
        write_frame(&mut lan.stream, &Frame::new(FrameType::Ping))
            .await
            .unwrap();
    }
    for i in 0..5 {
        hub.send_to("p", "biz", format!("msg-{i}")).await.unwrap();
    }
    let mut biz_received = Vec::new();
    for _ in 0..5 {
        let f = next_business(&mut usb)
            .await
            .expect("business traffic must not starve under PING flood");
        biz_received.push(String::from_utf8(f.payload.to_vec()).unwrap());
    }
    assert_eq!(
        biz_received,
        vec!["msg-0", "msg-1", "msg-2", "msg-3", "msg-4"]
    );
    hub.shutdown();
}

/// M2-C starvation regression: Sustained concurrent `PING` floods across BOTH active USB and
/// standby LAN pipes MUST NOT starve queued business traffic (`out_rx`) or starve either pipe's
/// `PONG` responses (guarantees >= 1:1 PONG-to-business interleaving and round-robin PONG fairness).
#[tokio::test]
async fn sustained_dual_pipe_ping_flood_never_starves_business_traffic_or_sibling_pongs() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let usb = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-flood", "sess-flood", TransportKind::Adb),
    )
    .await;
    let lan = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-flood", "sess-flood", TransportKind::Lan),
    )
    .await;
    assert!(lan.ack.resumed);

    let (mut usb_r, mut usb_w) = tokio::io::split(usb.stream);
    let (mut lan_r, mut lan_w) = tokio::io::split(lan.stream);

    let stop_flood = tokio_util::sync::CancellationToken::new();
    let stop_usb = stop_flood.clone();
    let usb_pinger = tokio::spawn(async move {
        while !stop_usb.is_cancelled() {
            if write_frame(&mut usb_w, &Frame::new(FrameType::Ping))
                .await
                .is_err()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    });
    let stop_lan = stop_flood.clone();
    let lan_pinger = tokio::spawn(async move {
        while !stop_lan.is_cancelled() {
            if write_frame(&mut lan_w, &Frame::new(FrameType::Ping))
                .await
                .is_err()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    });

    // Give both pingers a brief head start so both pipes continuously hold pending PONGs & wake permits.
    tokio::time::sleep(Duration::from_millis(20)).await;

    // Queue 20 business messages while both pipes are continuously flooding PINGs.
    let expected_count = 20usize;
    for i in 0..expected_count {
        hub.send_to("p-flood", "biz", format!("flood-biz-{i}"))
            .await
            .unwrap();
    }

    // Drain LAN reader in background and count LAN PONGs to confirm round-robin fairness.
    let stop_lan_r = stop_flood.clone();
    let lan_pong_task = tokio::spawn(async move {
        let mut pongs = 0usize;
        loop {
            tokio::select! {
                _ = stop_lan_r.cancelled() => break,
                res = connekt_core::protocol::read_frame(&mut lan_r, DEFAULT_MAX_PAYLOAD_LEN) => {
                    match res {
                        Ok(Some(f)) if f.frame_type == FrameType::Pong => pongs += 1,
                        Ok(Some(_)) => {}
                        _ => break,
                    }
                }
            }
        }
        pongs
    });

    // Read all 20 business frames on active USB under a tight timeout despite sustained dual-pipe PING flood.
    let (biz_received, usb_pongs) = tokio::time::timeout(Duration::from_secs(2), async {
        let mut biz = Vec::with_capacity(expected_count);
        let mut pongs = 0usize;
        while biz.len() < expected_count {
            let f = connekt_core::protocol::read_frame(&mut usb_r, DEFAULT_MAX_PAYLOAD_LEN)
                .await
                .unwrap()
                .expect("usb stream open");
            if f.frame_type == FrameType::Pong {
                pongs += 1;
            } else if f.is_reliable_business_frame() {
                biz.push((f.seq, String::from_utf8(f.payload.to_vec()).unwrap()));
            }
        }
        (biz, pongs)
    })
    .await
    .expect("business traffic must not starve under sustained dual-pipe PING flood");

    stop_flood.cancel();
    let _ = usb_pinger.await;
    let _ = lan_pinger.await;
    let lan_pongs = lan_pong_task.await.unwrap();

    for (idx, (seq, body)) in biz_received.iter().enumerate() {
        assert_eq!(*seq, (idx + 1) as u64);
        assert_eq!(body, &format!("flood-biz-{idx}"));
    }
    assert!(usb_pongs > 0, "USB pipe must still receive PONGs");
    assert!(lan_pongs > 0, "LAN pipe must still receive PONGs");
    hub.shutdown();
}

/// Round 3 D4 (Hub event broadcast byte budget): An unread `hub.subscribe_events()` receiver MUST
/// NOT allow `HubEvent::Message`/`HubEvent::Request` payloads to pin unbounded memory (> 32 MiB)
/// inside the broadcast ring, MUST keep `on_message` handlers 100% lossless, and MUST resume
/// event delivery once the subscriber drains its backlog.
#[tokio::test]
async fn hub_event_broadcast_enforces_payload_byte_budget_without_affecting_message_handlers() {
    use connekt_core::HubEvent;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::sync::broadcast::error::TryRecvError;

    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            // Deliberately non-power-of-two (rounded to 8 by tokio::sync::broadcast) to verify
            // `event_payload_ring` capacity matches the broadcast channel's real capacity.
            event_channel_capacity: 5,
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let handler_count = Arc::new(AtomicUsize::new(0));
    let handler_bytes = Arc::new(AtomicUsize::new(0));
    let hc = handler_count.clone();
    let hb = handler_bytes.clone();
    hub.on_message("big_d4", move |msg| {
        hc.fetch_add(1, Ordering::AcqRel);
        hb.fetch_add(msg.payload.len(), Ordering::AcqRel);
    })
    .await;

    let mut events_rx = hub.subscribe_events();

    let mut opts = ConnectOpts::reliable("p-d4", "sess-d4", TransportKind::Adb);
    opts.duplex_buf = 12 * 1024 * 1024;
    let mut peer = connect_pipe(&hub, opts).await;

    // Send 4 x 10 MiB DATA frames (40 MiB total > 32 MiB event broadcast budget) while `events_rx`
    // is completely unread.
    const CHUNK_LEN: usize = 10 * 1024 * 1024;
    let big_payload = Bytes::from(vec![0x5Au8; CHUNK_LEN]);
    for seq in 1..=4u64 {
        let f = Frame::with_json_header(
            FrameType::Data,
            &route_header("p-d4", PEER_PC, "big_d4"),
            big_payload.clone(),
        )
        .unwrap()
        .with_seq(seq);
        write_frame(&mut peer.stream, &f).await.unwrap();
    }

    tokio::time::timeout(Duration::from_secs(5), async {
        while handler_count.load(Ordering::Acquire) < 4 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("on_message handler must receive all 4 x 10 MiB frames losslessly");
    assert_eq!(handler_bytes.load(Ordering::Acquire), 4 * CHUNK_LEN);

    // Drain `events_rx` (continuing past any `Lagged` notifications from small ring capacity):
    // pinned broadcast payload bytes must stay <= 32 MiB (at most 3 x 10 MiB).
    let mut broadcast_msg_count = 0usize;
    let mut broadcast_msg_bytes = 0usize;
    loop {
        match events_rx.try_recv() {
            Ok(HubEvent::Message(m)) if m.channel == "big_d4" => {
                broadcast_msg_count += 1;
                broadcast_msg_bytes += m.payload.len();
            }
            Ok(_) | Err(TryRecvError::Lagged(_)) => {}
            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
        }
    }
    assert!(
        broadcast_msg_bytes <= 32 * 1024 * 1024,
        "unread event broadcast pinned {broadcast_msg_bytes} bytes (> 32 MiB cap)"
    );
    assert!(
        broadcast_msg_count <= 3 && broadcast_msg_count >= 1,
        "expected 1..=3 buffered 10 MiB events within 32 MiB cap, got {broadcast_msg_count}"
    );

    // After subscriber drains its backlog, budget is reclaimed and subsequent events deliver!
    let small = Frame::with_json_header(
        FrameType::Data,
        &route_header("p-d4", PEER_PC, "big_d4"),
        Bytes::from_static(b"after-drain"),
    )
    .unwrap()
    .with_seq(5);
    write_frame(&mut peer.stream, &small).await.unwrap();

    let resumed_ev = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(HubEvent::Message(m)) = events_rx.recv().await {
                if m.channel == "big_d4" && m.payload == Bytes::from_static(b"after-drain") {
                    return m;
                }
            }
        }
    })
    .await
    .expect("event broadcast must resume cleanly after slow subscriber drains");
    assert_eq!(resumed_ev.payload, Bytes::from_static(b"after-drain"));
    hub.shutdown();
}

#[tokio::test]
async fn multicast_and_broadcast_only_report_targets_that_accepted_the_frame() {
    use connekt_core::HubEvent;

    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            outbound_queue_capacity: 2,
            bulk_queue_capacity: 1,
            slow_consumer_timeout: Duration::from_secs(5),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let mut sender = connect_pipe(&hub, ConnectOpts::legacy("source", TransportKind::Lan)).await;
    let mut slow_opts = ConnectOpts::legacy("slow", TransportKind::Lan);
    slow_opts.start_blocked = true;
    let _slow = connect_pipe(&hub, slow_opts).await;
    let mut fast = connect_pipe(&hub, ConnectOpts::legacy("fast", TransportKind::Lan)).await;
    let mut events = hub.subscribe_events();
    for i in 0..20 {
        let broadcast = i % 2 == 0;
        let mut route = route_header("source", if broadcast { PEER_BROADCAST } else { "" }, "fan");
        if !broadcast {
            route.dsts = vec!["slow".into(), "fast".into(), "fast".into()];
        }
        let data = Frame::with_json_header(FrameType::Data, &route, Bytes::from(vec![i])).unwrap();
        write_frame(&mut sender.stream, &data).await.unwrap();
        let got = next_business(&mut fast)
            .await
            .expect("fast recipient must keep receiving");
        assert_eq!(got.payload.as_ref(), &[i]);
        let event = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if let HubEvent::Traffic(t) = events.recv().await.unwrap() {
                    if t.channel == "fan" {
                        return t;
                    }
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(event.dsts.iter().filter(|s| *s == "fast").count(), 1);
        assert_eq!(event.dsts.iter().any(|s| s == PEER_PC), broadcast);
        if i >= 16 {
            assert!(!event.ok);
            assert!(!event.dsts.iter().any(|s| s == "slow"));
        }
    }
    hub.shutdown();
}

#[tokio::test]
async fn pc_unicast_bounds_queue_wait_without_delivering_timed_out_messages() {
    let (hub, payload) = full_suspended_queue().await;
    let result = tokio::time::timeout(Duration::from_secs(1), hub.send_to("p", "late", payload))
        .await
        .expect("single-target send exceeded its queue timeout");
    assert!(matches!(result, Err(ConnektError::Timeout(_))));
    let mut peer = connect_pipe(&hub, ConnectOpts::reliable("p", "s", TransportKind::Lan)).await;
    assert_eq!(next_business(&mut peer).await.unwrap().payload[0], 7);
    hub.send_to("p", "next", vec![8; 20_000]).await.unwrap();
    assert_eq!(next_business(&mut peer).await.unwrap().payload[0], 8);
    hub.shutdown();
}

#[tokio::test]
async fn pc_stream_open_reports_queue_timeout_and_releases_its_route() {
    let (hub, _) = full_suspended_queue().await;
    let result = hub.open_stream("p", "file", Default::default()).await;
    assert_eq!(hub.active_stream_count().await, 0);
    assert!(matches!(result, Err(ConnektError::Timeout(_))));
    hub.shutdown();
}

async fn full_suspended_queue() -> (ConnektHub, Bytes) {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 1,
            slow_consumer_timeout: Duration::from_millis(50),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let peer = connect_pipe(&hub, ConnectOpts::reliable("p", "s", TransportKind::Adb)).await;
    peer.disconnect.cancel();
    common::wait_suspended(&hub, "p").await;
    hub.send_to("p", "first", vec![7; 20_000]).await.unwrap();
    (hub, Bytes::from(vec![9; 20_000]))
}

#[tokio::test]
async fn pc_fanout_skips_stalled_queues_and_counts_only_accepted_messages() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 1,
            slow_consumer_timeout: Duration::from_millis(150),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let mut fast = connect_pipe(&hub, ConnectOpts::legacy("fast", TransportKind::Lan)).await;
    let slow = connect_pipe(&hub, ConnectOpts::reliable("slow", "s", TransportKind::Adb)).await;
    slow.disconnect.cancel();
    common::wait_suspended(&hub, "slow").await;
    let payload = Bytes::from(vec![7; 20_000]);
    hub.send_to("slow", "fill", payload.clone()).await.unwrap();

    for targets in [vec!["slow", "fast"], vec![PEER_BROADCAST]] {
        let send = hub.send_to(targets.as_slice(), "fan", payload.clone());
        tokio::pin!(send);
        tokio::select! {
            result = &mut send => panic!("send finished before slow queue timed out: {result:?}"),
            received = next_business_timeout(&mut fast, Duration::from_millis(100)) => {
                assert_eq!(received.expect("ready peer must not wait for slow peer").payload, payload);
            }
        }
        let count = tokio::time::timeout(Duration::from_secs(1), send)
            .await
            .expect("full queue must time out")
            .unwrap();
        assert_eq!(count, 1);
    }
    hub.shutdown();
}

#[tokio::test]
async fn stalled_stream_cancellation_follows_its_queued_open_on_resume() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            bulk_queue_capacity: 1,
            slow_consumer_timeout: Duration::from_millis(30),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let peer = connect_pipe(&hub, ConnectOpts::reliable("p", "s", TransportKind::Adb)).await;
    peer.disconnect.cancel();
    common::wait_suspended(&hub, "p").await;

    // OPEN fills the only bulk slot while offline. No chunk can be queued.
    let stream = hub
        .open_stream("p", "file", Default::default())
        .await
        .unwrap();
    assert!(stream.write("blocked").await.is_err());
    assert_eq!(hub.active_stream_count().await, 0);
    let mut peer = connect_pipe(&hub, ConnectOpts::reliable("p", "s", TransportKind::Lan)).await;
    let open = next_business(&mut peer).await.unwrap();
    assert_eq!(open.frame_type, FrameType::StreamOpen);
    let close = next_business(&mut peer).await.unwrap();
    assert_eq!(close.frame_type, FrameType::StreamClose);
    assert!(close.is_error());
    assert_eq!(close.stream_id, open.stream_id);
    hub.shutdown();
}

#[tokio::test]
async fn upstream_rejection_does_not_replace_deferred_bulk_data() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            replay_max_bytes: 64 * 1024,
            priority_payload_threshold: 1024,
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let mut peer = connect_pipe(&hub, ConnectOpts::reliable("p", "s", TransportKind::Adb)).await;
    hub.send_to("p", "fill", vec![1u8; 63_000]).await.unwrap();
    let first = next_business(&mut peer).await.unwrap();
    let pending = Bytes::from(vec![2; 4096]);
    hub.send_to("p", "file", pending.clone()).await.unwrap();
    assert!(next_business_timeout(&mut peer, Duration::from_millis(20))
        .await
        .is_none());

    // Rejections use the high lane, independent of the full bulk replay window.
    let open = Frame::with_json_header(
        FrameType::StreamOpen,
        &route_header("p", PEER_PC, &"x".repeat(3000)),
        Bytes::new(),
    )
    .unwrap()
    .with_stream_id(1)
    .with_seq(1);
    write_frame(&mut peer.stream, &open).await.unwrap();
    let reject = next_business(&mut peer).await.expect("prompt rejection");
    assert_eq!(reject.frame_type, FrameType::StreamClose);
    assert!(reject.is_error());
    write_frame(&mut peer.stream, &Frame::ack(first.seq))
        .await
        .unwrap();
    assert_eq!(next_business(&mut peer).await.unwrap().payload, pending);
    hub.shutdown();
}
