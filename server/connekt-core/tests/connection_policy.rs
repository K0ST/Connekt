mod common;

use bytes::Bytes;
use common::{
    connect_pipe, next_business, next_business_timeout, route_header, start_handshake_with_opts,
    wait_suspended, ConnectOpts, PipeHandle,
};
use connekt_hub::protocol::{
    read_frame, write_frame, Frame, FrameType, RouteHeader, TransportKind, CAP_CONNECTION_POLICY,
    CAP_PARALLEL_LINKS, CAP_RELIABLE_FAILOVER, DEFAULT_MAX_PAYLOAD_LEN,
};
use connekt_hub::{
    ConnectionInfo, ConnectionPolicy, ConnektError, ConnektHub, ErrorCode, PairingConfig,
    PairingMethod, PairingMode, TransportPath,
};
use serde_json::{json, Value};
use std::time::Duration;
use TransportKind::{Adb, Lan, Usbmux};

fn policy(allow: &[&str], prefer: &[&str]) -> ConnectionPolicy {
    serde_json::from_value(json!({"allow": allow, "prefer": prefer})).unwrap()
}

fn client<'a>(
    id: &'a str,
    transport: TransportKind,
    policy: Option<&ConnectionPolicy>,
) -> ConnectOpts<'a> {
    let mut hello =
        json!({"caps": [CAP_RELIABLE_FAILOVER, CAP_PARALLEL_LINKS, CAP_CONNECTION_POLICY]});
    if let Some(p) = policy {
        hello["connection"] = json!(p);
    }
    ConnectOpts {
        hello_fields: Some(hello),
        ..ConnectOpts::reliable(id, "s", transport)
    }
}

async fn denied(hub: &ConnektHub, opts: ConnectOpts<'_>, reason: &str) {
    let (mut stream, ..) = start_handshake_with_opts(hub, opts).await;
    let ack = tokio::time::timeout(
        Duration::from_secs(1),
        read_frame(&mut stream, DEFAULT_MAX_PAYLOAD_LEN),
    )
    .await
    .unwrap()
    .unwrap()
    .expect("policy error");
    assert_eq!(ack.frame_type, FrameType::HelloAck);
    let value: Value = ack.parse_header().unwrap();
    assert_eq!(value["connection_error"], reason);
    assert_eq!(value["caps"], json!([CAP_CONNECTION_POLICY]));
    assert!(value.get("resumed").is_none());
    assert!(value.get("connection").is_none());
}

async fn state(hub: &ConnektHub, active: TransportKind, count: usize) -> ConnectionInfo {
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if let Some(info) = hub
                .list_peers()
                .await
                .into_iter()
                .find(|p| p.peer_id == "p")
            {
                if info.connection.active.as_ref() == Some(&active)
                    && info.connection.standby.len() == count
                {
                    assert_eq!(info.active_transport, active);
                    assert_eq!(info.connection.status, "connected");
                    return info.connection;
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("expected active and standby set")
}

#[tokio::test]
async fn invalid_policy_never_starts_or_silently_falls_back() {
    let hub = ConnektHub::builder().start().await.unwrap();
    for invalid in [
        json!(null),
        json!({}),
        json!([["usb"]]),
        json!([["usb", "lan"], ["lan"]]),
        json!({"allow": []}),
        json!({"allow": ["wifi"]}),
        json!({"allow":["usb","usb"]}),
        json!({"allow":["lan"], "prefer":["usb"]}),
        json!({"allow":["lan"], "prefer":["lan","lan"]}),
        json!({"allow":["usb"], "extra":true}),
        json!({"allow":"usb"}),
        json!({"allow":["lan"], "prefer":null}),
    ] {
        if let Ok(parsed) = serde_json::from_value::<ConnectionPolicy>(invalid.clone()) {
            assert!(matches!(
                parsed.validate(),
                Err(ConnektError::InvalidArgument(_))
            ));
        }
        let mut opts = client("p", Adb, None);
        opts.hello_fields.as_mut().unwrap()["connection"] = invalid;
        denied(&hub, opts, "INVALID_CONNECTION_POLICY").await;
        assert_eq!(hub.peer_count().await, 0);
    }
    assert!(matches!(
        ConnektHub::builder().with_transports([]).start().await,
        Err(ConnektError::InvalidArgument(_))
    ));
    assert!(matches!(
        ConnektHub::builder()
            .with_transports([TransportPath::Usb, TransportPath::Usb])
            .start()
            .await,
        Err(ConnektError::InvalidArgument(_))
    ));
    assert!(matches!(
        ConnektHub::builder()
            .with_transports([TransportPath::Usb])
            .with_pairing(PairingConfig::default())
            .start()
            .await,
        Err(ConnektError::InvalidArgument(_))
    ));
    assert!(matches!(
        ConnektHub::builder()
            .with_transports([TransportPath::Lan])
            .with_pairing(PairingConfig {
                methods: Some(vec![PairingMethod::Usb]),
                ..Default::default()
            })
            .start()
            .await,
        Err(ConnektError::InvalidArgument(_))
    ));
    assert!(matches!(
        ConnektHub::builder()
            .with_pairing(PairingConfig {
                methods: Some(vec![PairingMethod::Code, PairingMethod::Code]),
                ..Default::default()
            })
            .start()
            .await,
        Err(ConnektError::InvalidArgument(_))
    ));
    hub.shutdown();
}

#[tokio::test]
async fn intersection_must_match_the_actual_transport_and_verified_wire() {
    let wired = policy(&["usb"], &[]);
    let lan = policy(&["lan"], &[]);
    let hub = ConnektHub::builder()
        .with_transports([TransportPath::Usb])
        // A blocked listener must not even try to bind its address.
        .with_lan_ws(connekt_hub::LanWsConfig {
            listen_addr: "invalid address".into(),
            ..Default::default()
        })
        .start()
        .await
        .unwrap();
    assert!(hub.transport_names().is_empty());
    denied(&hub, client("p", Lan, Some(&lan)), "NO_COMMON_TRANSPORT").await;
    for kind in [
        Lan,
        TransportKind::Relay,
        TransportKind::Custom("usb".into()),
    ] {
        let mut opts = client("p", kind, None);
        opts.hello_fields.as_mut().unwrap()["transport"] = json!("adb");
        denied(&hub, opts, "TRANSPORT_NOT_ALLOWED").await;
    }
    for kind in [Adb, TransportKind::Aoa, Usbmux] {
        let mut opts = client("p", kind, None);
        opts.unverified_usb = true;
        opts.hello_fields.as_mut().unwrap()["wired_usb"] = json!(true);
        denied(&hub, opts, "USB_NOT_VERIFIED").await;
    }
    assert_eq!(hub.peer_count().await, 0);
    let a = connect_pipe(&hub, client("p", Adb, None)).await;
    assert_eq!(a.ack_json["wired_usb"], true);
    assert_eq!(a.ack_json["connection"], json!(wired));
    assert_eq!(state(&hub, Adb, 0).await.blocked, ["lan"]);
    assert!(a.ack.lan_urls.is_empty());
    hub.shutdown();
}

#[tokio::test]
async fn hub_preference_beats_client_and_replay_tracks_the_actual_writer() {
    let mobile = policy(&["usb", "lan"], &["usb"]);
    let hub = ConnektHub::builder()
        .with_transports([TransportPath::Lan, TransportPath::Usb])
        .start()
        .await
        .unwrap();
    let mut usb = connect_pipe(&hub, client("p", Adb, Some(&mobile))).await;
    assert_eq!(
        usb.ack_json["connection"],
        json!({"allow":["usb","lan"],"prefer":["lan","usb"]})
    );
    assert_eq!(state(&hub, Adb, 0).await.reason, "connected");
    let mut lan = connect_pipe(&hub, client("p", Lan, Some(&mobile))).await;
    assert!(lan.ack.resumed);
    assert!(lan.ack_json.get("wired_usb").is_none());
    let chosen = state(&hub, Lan, 1).await;
    assert_eq!(chosen.reason, "preferred_available");
    assert_eq!(chosen.standby, [Adb]);
    hub.send_to("p", "ch", "message").await.unwrap();
    let frame = next_business(&mut lan).await.unwrap();
    assert_eq!(frame.seq, 1);
    assert_eq!(frame.payload, "message");
    assert!(next_business_timeout(&mut usb, Duration::from_millis(35))
        .await
        .is_none());
    lan.disconnect.cancel();
    assert_eq!(state(&hub, Adb, 0).await.reason, "active_lost");
    assert_eq!(next_business(&mut usb).await.unwrap().payload, "message");
    let mut restored = connect_pipe(&hub, client("p", Lan, Some(&mobile))).await;
    assert_eq!(state(&hub, Lan, 1).await.reason, "preferred_available");
    assert_eq!(next_business(&mut restored).await.unwrap().seq, 1);
    hub.shutdown();
}

#[tokio::test]
async fn client_preference_same_kind_standby_and_usb_trust_are_independent() {
    let mobile = policy(&["lan", "usb"], &["lan"]);
    let hub = ConnektHub::builder().start().await.unwrap();
    let usb = connect_pipe(&hub, client("p", Usbmux, Some(&mobile))).await;
    let lan = connect_pipe(&hub, client("p", Lan, Some(&mobile))).await;
    let mut extra = client("p", Lan, Some(&mobile));
    let hello = extra.hello_fields.as_mut().unwrap();
    hello["path_id"] = json!("secondary");
    hello["join_hub_id"] = json!(usb.ack.hub_id);
    let _second = connect_pipe(&hub, extra).await;
    assert_eq!(state(&hub, Lan, 2).await.standby, [Lan, Usbmux]);
    assert_eq!(hub.list_peers().await[0].transports.len(), 2);
    let (mut stream, ..) = start_handshake_with_opts(
        &hub,
        ConnectOpts {
            session_id: "forged",
            ..client("p", Lan, Some(&mobile))
        },
    )
    .await;
    assert!(!matches!(
        tokio::time::timeout(
            Duration::from_secs(1),
            read_frame(&mut stream, DEFAULT_MAX_PAYLOAD_LEN)
        )
        .await
        .expect("forged handshake should close"),
        Ok(Some(_))
    ));
    lan.disconnect.cancel();
    let active = state(&hub, Lan, 1).await;
    assert_eq!(active.reason, "active_lost");
    assert_eq!(active.standby, [Usbmux]);
    hub.shutdown();
}

#[tokio::test]
async fn reconnect_cannot_drop_limits_or_replay_data_over_a_blocked_path() {
    let wired = policy(&["usb"], &[]);
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut a = connect_pipe(&hub, client("p", Adb, Some(&wired))).await;
    hub.send_to("p", "ch", "private").await.unwrap();
    assert_eq!(next_business(&mut a).await.unwrap().seq, 1);
    denied(&hub, client("p", Lan, None), "POLICY_MISMATCH").await;
    let mut changed = client("p", Adb, Some(&wired));
    changed.hello_fields.as_mut().unwrap()["device_id"] = json!("another");
    denied(&hub, changed, "POLICY_MISMATCH").await;
    let mut spoof = client("p", Adb, None);
    spoof.session_id = "fresh";
    spoof.unverified_usb = true;
    denied(&hub, spoof, "USB_NOT_VERIFIED").await;
    assert_eq!(state(&hub, Adb, 0).await.reason, "connected");
    a.disconnect.cancel();
    wait_suspended(&hub, "p").await;
    denied(
        &hub,
        client("p", Lan, Some(&wired)),
        "TRANSPORT_NOT_ALLOWED",
    )
    .await;
    denied(&hub, client("p", Adb, None), "POLICY_MISMATCH").await;
    let waiting = &hub.list_peers().await[0].connection;
    assert_eq!(waiting.status, "recovering");
    assert_eq!(waiting.reason, "all_links_lost");
    assert_eq!(waiting.active, None);
    assert_eq!(waiting.blocked, ["lan"]);
    let mut resume = connect_pipe(&hub, client("p", Adb, Some(&wired))).await;
    assert!(resume.ack.resumed);
    assert_eq!(state(&hub, Adb, 0).await.reason, "resumed");
    let frame = next_business(&mut resume).await.unwrap();
    assert_eq!(frame.seq, 1);
    assert_eq!(frame.payload, "private");
    hub.shutdown();
}

async fn send(pipe: &mut PipeHandle, kind: FrameType, dst: &str, seq: u64) {
    let mut frame = Frame::with_json_header(
        kind,
        &route_header("fake", dst, "ch"),
        Bytes::from_static(b"content"),
    )
    .unwrap()
    .with_seq(seq);
    if kind == FrameType::Req {
        frame = frame.with_req_id(42)
    }
    if kind == FrameType::StreamOpen {
        frame = frame.with_stream_id(1)
    }
    write_frame(&mut pipe.stream, &frame).await.unwrap();
}

#[tokio::test]
async fn relay_checks_both_legs_even_when_the_other_client_is_currently_wired() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let wired = policy(&["usb"], &[]);
    let both = policy(&["usb", "lan"], &[]);
    let mut src = connect_pipe(&hub, client("p", Adb, Some(&wired))).await;
    let mut allowed = connect_pipe(&hub, client("safe", Adb, Some(&wired))).await;
    let mut other = connect_pipe(&hub, client("unsafe", Adb, Some(&both))).await;
    send(&mut src, FrameType::Req, "unsafe", 1).await;
    let response = next_business(&mut src).await.unwrap();
    assert_eq!(response.req_id, 42);
    let header: RouteHeader = response.parse_header().unwrap();
    assert_eq!(header.err_code, Some(ErrorCode::InvalidRequest));
    assert!(header.err_msg.unwrap().starts_with("POLICY_MISMATCH"));
    send(&mut src, FrameType::StreamOpen, "unsafe", 2).await;
    let close = next_business(&mut src).await.unwrap();
    assert_eq!(close.frame_type, FrameType::StreamClose);
    assert_eq!(
        close.parse_header::<RouteHeader>().unwrap().err_code,
        Some(ErrorCode::InvalidRequest)
    );
    send(&mut src, FrameType::Data, "unsafe", 3).await;
    send(&mut src, FrameType::Data, "*", 4).await;
    assert_eq!(
        next_business(&mut allowed).await.unwrap().payload,
        "content"
    );
    let mut group = route_header("fake", "", "ch");
    group.dsts = vec!["safe".into(), "unsafe".into()];
    let multicast = Frame::with_json_header(FrameType::Data, &group, "group")
        .unwrap()
        .with_seq(5);
    write_frame(&mut src.stream, &multicast).await.unwrap();
    let forwarded = next_business(&mut allowed).await.unwrap();
    assert_eq!(forwarded.payload, "group");
    assert_eq!(
        forwarded.parse_header::<RouteHeader>().unwrap().dsts,
        ["safe"]
    );
    assert!(next_business_timeout(&mut other, Duration::from_millis(50))
        .await
        .is_none());
    hub.shutdown();
}

#[tokio::test]
async fn old_browser_and_unconfigured_native_keep_their_original_handshake() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let legacy = connect_pipe(&hub, ConnectOpts::legacy("web", Lan)).await;
    assert!(legacy.ack.caps.is_empty());
    assert!(legacy.ack_json.get("connection").is_none());
    let modern = connect_pipe(&hub, client("p", Lan, None)).await;
    assert!(modern.ack.caps.iter().any(|c| c == CAP_CONNECTION_POLICY));
    assert!(modern.ack_json.get("connection").is_none());
    let mut usb = client("p", Adb, None);
    usb.unverified_usb = true;
    let original = connect_pipe(&hub, usb).await;
    assert!(original.ack_json.get("wired_usb").is_none());
    assert_eq!(state(&hub, Adb, 1).await.standby, [Lan]);
    hub.shutdown();
}

#[tokio::test]
async fn lan_only_hub_filters_usb_and_accepts_browsers_and_narrowed_mobile_preferences() {
    let hub = ConnektHub::builder()
        // This test exercises policy negotiation on an explicitly unpaired listener.
        // The paired LAN path is covered by hub::pairing_tests.
        .with_transports([TransportPath::Lan])
        .with_pairing(PairingConfig {
            mode: PairingMode::Optional,
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .with_adb(Default::default())
        .with_usbmux(Default::default())
        .start()
        .await
        .unwrap();
    assert!(hub.transport_names().is_empty());
    let browser = connect_pipe(&hub, ConnectOpts::legacy("web", Lan)).await;
    assert!(browser.ack.caps.is_empty());
    assert!(browser.ack_json.get("connection").is_none());
    let mobile = policy(&["usb", "lan"], &["usb"]);
    denied(
        &hub,
        client("p", Adb, Some(&mobile)),
        "TRANSPORT_NOT_ALLOWED",
    )
    .await;
    let mut phone = connect_pipe(&hub, client("p", Lan, Some(&mobile))).await;
    assert_eq!(
        phone.ack_json["connection"],
        json!({"allow":["lan"],"prefer":[]})
    );
    assert_eq!(state(&hub, Lan, 0).await.blocked, ["usb"]);
    // Altering a requested preference would not change the intersection, but
    // still changes the original agreement and is forbidden on a resume.
    let changed = policy(&["usb", "lan"], &[]);
    denied(&hub, client("p", Lan, Some(&changed)), "POLICY_MISMATCH").await;
    hub.send_to("p", "ch", "unchanged").await.unwrap();
    assert_eq!(
        next_business(&mut phone).await.unwrap().payload,
        "unchanged"
    );
    hub.shutdown();
}

#[tokio::test]
async fn a_listener_name_is_not_a_transport_declaration() {
    struct Unknown;
    #[async_trait::async_trait]
    impl connekt_hub::Transport for Unknown {
        fn name(&self) -> &str {
            "adb"
        }
        async fn prepare(&mut self) -> connekt_hub::Result<Option<(std::net::SocketAddr, String)>> {
            panic!("a same-named listener must not bypass a policy");
        }
        async fn run(
            self: Box<Self>,
            _: tokio::sync::mpsc::Sender<connekt_hub::InboundConnection>,
            _: tokio_util::sync::CancellationToken,
        ) -> connekt_hub::Result<()> {
            unreachable!()
        }
    }
    let err = ConnektHub::builder()
        .with_transports([TransportPath::Usb])
        .with_transport(Unknown)
        .start()
        .await
        .err()
        .expect("undeclared transport with with_transports() must fail");
    assert!(
        matches!(err, ConnektError::InvalidArgument(_)),
        "expected InvalidArgument, got {err:?}"
    );
}

#[tokio::test]
async fn a_hub_request_can_be_answered_after_handover_in_the_same_session() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let both = policy(&["lan", "usb"], &["usb", "lan"]);
    let mut original = connect_pipe(&hub, client("p", Lan, Some(&both))).await;
    let request = hub.request_to("p", "check", "query", Duration::from_secs(2));
    tokio::pin!(request);
    let req = tokio::select! {
        result = &mut request => panic!("unexpected response {result:?}"),
        f = next_business(&mut original) => f.unwrap(),
    };
    let mut usb = connect_pipe(&hub, client("p", Adb, Some(&both))).await;
    assert!(usb.ack.resumed);
    assert_eq!(next_business(&mut usb).await.unwrap().req_id, req.req_id);
    let reply = Frame::with_json_header(FrameType::Resp, &route_header("p", "pc", "check"), "ok")
        .unwrap()
        .with_req_id(req.req_id)
        .with_seq(1);
    write_frame(&mut usb.stream, &reply).await.unwrap();
    assert_eq!(request.await.unwrap(), "ok");
    hub.shutdown();
}

#[tokio::test]
async fn a_second_legacy_link_cannot_answer_a_hub_request_for_the_original_link() {
    let hub = ConnektHub::builder().start().await.unwrap();
    let mut original = connect_pipe(&hub, ConnectOpts::legacy("p", Lan)).await;
    let request = hub.request_to("p", "check", "query", Duration::from_secs(2));
    tokio::pin!(request);
    let req = tokio::select! {
        result = &mut request => panic!("unexpected response {result:?}"),
        f = next_business(&mut original) => f.unwrap(),
    };
    let mut other = connect_pipe(&hub, ConnectOpts::legacy("p", Adb)).await;
    state(&hub, Adb, 1).await;
    let reply = |body: &'static str| {
        Frame::with_json_header(FrameType::Resp, &route_header("p", "pc", "check"), body)
            .unwrap()
            .with_req_id(req.req_id)
    };
    write_frame(&mut other.stream, &reply("forged"))
        .await
        .unwrap();
    // Wait for the Hub to process the forged reply before sending the real one.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    hub.on_message("barrier", move |_| tx.send(()).unwrap())
        .await;
    let barrier =
        Frame::with_json_header(FrameType::Data, &route_header("", "pc", "barrier"), "").unwrap();
    write_frame(&mut other.stream, &barrier).await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    write_frame(&mut original.stream, &reply("original"))
        .await
        .unwrap();
    assert_eq!(request.await.unwrap(), "original");

    // The reverse direction must also stay on the original connection, even
    // though USB has since become the preferred path for new Hub requests.
    hub.on_request("check", |_| async { Ok("private".into()) })
        .await;
    let query = Frame::with_json_header(FrameType::Req, &route_header("p", "pc", "check"), "")
        .unwrap()
        .with_req_id(12);
    write_frame(&mut original.stream, &query).await.unwrap();
    let answer = next_business_timeout(&mut original, Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(answer.req_id, 12);
    assert_eq!(answer.payload, "private");
    assert!(next_business_timeout(&mut other, Duration::from_millis(35))
        .await
        .is_none());
    hub.shutdown();
}

#[tokio::test]
async fn a_second_legacy_link_cannot_inject_data_or_close_an_open_stream() {
    // Legacy links don't share a reliable session even if they use the same id.
    let hub = ConnektHub::builder()
        .with_transports([TransportPath::Usb, TransportPath::Lan])
        .start()
        .await
        .unwrap();
    let mut source = connect_pipe(&hub, ConnectOpts::legacy("p", Lan)).await;
    let mut receiver = connect_pipe(&hub, client("sink", Lan, None)).await;
    let open = Frame::with_json_header(
        FrameType::StreamOpen,
        &route_header("", "sink", "stream"),
        "",
    )
    .unwrap()
    .with_stream_id(1);
    write_frame(&mut source.stream, &open).await.unwrap();
    assert_eq!(
        next_business(&mut receiver).await.unwrap().frame_type,
        FrameType::StreamOpen
    );

    let mut other = connect_pipe(&hub, ConnectOpts::legacy("p", Adb)).await;
    state(&hub, Adb, 1).await;
    let chunk = |body: &'static str| Frame {
        payload: body.into(),
        ..Frame::new(FrameType::StreamChunk).with_stream_id(1)
    };
    let close = Frame::new(FrameType::StreamClose).with_stream_id(1);
    write_frame(&mut other.stream, &chunk("forged"))
        .await
        .unwrap();
    write_frame(&mut other.stream, &close).await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    hub.on_message("barrier", move |_| tx.send(()).unwrap())
        .await;
    let barrier =
        Frame::with_json_header(FrameType::Data, &route_header("", "pc", "barrier"), "").unwrap();
    write_frame(&mut other.stream, &barrier).await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(hub.active_stream_count().await, 1);
    write_frame(&mut source.stream, &chunk("original"))
        .await
        .unwrap();
    write_frame(&mut source.stream, &close).await.unwrap();
    assert_eq!(
        next_business(&mut receiver).await.unwrap().payload,
        "original"
    );
    assert_eq!(
        next_business(&mut receiver).await.unwrap().frame_type,
        FrameType::StreamClose
    );
    hub.shutdown();
}

#[tokio::test]
async fn android_usb_mode_limits_only_android_and_preserves_ios() {
    use connekt_hub::{AdbConfig, AndroidUsbConfig, AndroidUsbMode};
    use TransportKind::Aoa;
    for (mode, accepted, rejected) in [
        (AndroidUsbMode::Adb, Adb, Aoa),
        (AndroidUsbMode::Aoa, Aoa, Adb),
    ] {
        let hub = ConnektHub::builder()
            .with_adb(AdbConfig {
                adb_server_addr: "127.0.0.1:1".into(),
                auto_start_server: false,
                ..Default::default()
            })
            .with_android_usb(AndroidUsbConfig {
                mode,
                ..Default::default()
            })
            .with_transports([TransportPath::Usb])
            .start()
            .await
            .unwrap();
        assert_eq!(hub.aoa_enabled(), mode == AndroidUsbMode::Aoa);
        assert_eq!(
            hub.transport_names().contains(&"adb".to_string()),
            mode == AndroidUsbMode::Adb
        );
        denied(
            &hub,
            client("blocked", rejected, None),
            "TRANSPORT_NOT_ALLOWED",
        )
        .await;
        let android = connect_pipe(&hub, client("android", accepted, None)).await;
        let ios = connect_pipe(&hub, client("ios", Usbmux, None)).await;
        assert_eq!(android.ack_json["wired_usb"], true);
        assert_eq!(ios.ack_json["wired_usb"], true);
        assert_eq!(hub.peer_count().await, 2);
        hub.shutdown();
    }
}

#[tokio::test]
async fn lan_only_disables_android_accessory_operations() {
    assert!(matches!(
        ConnektHub::builder()
            .with_android_usb(Default::default())
            .with_transports([TransportPath::Lan])
            .start()
            .await,
        Err(ConnektError::InvalidArgument(_))
    ));
    let dir = tempfile::tempdir().unwrap();
    let hub = ConnektHub::configure()
        .with_transports([TransportPath::Lan])
        .with_pairing(PairingConfig {
            dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .start()
        .await
        .unwrap();
    assert!(hub.transport_names().is_empty());
    assert!(hub.android_usb_devices().await.unwrap().is_empty());
    assert!(matches!(
        hub.connect_android_usb("ignored").await,
        Err(ConnektError::InvalidArgument(_))
    ));
    hub.shutdown();
    assert!(matches!(
        hub.android_usb_devices().await,
        Err(ConnektError::Closed)
    ));
}
