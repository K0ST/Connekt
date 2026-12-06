mod common;

use bytes::Bytes;
use common::{
    connect_pipe, next_business, next_business_timeout, start_handshake_with_opts, wait_suspended,
    ConnectOpts,
};
use connekt_core::protocol::{write_frame, Frame, TransportKind};
use connekt_core::{ConnektHub, HubConfig};
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Bug 02: Same-kind active transport replacement (USB -> USB) MUST trigger replay of
/// unacknowledged frames lost on the replaced link, and a delayed close of the old USB link
/// MUST NOT remove or disrupt the new USB link.
#[tokio::test]
async fn same_kind_usb_to_usb_reconnect_replays_unacked_frames_and_ignores_stale_old_close() {
    let hub = ConnektHub::builder().start().await.unwrap();

    let mut old_opts = ConnectOpts::reliable("p", "same", TransportKind::Adb);
    old_opts.blackhole_after = Some(0);
    let old = connect_pipe(&hub, old_opts).await;

    hub.send_to("p", "sample", "first").await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while old.blackholed.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // New USB connection arrives BEFORE old USB disconnects.
    let mut new = connect_pipe(&hub, ConnectOpts::reliable("p", "same", TransportKind::Adb)).await;
    assert!(new.ack.resumed);

    hub.send_to("p", "sample", "second").await.unwrap();
    let first = next_business(&mut new)
        .await
        .expect("replayed seq=1 must arrive");
    assert_eq!(first.seq, 1, "first unacknowledged frame must be replayed");
    assert_eq!(first.payload, Bytes::from_static(b"first"));

    let second = next_business(&mut new)
        .await
        .expect("fresh seq=2 must follow replay");
    assert_eq!(second.seq, 2);
    assert_eq!(second.payload, Bytes::from_static(b"second"));

    // Delayed close of the old replaced USB link must NOT remove the new USB link.
    old.disconnect.cancel();
    drop(old.stream);
    tokio::time::sleep(Duration::from_millis(60)).await;

    let peers = hub.list_peers().await;
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].transports, vec![TransportKind::Adb]);

    hub.send_to("p", "sample", "third").await.unwrap();
    let third = next_business(&mut new)
        .await
        .expect("new USB link must remain active after old USB closes");
    assert_eq!(third.seq, 3);
    assert_eq!(third.payload, Bytes::from_static(b"third"));
    hub.shutdown();
}

/// Bug 02 edge cases:
/// 1) Wi-Fi -> Wi-Fi active replacement replays unacked frames.
/// 2) Wi-Fi -> USB priority upgrade replays unacked frames.
/// 3) Replacing a STANDBY Wi-Fi link while USB is active does NOT trigger spurious replay on USB.
#[tokio::test]
async fn lan_to_lan_cross_transport_and_standby_replacement_behave_accurately() {
    let hub = ConnektHub::builder().start().await.unwrap();

    // Part A: LAN -> LAN active replacement replays seq=1.
    let mut lan1_opts = ConnectOpts::reliable("p-lan", "sess-lan", TransportKind::Lan);
    lan1_opts.blackhole_after = Some(0);
    let lan1 = connect_pipe(&hub, lan1_opts).await;
    hub.send_to("p-lan", "ch", "lost-on-lan1").await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while lan1.blackholed.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let mut lan2 = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-lan", "sess-lan", TransportKind::Lan),
    )
    .await;
    assert!(lan2.ack.resumed);
    let replayed = next_business(&mut lan2).await.expect("replayed on lan2");
    assert_eq!(replayed.seq, 1);
    assert_eq!(replayed.payload, Bytes::from_static(b"lost-on-lan1"));
    lan1.disconnect.cancel();

    // Part B: Active LAN -> USB upgrade replays unacked seq=2 (after ACK=1).
    write_frame(&mut lan2.stream, &Frame::ack(1)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    // Blackhole next frame on lan2 by breaking its reader? Just connect fresh USB after sending while lan2 is paused.
    lan2.pause_writes();
    hub.send_to("p-lan", "ch", "inflight-on-lan2").await.unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;

    let mut usb = connect_pipe(
        &hub,
        ConnectOpts {
            last_rx_seq: 1,
            ..ConnectOpts::reliable("p-lan", "sess-lan", TransportKind::Adb)
        },
    )
    .await;
    assert!(usb.ack.resumed);
    lan2.resume_writes();
    let on_usb = next_business(&mut usb)
        .await
        .expect("USB upgrade must replay seq=2");
    assert_eq!(on_usb.seq, 2);
    assert_eq!(on_usb.payload, Bytes::from_static(b"inflight-on-lan2"));

    // Part C: USB is active, replace standby LAN -> USB must NOT receive duplicate replay of seq=2!
    let _lan3 = connect_pipe(
        &hub,
        ConnectOpts {
            last_rx_seq: 1,
            ..ConnectOpts::reliable("p-lan", "sess-lan", TransportKind::Lan)
        },
    )
    .await;
    let spurious = next_business_timeout(&mut usb, Duration::from_millis(80)).await;
    assert!(
        spurious.is_none(),
        "replacing standby LAN must not trigger spurious replay on active USB: {spurious:?}"
    );
    hub.shutdown();
}

/// Bug 03: A fresh Hub (e.g. after Hub restart) returns `resumed=false` and starts a brand-new
/// session at `seq=1`. Any stale `last_rx_seq` carried from the previous Hub MUST be ignored.
#[tokio::test]
async fn fresh_hub_ignores_stale_cursor_from_previous_hub_and_preserves_replay() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut opts = ConnectOpts::reliable("p", "same", TransportKind::Adb);
    opts.last_rx_seq = 30;
    opts.blackhole_after = Some(1);
    let mut usb = connect_pipe(&hub, opts).await;
    assert!(!usb.ack.resumed);

    hub.send_to("p", "sample", "a").await.unwrap();
    let first = next_business(&mut usb).await.unwrap();
    assert_eq!(first.seq, 1);

    hub.send_to("p", "sample", "b").await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while usb.blackholed.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    write_frame(&mut usb.stream, &Frame::ack(1)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    usb.disconnect.cancel();
    wait_suspended(&hub, "p").await;

    let mut new_opts = ConnectOpts::reliable("p", "same", TransportKind::Lan);
    new_opts.last_rx_seq = 1;
    let mut new = connect_pipe(&hub, new_opts).await;
    assert!(new.ack.resumed);

    hub.send_to("p", "sample", "c").await.unwrap();
    let delivered = next_business(&mut new).await.unwrap();
    assert_eq!(
        delivered.seq, 2,
        "a fresh hub must not treat an old hub cursor as acknowledging seq=2"
    );
    assert_eq!(delivered.payload, Bytes::from_static(b"b"));
    hub.shutdown();
}

/// Bug 03 edge cases:
/// 1) Explicit out-of-range `ACK(999)` mid-session is rejected and never drops unacked frames.
/// 2) After session grace window expires, reconnecting with the old `session_id` and stale cursor
///    starts a fresh session (`resumed=false`) and ignores the stale cursor.
#[tokio::test]
async fn out_of_range_ack_and_grace_expiry_never_drop_unacked_frames() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            session_resume_timeout: Duration::from_millis(100),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    // 1. Mid-session out-of-range ACK(999) + interleaved normal ACK(1).
    let mut opts = ConnectOpts::reliable("p", "sess-1", TransportKind::Adb);
    opts.blackhole_after = Some(1);
    let mut usb = connect_pipe(&hub, opts).await;
    hub.send_to("p", "ch", "m1").await.unwrap();
    assert_eq!(next_business(&mut usb).await.unwrap().seq, 1);

    hub.send_to("p", "ch", "m2").await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while usb.blackholed.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    // Rogue/stale future ACK(999) followed by real ACK(1).
    write_frame(&mut usb.stream, &Frame::ack(999)).await.unwrap();
    write_frame(&mut usb.stream, &Frame::ack(1)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;

    let mut lan = connect_pipe(
        &hub,
        ConnectOpts {
            last_rx_seq: 999, // out-of-range resume cursor too!
            ..ConnectOpts::reliable("p", "sess-1", TransportKind::Lan)
        },
    )
    .await;
    assert!(lan.ack.resumed);
    // Drop USB so LAN becomes active and triggers replay.
    usb.disconnect.cancel();
    let replayed = next_business(&mut lan).await.expect("seq=2 must replay");
    assert_eq!(replayed.seq, 2);
    assert_eq!(replayed.payload, Bytes::from_static(b"m2"));

    // 2. Let grace window expire completely.
    lan.disconnect.cancel();
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if hub.list_peers().await.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("peer must expire after grace timeout");

    // Reconnect with same session_id + stale last_rx_seq=50 -> fresh session (resumed=false).
    let mut post_opts = ConnectOpts::reliable("p", "sess-1", TransportKind::Adb);
    post_opts.last_rx_seq = 50;
    post_opts.blackhole_after = Some(0);
    let post = connect_pipe(&hub, post_opts).await;
    assert!(!post.ack.resumed);

    hub.send_to("p", "ch", "after-expiry").await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), async {
        while post.blackholed.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let mut recovered = connect_pipe(
        &hub,
        ConnectOpts::reliable("p", "sess-1", TransportKind::Adb),
    )
    .await;
    assert!(recovered.ack.resumed);
    let got = next_business(&mut recovered).await.expect("seq=1 replayed");
    assert_eq!(got.seq, 1);
    assert_eq!(got.payload, Bytes::from_static(b"after-expiry"));
    hub.shutdown();
}

/// Bug 07: A failed reconnect handshake (client disconnects before receiving `HELLO_ACK`)
/// MUST NOT cancel the suspended session's offline grace cleanup timer.
#[tokio::test]
async fn failed_reconnect_handshake_preserves_offline_grace_cleanup() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            session_resume_timeout: Duration::from_millis(120),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    let control = connect_pipe(
        &hub,
        ConnectOpts::reliable("control", "control-sess", TransportKind::Adb),
    )
    .await;
    let old = connect_pipe(&hub, ConnectOpts::reliable("p", "same", TransportKind::Adb)).await;

    control.disconnect.cancel();
    old.disconnect.cancel();
    wait_suspended(&hub, "control").await;
    wait_suspended(&hub, "p").await;

    // Send valid HELLO then immediately drop client side before HELLO_ACK write completes.
    let (client, _tok, _, _, _, _) = start_handshake_with_opts(
        &hub,
        ConnectOpts::reliable("p", "same", TransportKind::Lan),
    )
    .await;
    drop(client);

    tokio::time::sleep(Duration::from_millis(380)).await;
    let peers = hub.list_peers().await;
    assert!(
        peers.is_empty(),
        "failed reconnect handshake must not disable offline cleanup; remaining: {:?}",
        peers.iter().map(|p| (&p.peer_id, &p.transports)).collect::<Vec<_>>()
    );
    hub.shutdown();
}

/// Bug 07 positive edge case: A successful reconnect before `session_resume_timeout` MUST cancel
/// the old grace timer so the resumed peer is NOT erroneously deleted when the old timer elapses.
#[tokio::test]
async fn successful_reconnect_cancels_grace_timer_and_survives_past_grace_window() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            session_resume_timeout: Duration::from_millis(150),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    let old = connect_pipe(&hub, ConnectOpts::reliable("p", "same", TransportKind::Adb)).await;
    old.disconnect.cancel();
    wait_suspended(&hub, "p").await;

    // Reconnect cleanly well before 150 ms grace timeout.
    let mut resumed =
        connect_pipe(&hub, ConnectOpts::reliable("p", "same", TransportKind::Lan)).await;
    assert!(resumed.ack.resumed);

    // Wait well past the original 150 ms grace window -> peer MUST remain online & healthy!
    tokio::time::sleep(Duration::from_millis(300)).await;
    let peers = hub.list_peers().await;
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].peer_id, "p");
    assert_eq!(peers[0].transports, vec![TransportKind::Lan]);

    hub.send_to("p", "ping", "alive").await.unwrap();
    let msg = next_business(&mut resumed).await.expect("resumed peer alive");
    assert_eq!(msg.payload, Bytes::from_static(b"alive"));
    hub.shutdown();
}

/// S2 (safe non-breaking hardening): A failed/aborted handshake carrying an existing `peer_id`
/// (whether a reliable `HELLO` with a new `session_id` OR a legacy `HELLO`) MUST NOT tear down
/// the currently active USB session before `HELLO_ACK` succeeds.
#[tokio::test]
async fn failed_handshake_never_evicts_live_reliable_or_legacy_session() {
    let hub = ConnektHub::builder().start().await.unwrap();

    let mut live_usb = connect_pipe(
        &hub,
        ConnectOpts::reliable("phone-usb", "live-sess", TransportKind::Adb),
    )
    .await;

    // 1. Aborted reliable handshake with a DIFFERENT session_id.
    let (bad_rel, _, _, _, _, _) = start_handshake_with_opts(
        &hub,
        ConnectOpts::reliable("phone-usb", "attacker-sess", TransportKind::Lan),
    )
    .await;
    drop(bad_rel);

    // 2. Aborted legacy handshake with the SAME peer_id.
    let (bad_leg, _, _, _, _, _) =
        start_handshake_with_opts(&hub, ConnectOpts::legacy("phone-usb", TransportKind::Lan)).await;
    drop(bad_leg);

    tokio::time::sleep(Duration::from_millis(80)).await;

    // Original USB session must still be online, have ADB active, and receive messages normally.
    let peers = hub.list_peers().await;
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].peer_id, "phone-usb");
    assert_eq!(peers[0].active_transport, TransportKind::Adb);

    hub.send_to("phone-usb", "ch", "still-alive").await.unwrap();
    let delivered = next_business(&mut live_usb)
        .await
        .expect("live USB session must survive aborted handshakes");
    assert_eq!(delivered.seq, 1);
    assert_eq!(delivered.payload, Bytes::from_static(b"still-alive"));
    hub.shutdown();
}

/// S2 Part 2 (USB Transport Trust Precedence): When a `peer_id` has an active higher-trust USB
/// transport (`adb` or `usbmux`), Hub MUST reject any completed lower-trust (`lan`/`relay`) `HELLO`
/// whose `session_id` does not match the active reliable session (as well as any legacy
/// non-reliable `HELLO`), closing the rejected socket cleanly without sending `HELLO_ACK` or
/// disturbing the live USB session.
#[tokio::test]
async fn usb_trust_precedence_rejects_mismatched_and_legacy_lan_without_disrupting_usb() {
    use connekt_core::protocol::{read_frame, DEFAULT_MAX_PAYLOAD_LEN};

    let hub = ConnektHub::builder().start().await.unwrap();

    // 1. Reliable ADB session active on `phone-adb`.
    let mut live_adb = connect_pipe(
        &hub,
        ConnectOpts::reliable("phone-adb", "usb-sess-1", TransportKind::Adb),
    )
    .await;

    // 1a. Lower-trust LAN reliable HELLO with mismatched session_id -> rejected (EOF, no HELLO_ACK).
    let (mut lan_mismatch, _t1, _, _, _, _) = start_handshake_with_opts(
        &hub,
        ConnectOpts::reliable("phone-adb", "attacker-sess", TransportKind::Lan),
    )
    .await;
    let eof1 = tokio::time::timeout(
        Duration::from_secs(1),
        read_frame(&mut lan_mismatch, DEFAULT_MAX_PAYLOAD_LEN),
    )
    .await
    .expect("mismatched LAN must close promptly")
    .expect("clean EOF expected");
    assert!(eof1.is_none(), "mismatched LAN must NOT receive HELLO_ACK: {eof1:?}");

    // 1b. Lower-trust Relay reliable HELLO with mismatched session_id -> rejected.
    let (mut relay_mismatch, _t2, _, _, _, _) = start_handshake_with_opts(
        &hub,
        ConnectOpts::reliable("phone-adb", "attacker-relay", TransportKind::Relay),
    )
    .await;
    let eof2 = tokio::time::timeout(
        Duration::from_secs(1),
        read_frame(&mut relay_mismatch, DEFAULT_MAX_PAYLOAD_LEN),
    )
    .await
    .expect("mismatched Relay must close promptly")
    .expect("clean EOF expected");
    assert!(eof2.is_none(), "mismatched Relay must NOT receive HELLO_ACK: {eof2:?}");

    // 1c. Lower-trust LAN legacy (non-reliable) HELLO -> rejected.
    let (mut lan_legacy, _t3, _, _, _, _) =
        start_handshake_with_opts(&hub, ConnectOpts::legacy("phone-adb", TransportKind::Lan)).await;
    let eof3 = tokio::time::timeout(
        Duration::from_secs(1),
        read_frame(&mut lan_legacy, DEFAULT_MAX_PAYLOAD_LEN),
    )
    .await
    .expect("legacy LAN must close promptly")
    .expect("clean EOF expected");
    assert!(eof3.is_none(), "legacy LAN must NOT receive HELLO_ACK: {eof3:?}");

    // Live ADB session must be completely untouched and deliver messages normally.
    let p_adb = hub.get_peer("phone-adb").await.expect("phone-adb online");
    assert_eq!(p_adb.active_transport, TransportKind::Adb);
    assert_eq!(p_adb.transports, vec![TransportKind::Adb]);
    hub.send_to("phone-adb", "ping", "adb-ok").await.unwrap();
    let msg = next_business(&mut live_adb)
        .await
        .expect("live ADB session must continue delivering");
    assert_eq!(msg.seq, 1);
    assert_eq!(msg.payload, Bytes::from_static(b"adb-ok"));

    // 2. Reliable Usbmux (iOS USB) session active on `iphone-usb` -> mismatched LAN rejected too.
    let mut live_ios = connect_pipe(
        &hub,
        ConnectOpts::reliable("iphone-usb", "ios-sess-1", TransportKind::Usbmux),
    )
    .await;
    let (mut ios_attacker, _t4, _, _, _, _) = start_handshake_with_opts(
        &hub,
        ConnectOpts::reliable("iphone-usb", "ios-forged", TransportKind::Lan),
    )
    .await;
    let eof4 = tokio::time::timeout(
        Duration::from_secs(1),
        read_frame(&mut ios_attacker, DEFAULT_MAX_PAYLOAD_LEN),
    )
    .await
    .expect("mismatched LAN against Usbmux must close promptly")
    .expect("clean EOF expected");
    assert!(eof4.is_none());
    hub.send_to("iphone-usb", "ping", "ios-ok").await.unwrap();
    assert_eq!(
        next_business(&mut live_ios).await.unwrap().payload,
        Bytes::from_static(b"ios-ok")
    );

    // 3. Legacy USB session active on `legacy-usb` -> both legacy & reliable LAN rejected.
    let mut legacy_usb =
        connect_pipe(&hub, ConnectOpts::legacy("legacy-usb", TransportKind::Adb)).await;
    let (mut leg_lan, _t5, _, _, _, _) =
        start_handshake_with_opts(&hub, ConnectOpts::legacy("legacy-usb", TransportKind::Lan))
            .await;
    assert!(tokio::time::timeout(
        Duration::from_secs(1),
        read_frame(&mut leg_lan, DEFAULT_MAX_PAYLOAD_LEN),
    )
    .await
    .unwrap()
    .unwrap()
    .is_none());

    let (mut rel_lan, _t6, _, _, _, _) = start_handshake_with_opts(
        &hub,
        ConnectOpts::reliable("legacy-usb", "forged-rel", TransportKind::Lan),
    )
    .await;
    assert!(tokio::time::timeout(
        Duration::from_secs(1),
        read_frame(&mut rel_lan, DEFAULT_MAX_PAYLOAD_LEN),
    )
    .await
    .unwrap()
    .unwrap()
    .is_none());

    hub.send_to("legacy-usb", "ping", "legacy-ok").await.unwrap();
    assert_eq!(
        next_business(&mut legacy_usb).await.unwrap().payload,
        Bytes::from_static(b"legacy-ok")
    );

    hub.shutdown();
}

/// S2 Part 2 legitimate workflows preserved:
/// 1) LAN attaching with the SAME `session_id` while USB is active (hot-standby failover).
/// 2) Higher-trust USB replacing USB with a NEW `session_id` (physically tethered app restart).
/// 3) LAN connecting with a NEW `session_id` after the USB session has disconnected/expired.
#[tokio::test]
async fn usb_trust_precedence_preserves_same_session_failover_usb_restart_and_post_disconnect_lan() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            session_resume_timeout: Duration::from_millis(100),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    // 1. Active USB + LAN attaching with SAME session_id -> allowed (hot standby).
    let usb1 = connect_pipe(
        &hub,
        ConnectOpts::reliable("phone-legit", "sess-A", TransportKind::Adb),
    )
    .await;
    let _lan1 = connect_pipe(
        &hub,
        ConnectOpts::reliable("phone-legit", "sess-A", TransportKind::Lan),
    )
    .await;
    let info = hub.get_peer("phone-legit").await.unwrap();
    assert_eq!(info.active_transport, TransportKind::Adb);
    assert_eq!(info.transports, vec![TransportKind::Adb, TransportKind::Lan]);

    // 2. Physically tethered USB reconnects with a BRAND-NEW session_id -> allowed!
    let mut usb2 = connect_pipe(
        &hub,
        ConnectOpts::reliable("phone-legit", "sess-B", TransportKind::Adb),
    )
    .await;
    assert!(!usb2.ack.resumed, "new USB session_id must start fresh session");
    hub.send_to("phone-legit", "ch", "after-usb-restart")
        .await
        .unwrap();
    let msg_b = next_business(&mut usb2).await.unwrap();
    assert_eq!(msg_b.seq, 1);
    assert_eq!(msg_b.payload, Bytes::from_static(b"after-usb-restart"));
    usb1.disconnect.cancel();

    // 3. USB disconnects and grace expires -> peer offline -> LAN connects with NEW session_id -> allowed!
    usb2.disconnect.cancel();
    drop(usb2.stream);
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if hub.get_peer("phone-legit").await.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("peer must expire after grace timeout");

    let mut lan_fresh = connect_pipe(
        &hub,
        ConnectOpts::reliable("phone-legit", "sess-C", TransportKind::Lan),
    )
    .await;
    assert!(!lan_fresh.ack.resumed);
    hub.send_to("phone-legit", "ch", "wifi-after-usb-offline")
        .await
        .unwrap();
    let msg_c = next_business(&mut lan_fresh).await.unwrap();
    assert_eq!(msg_c.seq, 1);
    assert_eq!(msg_c.payload, Bytes::from_static(b"wifi-after-usb-offline"));

    hub.shutdown();
}

/// Round 3 A2: Each `ConnektHub` instance generates a unique `hub-<32 lowercase hex chars>`
/// `hub_id` and advertises it in `HELLO_ACK.hub_id` for both reliable and legacy peers while
/// preserving logical routing `PEER_PC = "pc"`.
#[tokio::test]
async fn distinct_hub_instances_advertise_unique_non_empty_hub_ids() {
    let hub_a = ConnektHub::builder().start().await.unwrap();
    let hub_b = ConnektHub::builder().start().await.unwrap();

    let id_a = hub_a.hub_id().to_string();
    let id_b = hub_b.hub_id().to_string();
    for id in [&id_a, &id_b] {
        let hex = id
            .strip_prefix("hub-")
            .expect("hub_id must start with 'hub-'");
        assert_eq!(hex.len(), 32, "hub_id hex suffix must be 32 chars: {id}");
        assert!(
            hex.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "hub_id suffix must be lowercase hex: {id}"
        );
    }
    assert_ne!(id_a, id_b, "distinct hubs must advertise unique hub_ids");

    let rel_a = connect_pipe(&hub_a, ConnectOpts::reliable("p", "s1", TransportKind::Adb)).await;
    let leg_a = connect_pipe(&hub_a, ConnectOpts::legacy("p-leg", TransportKind::Lan)).await;
    let rel_b = connect_pipe(&hub_b, ConnectOpts::reliable("p", "s2", TransportKind::Lan)).await;

    assert_eq!(rel_a.ack.hub_id, id_a);
    assert_eq!(leg_a.ack.hub_id, id_a);
    assert_eq!(rel_b.ack.hub_id, id_b);
    assert_ne!(rel_a.ack.hub_id, rel_b.ack.hub_id);

    hub_a.shutdown();
    hub_b.shutdown();
}

/// Round 3 A3 (Scheme A): Once a reliable session authenticates via higher-trust USB (`adb` or
/// `usbmux`), USB trust protection persists through BOTH the offline resume grace window AND
/// active Wi-Fi failover until the session expires (`PeerOffline`). Lower-trust LAN/Relay
/// connections with a different `session_id` (or legacy handshakes) are rejected cleanly without
/// sending `HELLO_ACK`, while same-session failover, USB app restart, and post-expiry LAN work.
#[tokio::test]
async fn usb_trust_persists_through_offline_grace_window_and_wifi_failover_until_expiry() {
    use connekt_core::protocol::{read_frame, DEFAULT_MAX_PAYLOAD_LEN};

    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            session_resume_timeout: Duration::from_millis(180),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    // 1. USB connects, then disconnects -> peer enters suspended offline grace window.
    let usb1 = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-a3", "usb-sess-1", TransportKind::Adb),
    )
    .await;
    usb1.disconnect.cancel();
    drop(usb1.stream);
    wait_suspended(&hub, "p-a3").await;

    // 1a. Mismatched LAN reliable HELLO during grace window MUST be rejected (EOF, no HELLO_ACK).
    let (mut lan_atk1, _, _, _, _, _) = start_handshake_with_opts(
        &hub,
        ConnectOpts::reliable("p-a3", "attacker-grace", TransportKind::Lan),
    )
    .await;
    assert!(
        tokio::time::timeout(
            Duration::from_secs(1),
            read_frame(&mut lan_atk1, DEFAULT_MAX_PAYLOAD_LEN),
        )
        .await
        .expect("rejected LAN must close promptly")
        .expect("clean EOF")
        .is_none(),
        "mismatched LAN must be rejected during USB session grace window"
    );

    // 1b. Legacy LAN HELLO during grace window MUST also be rejected.
    let (mut leg_atk1, _, _, _, _, _) =
        start_handshake_with_opts(&hub, ConnectOpts::legacy("p-a3", TransportKind::Lan)).await;
    assert!(
        tokio::time::timeout(
            Duration::from_secs(1),
            read_frame(&mut leg_atk1, DEFAULT_MAX_PAYLOAD_LEN),
        )
        .await
        .expect("rejected legacy LAN must close promptly")
        .expect("clean EOF")
        .is_none(),
        "legacy LAN must be rejected during USB session grace window"
    );

    // 2. Legitimate same-session Wi-Fi failover succeeds (`resumed=true`), USB is now absent.
    let mut lan_resumed = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-a3", "usb-sess-1", TransportKind::Lan),
    )
    .await;
    assert!(lan_resumed.ack.resumed);
    assert_eq!(
        hub.get_peer("p-a3").await.unwrap().transports,
        vec![TransportKind::Lan]
    );

    // 2a. Even while ONLY Wi-Fi is active after failover, mismatched LAN & legacy LAN are STILL
    //     rejected because the session was USB-authenticated!
    let (mut lan_atk2, _, _, _, _, _) = start_handshake_with_opts(
        &hub,
        ConnectOpts::reliable("p-a3", "attacker-failover", TransportKind::Lan),
    )
    .await;
    assert!(
        tokio::time::timeout(
            Duration::from_secs(1),
            read_frame(&mut lan_atk2, DEFAULT_MAX_PAYLOAD_LEN),
        )
        .await
        .unwrap()
        .unwrap()
        .is_none(),
        "mismatched LAN must still be rejected during Wi-Fi failover of USB-authenticated session"
    );
    let (mut leg_atk2, _, _, _, _, _) =
        start_handshake_with_opts(&hub, ConnectOpts::legacy("p-a3", TransportKind::Lan)).await;
    assert!(
        tokio::time::timeout(
            Duration::from_secs(1),
            read_frame(&mut leg_atk2, DEFAULT_MAX_PAYLOAD_LEN),
        )
        .await
        .unwrap()
        .unwrap()
        .is_none()
    );

    // Active failed-over LAN session remains undisturbed.
    hub.send_to("p-a3", "ping", "still-protected").await.unwrap();
    let msg = next_business(&mut lan_resumed)
        .await
        .expect("failed-over LAN remains alive");
    assert_eq!(msg.payload, Bytes::from_static(b"still-protected"));

    // 2b. Higher-trust USB app restart with a NEW session_id IS permitted.
    let mut usb2 = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-a3", "usb-sess-2", TransportKind::Adb),
    )
    .await;
    assert!(!usb2.ack.resumed);
    hub.send_to("p-a3", "ping", "usb-restarted").await.unwrap();
    assert_eq!(
        next_business(&mut usb2).await.unwrap().payload,
        Bytes::from_static(b"usb-restarted")
    );
    lan_resumed.disconnect.cancel();

    // 3. Disconnect USB and wait for grace window expiry -> fresh LAN session is now allowed.
    usb2.disconnect.cancel();
    drop(usb2.stream);
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if hub.get_peer("p-a3").await.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("session must expire after grace timeout");

    let mut lan_fresh = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-a3", "wifi-after-expiry", TransportKind::Lan),
    )
    .await;
    assert!(!lan_fresh.ack.resumed);
    hub.send_to("p-a3", "ping", "post-expiry-ok").await.unwrap();
    assert_eq!(
        next_business(&mut lan_fresh).await.unwrap().payload,
        Bytes::from_static(b"post-expiry-ok")
    );
    hub.shutdown();
}

/// Round 3 D1: A stalled `PONG` write on a standby Wi-Fi pipe MUST NOT block business frame
/// delivery on a healthy active USB pipe, MUST detach the dead standby pipe after `write_timeout`,
/// and MUST preserve strict per-pipe frame ordering when failover promotes the standby pipe.
#[tokio::test]
async fn slow_standby_pong_does_not_block_healthy_active_usb() {
    use std::time::Instant;

    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            write_timeout: Duration::from_millis(450),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    // Part A: Stalled standby LAN PONG must never delay healthy active USB (repeated 3x).
    for round in 0..3u32 {
        let peer_id = format!("p-d1-{round}");
        let mut usb = connect_pipe(
            &hub,
            ConnectOpts::reliable(&peer_id, "sess", TransportKind::Adb),
        )
        .await;
        let mut lan = connect_pipe(
            &hub,
            ConnectOpts::reliable(&peer_id, "sess", TransportKind::Lan),
        )
        .await;
        assert!(lan.ack.resumed);

        hub.send_to(&peer_id, "probe", "before").await.unwrap();
        let first = next_business(&mut usb).await.unwrap();
        write_frame(&mut usb.stream, &Frame::ack(first.seq))
            .await
            .unwrap();

        lan.pause_writes();
        write_frame(&mut lan.stream, &Frame::new(connekt_core::protocol::FrameType::Ping))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;

        let start = Instant::now();
        hub.send_to(&peer_id, "probe", "after").await.unwrap();
        let frame = next_business_timeout(&mut usb, Duration::from_millis(900))
            .await
            .expect("healthy USB must deliver promptly despite stalled standby PONG");
        assert_eq!(frame.payload, Bytes::from_static(b"after"));
        assert!(
            start.elapsed() < Duration::from_millis(200),
            "round {round}: stalled standby PONG delayed healthy USB by {:?}",
            start.elapsed()
        );

        // On round 0, verify the stalled standby LAN detaches cleanly after write_timeout while USB stays healthy.
        if round == 0 {
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if let Some(p) = hub.get_peer(&peer_id).await {
                        if p.transports == vec![TransportKind::Adb] {
                            break;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("stalled standby LAN must detach after write_timeout");
            hub.send_to(&peer_id, "probe", "usb-still-healthy")
                .await
                .unwrap();
            let post = next_business(&mut usb).await.unwrap();
            assert_eq!(post.payload, Bytes::from_static(b"usb-still-healthy"));
        }
        lan.resume_writes();
        lan.disconnect.cancel();
        usb.disconnect.cancel();
    }

    // Part B: Standby pipe PONG + immediate failover preserves strict serialized per-pipe writes.
    let usb = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-d1-order", "sess-ord", TransportKind::Adb),
    )
    .await;
    let mut lan = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-d1-order", "sess-ord", TransportKind::Lan),
    )
    .await;
    write_frame(&mut lan.stream, &Frame::new(connekt_core::protocol::FrameType::Ping))
        .await
        .unwrap();
    usb.disconnect.cancel();
    hub.send_to("p-d1-order", "probe", "failover-frame")
        .await
        .unwrap();
    let got = next_business_timeout(&mut lan, Duration::from_secs(1))
        .await
        .expect("LAN must cleanly deliver failover frame alongside standby PONG");
    assert_eq!(got.payload, Bytes::from_static(b"failover-frame"));

    hub.shutdown();
}

/// Round 3 D2: Receiving `ACK` progress mid-write MUST refresh the `ack_stall_timeout` deadline so
/// a healthy active USB link is not prematurely dropped, while a true blackhole with zero ACKs
/// STILL fails over to standby LAN promptly.
#[tokio::test]
async fn ack_progress_during_write_keeps_active_usb_while_true_blackhole_still_fails_over() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            ack_stall_timeout: Duration::from_millis(250),
            write_timeout: Duration::from_millis(2000),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();

    let mut usb = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-d2", "sess-d2", TransportKind::Adb),
    )
    .await;
    let mut lan = connect_pipe(
        &hub,
        ConnectOpts::reliable("p-d2", "sess-d2", TransportKind::Lan),
    )
    .await;
    assert!(lan.ack.resumed);

    // 1. Mid-write ACK progress refreshes ack_stall_timeout past 250 ms -> USB stays active!
    hub.send_to("p-d2", "test", "first").await.unwrap();
    let first = next_business(&mut usb).await.unwrap();
    assert_eq!(first.seq, 1);

    usb.pause_writes();
    hub.send_to("p-d2", "test", "second").await.unwrap();
    tokio::time::sleep(Duration::from_millis(155)).await;
    write_frame(&mut usb.stream, &Frame::ack(first.seq))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(145)).await;
    usb.resume_writes();

    let on_usb = next_business_timeout(&mut usb, Duration::from_millis(150)).await;
    let on_lan = next_business_timeout(&mut lan, Duration::from_millis(70)).await;
    assert_eq!(
        on_usb.as_ref().map(|f| f.payload.clone()),
        Some(Bytes::from_static(b"second")),
        "mid-write ACK progress must keep active USB alive (lan={on_lan:?})"
    );
    assert!(
        on_lan.is_none(),
        "standby LAN must not take over when USB received ACK progress: {on_lan:?}"
    );
    assert_eq!(
        hub.get_peer("p-d2").await.unwrap().active_transport,
        TransportKind::Adb
    );

    // 2. True blackhole (unacked seq=2 + paused write for > 250 ms with ZERO ACKs) MUST fail over!
    usb.pause_writes();
    hub.send_to("p-d2", "test", "third").await.unwrap();
    // Wait for ack_stall_timeout (250 ms) to trigger failover to LAN and replay unacked frames.
    let mut lan_frames = Vec::new();
    for _ in 0..2 {
        let f = next_business_timeout(&mut lan, Duration::from_secs(1))
            .await
            .expect("true blackhole must fail over to LAN and replay unacked frames");
        lan_frames.push((f.seq, f.payload));
    }
    assert_eq!(
        lan_frames,
        vec![
            (2, Bytes::from_static(b"second")),
            (3, Bytes::from_static(b"third")),
        ]
    );
    usb.resume_writes();
    hub.shutdown();
}

#[tokio::test]
async fn simultaneous_first_links_negotiate_exactly_one_fresh_session() {
    use connekt_core::protocol::{read_frame, HelloAckHeader, DEFAULT_MAX_PAYLOAD_LEN};
    let hub = ConnektHub::builder().start().await.unwrap();
    // A tiny pipe stalls the ACK until read, forcing both HELLOs into the handshake window.
    let mut opts = ConnectOpts::reliable("race", "one", TransportKind::Adb);
    opts.duplex_buf = 32;
    let (mut usb, ..) = start_handshake_with_opts(&hub, opts).await;
    let mut opts = ConnectOpts::reliable("race", "one", TransportKind::Lan);
    opts.duplex_buf = 32;
    let (mut lan, ..) = start_handshake_with_opts(&hub, opts).await;
    let (a, b) = tokio::join!(
        read_frame(&mut usb, DEFAULT_MAX_PAYLOAD_LEN),
        read_frame(&mut lan, DEFAULT_MAX_PAYLOAD_LEN),
    );
    let a: HelloAckHeader = a.unwrap().unwrap().parse_header().unwrap();
    let b: HelloAckHeader = b.unwrap().unwrap().parse_header().unwrap();
    assert_ne!(a.resumed, b.resumed);
    assert_eq!(a.hub_id, b.hub_id);
    hub.shutdown();
}

#[tokio::test]
async fn shutdown_releases_suspended_sessions_and_their_streams() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut peer = connect_pipe(&hub, ConnectOpts::reliable("p", "s", TransportKind::Adb)).await;
    let stream = hub
        .open_stream("p", "file", Default::default())
        .await
        .unwrap();
    next_business(&mut peer).await.unwrap();
    peer.disconnect.cancel();
    wait_suspended(&hub, "p").await;

    hub.shutdown();
    let result = tokio::time::timeout(Duration::from_millis(500), stream.watch_closed())
        .await
        .expect("shutdown must wake suspended stream owners");
    assert!(result.is_some());
    assert_eq!(hub.peer_count().await, 0);
    assert_eq!(hub.active_stream_count().await, 0);
}

#[tokio::test]
async fn expired_session_reconnect_does_not_wait_for_stalled_requester() {
    use common::route_header;
    use connekt_core::FrameType;

    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            session_resume_timeout: Duration::from_millis(80),
            outbound_queue_capacity: 1,
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let mut target = connect_pipe(
        &hub,
        ConnectOpts::reliable("target", "s", TransportKind::Lan),
    )
    .await;
    let mut slow = connect_pipe(
        &hub,
        ConnectOpts {
            start_blocked: true,
            ..ConnectOpts::legacy("requester", TransportKind::Lan)
        },
    )
    .await;
    // The writer holds PEER_LIST. This fills the one remaining high-priority slot.
    hub.send_to("requester", "fill", "x").await.unwrap();
    let req = Frame::with_json_header(
        FrameType::Req,
        &route_header("requester", "target", "work"),
        Bytes::new(),
    )
    .unwrap()
    .with_req_id(1);
    write_frame(&mut slow.stream, &req).await.unwrap();
    assert_eq!(
        next_business(&mut target).await.unwrap().frame_type,
        FrameType::Req
    );
    target.disconnect.cancel();
    tokio::time::timeout(Duration::from_secs(1), async {
        while hub.get_peer("target").await.is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let new = tokio::time::timeout(
        Duration::from_millis(400),
        connect_pipe(
            &hub,
            ConnectOpts::reliable("target", "new", TransportKind::Lan),
        ),
    )
    .await
    .expect("offline notification must not delay HELLO_ACK for a new session");
    assert!(!new.ack.resumed);
    slow.resume_writes();
    let _ = next_business(&mut slow).await.unwrap();
    assert!(next_business(&mut slow).await.unwrap().is_error());
    hub.shutdown();
}
