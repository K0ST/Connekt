// Two independent in-memory LAN connections exercising the production frame
// codec and Hub. This does not claim to measure two physical Wi-Fi radios.
mod common;

use bytes::Bytes;
use common::{
    connect_pipe, next_business, next_business_timeout, next_non_peerlist_timeout, route_header,
    start_handshake_with_opts, wait_suspended, ConnectOpts, PipeHandle,
};
use connekt_hub::protocol::{
    read_frame, write_frame, Frame, FrameType, TransportKind, CAP_PARALLEL_LINKS,
    CAP_RELIABLE_FAILOVER, DEFAULT_MAX_PAYLOAD_LEN, PEER_PC,
};
use connekt_hub::{ConnektHub, HubConfig, HubEvent};
use serde_json::{json, Value};
use std::time::Duration;

fn primary() -> ConnectOpts<'static> {
    ConnectOpts {
        hello_fields: Some(json!({"caps": [CAP_RELIABLE_FAILOVER, CAP_PARALLEL_LINKS]})),
        ..ConnectOpts::reliable("p", "session", TransportKind::Lan)
    }
}

fn secondary(hub_id: &str) -> ConnectOpts<'static> {
    ConnectOpts {
        hello_fields: Some(json!({
            "caps": [CAP_RELIABLE_FAILOVER, CAP_PARALLEL_LINKS],
            "path_id": "secondary",
            "join_hub_id": hub_id
        })),
        ..primary()
    }
}

async fn rejected(hub: &ConnektHub, opts: ConnectOpts<'_>) {
    let (mut stream, ..) = start_handshake_with_opts(hub, opts).await;
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        read_frame(&mut stream, DEFAULT_MAX_PAYLOAD_LEN),
    )
    .await
    .expect("invalid join must close promptly");
    assert!(!matches!(result, Ok(Some(_))), "unexpected ACK: {result:?}");
}

async fn request(hub: &ConnektHub, pipe: &mut PipeHandle, seq: u64) {
    let exchange = async {
        let req = next_business(pipe).await.expect("request on intended path");
        assert_eq!(req.frame_type, FrameType::Req);
        assert_eq!(req.seq, seq);
        write_frame(&mut pipe.stream, &Frame::ack(seq))
            .await
            .unwrap();
        let response = Frame::with_json_header(
            FrameType::Resp,
            &route_header("p", PEER_PC, "echo"),
            req.payload,
        )
        .unwrap()
        .with_req_id(req.req_id)
        .with_seq(seq);
        write_frame(&mut pipe.stream, &response).await.unwrap();
    };
    let (answer, ()) = tokio::join!(
        hub.request_to("p", "echo", "payload", Duration::from_secs(1)),
        exchange
    );
    assert_eq!(answer.unwrap(), Bytes::from_static(b"payload"));
}

async fn ping(pipe: &mut PipeHandle) {
    write_frame(&mut pipe.stream, &Frame::new(FrameType::Ping))
        .await
        .unwrap();
    let pong = next_non_peerlist_timeout(pipe, Duration::from_millis(500))
        .await
        .unwrap();
    assert_eq!(pong.frame_type, FrameType::Pong);
}

#[tokio::test]
async fn secondary_lan_is_independent_and_only_the_last_close_starts_grace() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut events = hub.subscribe_events();
    let mut a = connect_pipe(&hub, primary()).await;
    assert!(a.ack.caps.iter().any(|c| c == CAP_PARALLEL_LINKS));
    let mut opts = secondary(&a.ack.hub_id);
    opts.hello_fields.as_mut().unwrap()["app_name"] = json!("Changed");
    let mut b = connect_pipe(&hub, opts).await;
    assert_eq!(hub.list_peers().await[0].app_name, "App p");
    assert!(b.ack.resumed);
    assert!(b.ack.caps.iter().any(|c| c == CAP_PARALLEL_LINKS));
    ping(&mut b).await;
    assert_eq!(hub.list_peers().await[0].transports, [TransportKind::Lan]);
    b.disconnect.cancel();
    request(&hub, &mut a, 1).await;
    let mut b = connect_pipe(&hub, secondary(&a.ack.hub_id)).await;
    ping(&mut b).await;
    a.disconnect.cancel();
    request(&hub, &mut b, 2).await;

    // Restoring the default LAN must not displace the healthy promoted path.
    let mut a = connect_pipe(&hub, primary()).await;
    assert!(a.ack.resumed);
    ping(&mut a).await;
    request(&hub, &mut b, 3).await;
    b.disconnect.cancel();
    request(&hub, &mut a, 4).await;
    let mut online = 0;
    while let Ok(event) = events.try_recv() {
        match event {
            HubEvent::PeerOnline(_) => online += 1,
            HubEvent::PeerUpdated(info) => assert!(!info.transports.is_empty()),
            HubEvent::PeerOffline { .. } => panic!("live sibling must keep session online"),
            _ => {}
        }
    }
    assert_eq!(online, 1);
    a.disconnect.cancel();
    wait_suspended(&hub, "p").await;
    let mut resumed = connect_pipe(&hub, primary()).await;
    assert!(resumed.ack.resumed);
    request(&hub, &mut resumed, 5).await;
    hub.shutdown();
}

#[tokio::test]
async fn same_slot_replacement_keeps_rank_and_only_replays_when_active_changes() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut a = connect_pipe(&hub, primary()).await;
    let b = connect_pipe(&hub, secondary(&a.ack.hub_id)).await;
    hub.send_to("p", "data", "pending").await.unwrap();
    assert_eq!(next_business(&mut a).await.unwrap().seq, 1);

    // Replacing the spare must neither replay on the primary nor create a third LAN.
    let mut next_b = connect_pipe(&hub, secondary(&a.ack.hub_id)).await;
    ping(&mut next_b).await;
    b.disconnect.cancel();
    assert!(next_business_timeout(&mut a, Duration::from_millis(40))
        .await
        .is_none());

    // Replace A while a write is blocked. The new A must inherit its priority.
    a.pause_writes();
    hub.send_to("p", "data", "second").await.unwrap();
    tokio::time::sleep(Duration::from_millis(10)).await;
    let mut next_a = connect_pipe(&hub, primary()).await;
    a.disconnect.cancel();
    for (seq, payload) in [(1, "pending"), (2, "second")] {
        let frame = next_business(&mut next_a).await.unwrap();
        assert_eq!(frame.seq, seq);
        assert_eq!(frame.payload.as_ref(), payload.as_bytes());
    }
    assert!(
        next_business_timeout(&mut next_b, Duration::from_millis(40))
            .await
            .is_none()
    );
    next_a.disconnect.cancel();
    let replay = next_business(&mut next_b).await.unwrap();
    assert_eq!(replay.seq, 1);
    assert_eq!(next_business(&mut next_b).await.unwrap().seq, 2);
    hub.shutdown();
}

#[tokio::test]
async fn stalled_primary_replays_on_the_other_lan_without_losing_the_peer() {
    let hub = ConnektHub::builder()
        .with_config(HubConfig {
            ack_stall_timeout: Duration::from_millis(120),
            ..HubConfig::default()
        })
        .start()
        .await
        .unwrap();
    let a = connect_pipe(
        &hub,
        ConnectOpts {
            blackhole_after: Some(0),
            ..primary()
        },
    )
    .await;
    let mut b = connect_pipe(&hub, secondary(&a.ack.hub_id)).await;
    ping(&mut b).await;
    hub.send_to("p", "data", "lost").await.unwrap();
    let frame = next_business_timeout(&mut b, Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(a.blackholed.load(std::sync::atomic::Ordering::Acquire), 1);
    assert_eq!(frame.seq, 1);
    assert_eq!(frame.payload, Bytes::from_static(b"lost"));
    assert_eq!(hub.list_peers().await[0].transports, [TransportKind::Lan]);
    hub.shutdown();
}

#[tokio::test]
async fn an_unnegotiated_or_malformed_join_cannot_replace_a_live_lan_peer() {
    let hub = ConnektHub::builder().start().await.unwrap();
    rejected(&hub, secondary("unknown")).await;
    assert_eq!(hub.peer_count().await, 0);
    let mut a = connect_pipe(&hub, primary()).await;
    let id = &a.ack.hub_id;
    for fields in [
        json!({"session_id":"stale"}),
        json!({"session_id":""}),
        json!({"app_id":"wrong-product"}),
        json!({"peer_id":"stranger"}),
        json!({"device_id":"another-device"}),
        json!({"package_name":"another.package"}),
        json!({"join_hub_id":"another-hub"}),
        json!({"join_hub_id":null}),
        json!({"path_id":null}),
        json!({"path_id":"third"}),
        json!({"path_id":""}),
        json!({"path_id":2}),
        json!({"transport":"adb"}),
        json!({"caps":[CAP_RELIABLE_FAILOVER]}),
        json!({"caps":[CAP_PARALLEL_LINKS]}),
    ] {
        let mut opts = secondary(id);
        opts.hello_fields
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        rejected(&hub, opts).await;
    }
    for omitted in ["join_hub_id", "path_id"] {
        let mut opts = secondary(id);
        opts.hello_fields
            .as_mut()
            .and_then(Value::as_object_mut)
            .unwrap()
            .remove(omitted);
        rejected(&hub, opts).await;
    }
    rejected(
        &hub,
        ConnectOpts {
            transport: TransportKind::Adb,
            ..secondary(id)
        },
    )
    .await;
    assert_eq!(hub.peer_count().await, 1);
    request(&hub, &mut a, 1).await;

    let mut legacy = connect_pipe(
        &hub,
        ConnectOpts::reliable("older", "session", TransportKind::Lan),
    )
    .await;
    assert!(!legacy.ack.caps.iter().any(|c| c == CAP_PARALLEL_LINKS));
    rejected(
        &hub,
        ConnectOpts {
            peer_id: "older",
            ..secondary(&legacy.ack.hub_id)
        },
    )
    .await;
    hub.send_to("older", "data", "intact").await.unwrap();
    assert_eq!(next_business(&mut legacy).await.unwrap().payload, "intact");
    hub.shutdown();
}

#[tokio::test]
async fn default_lan_resume_cannot_change_a_parallel_sessions_identity() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut a = connect_pipe(&hub, primary()).await;
    let mut b = connect_pipe(&hub, secondary(&a.ack.hub_id)).await;
    ping(&mut b).await;

    // Neither a normal replacement nor a deliberate capability downgrade may
    // change which device or app the remaining connection belongs to.
    let wrong_device = || {
        let mut opts = primary();
        opts.hello_fields.as_mut().unwrap()["device_id"] = json!("another-device");
        opts
    };
    let wrong_package = || ConnectOpts {
        hello_fields: Some(json!({"package_name":"another.package"})),
        ..ConnectOpts::reliable("p", "session", TransportKind::Lan)
    };
    rejected(&hub, wrong_device()).await;
    rejected(&hub, wrong_package()).await;
    request(&hub, &mut a, 1).await;
    a.disconnect.cancel();
    request(&hub, &mut b, 2).await;
    rejected(&hub, wrong_device()).await;
    rejected(&hub, wrong_package()).await;
    let peers = hub.list_peers().await;
    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].device_id, "dev-p");
    assert_eq!(peers[0].package_name, "com.test.p");
    request(&hub, &mut b, 3).await;

    b.disconnect.cancel();
    wait_suspended(&hub, "p").await;
    rejected(&hub, wrong_device()).await;
    let mut resumed = connect_pipe(&hub, primary()).await;
    assert!(resumed.ack.resumed);
    request(&hub, &mut resumed, 4).await;
    hub.shutdown();
}

#[tokio::test]
async fn older_reliable_sessions_keep_their_default_lan_resume_behavior() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let options = || ConnectOpts::reliable("p", "session", TransportKind::Lan);
    let _original = connect_pipe(&hub, options()).await;
    let mut replacement = connect_pipe(
        &hub,
        ConnectOpts {
            hello_fields: Some(
                json!({"device_id":"updated-device","package_name":"updated.package"}),
            ),
            ..options()
        },
    )
    .await;
    assert!(replacement.ack.resumed);
    assert_eq!(hub.list_peers().await[0].device_id, "updated-device");
    request(&hub, &mut replacement, 1).await;
    hub.shutdown();
}

#[tokio::test]
async fn usb_preempts_both_lan_paths_and_restores_the_earlier_one() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let usb = connect_pipe(
        &hub,
        ConnectOpts {
            transport: TransportKind::Adb,
            ..primary()
        },
    )
    .await;
    let mut a = connect_pipe(&hub, primary()).await;
    let mut b = connect_pipe(&hub, secondary(&usb.ack.hub_id)).await;
    ping(&mut b).await;
    let peers = hub.list_peers().await;
    assert_eq!(
        peers[0].transports,
        [TransportKind::Adb, TransportKind::Lan]
    );
    assert_eq!(peers[0].active_transport, TransportKind::Adb);
    usb.disconnect.cancel();
    request(&hub, &mut a, 1).await;
    a.disconnect.cancel();
    request(&hub, &mut b, 2).await;
    hub.shutdown();
}
