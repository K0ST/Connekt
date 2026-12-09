use bytes::Bytes;
use connekt_hub::protocol::{
    read_frame, write_frame, CAP_RELIABLE_FAILOVER, DEFAULT_MAX_PAYLOAD_LEN,
};
use connekt_hub::transport::{app_usb_base_port, into_stream_frame_connection};
use connekt_hub::{ConnectionMeta, ConnektHub, Frame, FrameType, TransportKind};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{duplex, DuplexStream};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

const WAIT: Duration = Duration::from_secs(2);

async fn hello(
    hub: &ConnektHub,
    app_id: Option<&str>,
    transport: TransportKind,
    reliable: bool,
) -> Option<(DuplexStream, Value)> {
    let (mut device, server) = duplex(8192);
    let mut header = json!({
        "peer_id": "same-peer", "device_id": "same-device",
        "package_name": "same-package", "transport": transport,
    });
    if let Some(id) = app_id {
        header["app_id"] = json!(id);
    }
    if reliable {
        header["session_id"] = json!("same-session");
        header["caps"] = json!([CAP_RELIABLE_FAILOVER]);
    }
    let meta = ConnectionMeta {
        adb_pairing: false,
        wired_usb: false,
        transport,
        serial: None,
        remote_addr: None,
    };
    hub.accept_connection(into_stream_frame_connection(
        server,
        meta,
        CancellationToken::new(),
        None,
    ))
    .await
    .unwrap();
    let frame = Frame::with_json_header(FrameType::Hello, &header, Bytes::new()).unwrap();
    write_frame(&mut device, &frame).await.unwrap();
    let ack = timeout(WAIT, read_frame(&mut device, DEFAULT_MAX_PAYLOAD_LEN))
        .await
        .unwrap()
        .unwrap()?;
    assert_eq!(ack.frame_type, FrameType::HelloAck);
    Some((device, ack.parse_header().unwrap()))
}

async fn next_payload(device: &mut DuplexStream) -> Bytes {
    timeout(WAIT, async {
        loop {
            let frame = read_frame(device, DEFAULT_MAX_PAYLOAD_LEN)
                .await
                .unwrap()
                .unwrap();
            if frame.frame_type == FrameType::Data {
                return frame.payload;
            }
        }
    })
    .await
    .unwrap()
}

#[test]
fn usb_port_defaults_are_stable_across_sdks() {
    assert_eq!(app_usb_base_port("  "), None);
    assert_eq!(app_usb_base_port(" alpha "), Some(49337));
    assert_eq!(app_usb_base_port("beta"), Some(36621));
    assert_eq!(app_usb_base_port("\u{793a}\u{4f8b}"), Some(20561));
}

#[tokio::test]
async fn unscoped_clients_keep_the_legacy_wire_format_and_cannot_enter_named_hubs() {
    for reliable in [true, false] {
        let default = ConnektHub::builder().start().await.unwrap();
        let named = ConnektHub::builder()
            .with_app_id(" alpha ")
            .start()
            .await
            .unwrap();
        assert_eq!(default.app_id(), "");
        assert_eq!(named.app_id(), "alpha");
        assert!(hello(&default, Some("alpha"), TransportKind::Lan, reliable)
            .await
            .is_none());
        assert_eq!(default.peer_count().await, 0);
        for id in [None, Some("  "), Some("Alpha")] {
            assert!(hello(&named, id, TransportKind::Lan, reliable)
                .await
                .is_none());
        }
        assert_eq!(named.peer_count().await, 0);
        let (_d, ack) = hello(&default, None, TransportKind::Lan, reliable)
            .await
            .unwrap();
        assert!(ack.get("app_id").is_none());
        let (_n, ack) = hello(&named, Some(" alpha "), TransportKind::Lan, reliable)
            .await
            .unwrap();
        assert_eq!(ack["app_id"], "alpha");
        default.shutdown_and_wait(WAIT).await;
        named.shutdown_and_wait(WAIT).await;
    }
}

#[tokio::test]
async fn mismatched_usb_cannot_replace_or_resume_lan_even_when_app_port_hashes_collide() {
    let (a, b) = ("app.208", "app.352");
    assert_eq!(app_usb_base_port(a), app_usb_base_port(b));
    let first = ConnektHub::builder().with_app_id(a).start().await.unwrap();
    let second = ConnektHub::builder().with_app_id(b).start().await.unwrap();
    let (mut lan, _) = hello(&first, Some(a), TransportKind::Lan, true)
        .await
        .unwrap();
    let (mut usb, _) = hello(&second, Some(b), TransportKind::Adb, true)
        .await
        .unwrap();
    for link in [TransportKind::Adb, TransportKind::Usbmux] {
        for reliable in [true, false] {
            assert!(hello(&first, Some(b), link.clone(), reliable)
                .await
                .is_none());
        }
    }
    assert!(hello(&second, Some(a), TransportKind::Lan, true)
        .await
        .is_none());
    assert_eq!(
        first.get_peer("same-peer").await.unwrap().transports,
        vec![TransportKind::Lan]
    );
    assert_eq!(first.broadcast("news", "one").await.unwrap(), 1);
    assert_eq!(second.broadcast("news", "two").await.unwrap(), 1);
    assert_eq!(next_payload(&mut lan).await, "one");
    assert_eq!(next_payload(&mut usb).await, "two");
    let (mut ios, ack) = hello(&first, Some(a), TransportKind::Usbmux, true)
        .await
        .unwrap();
    assert_eq!(ack["resumed"], true);
    assert_eq!(ack["app_id"], a);
    assert_eq!(first.send_to("same-peer", "news", "three").await.unwrap(), 1);
    // A newly attached USB link may first replay the unacknowledged "one".
    let mut data = next_payload(&mut ios).await;
    if data == "one" {
        data = next_payload(&mut ios).await;
    }
    assert_eq!(data, "three");
    first.shutdown_and_wait(WAIT).await;
    second.shutdown_and_wait(WAIT).await;
}
