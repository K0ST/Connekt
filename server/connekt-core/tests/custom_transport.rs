use connekt_hub::protocol::{read_frame, write_frame, Frame, FrameType, DEFAULT_MAX_PAYLOAD_LEN};
use connekt_hub::transport::{into_stream_frame_connection, StreamFrameReader, StreamFrameWriter};
use connekt_hub::{
    ConnectionMeta, ConnektHub, InboundConnection, Transport, TransportKind, TransportPath,
};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{duplex, DuplexStream},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;
struct Adapter {
    group: Option<&'static str>,
    name: &'static str,
    input: mpsc::Receiver<InboundConnection>,
    prepares: Arc<AtomicUsize>,
}
#[async_trait::async_trait]
impl Transport for Adapter {
    fn name(&self) -> &str {
        self.name
    }
    fn physical_group(&self) -> Option<&str> {
        self.group
    }
    fn kind(&self) -> Option<TransportKind> {
        Some(TransportKind::Custom(self.name.into()))
    }
    async fn prepare(&mut self) -> connekt_hub::Result<Option<(std::net::SocketAddr, String)>> {
        self.prepares.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }
    async fn run(
        mut self: Box<Self>,
        out: mpsc::Sender<InboundConnection>,
        stop: CancellationToken,
    ) -> connekt_hub::Result<()> {
        loop {
            tokio::select! {_ = stop.cancelled()=>break, conn=self.input.recv()=>{let Some(conn)=conn else{break};if out.send(conn).await.is_err(){break}}}
        }
        Ok(())
    }
}
fn adapter(name: &'static str) -> (Adapter, mpsc::Sender<InboundConnection>, Arc<AtomicUsize>) {
    let (tx, rx) = mpsc::channel(4);
    let prepares = Arc::new(AtomicUsize::new(0));
    (
        Adapter {
            group: None,
            name,
            input: rx,
            prepares: prepares.clone(),
        },
        tx,
        prepares,
    )
}
fn meta(name: &str) -> ConnectionMeta {
    ConnectionMeta {
        transport: TransportKind::Custom(name.into()),
        wired_usb: false,
        adb_pairing: false,
        serial: None,
        remote_addr: None,
    }
}
async fn write_hello(dst: &mut DuplexStream, name: &str, who: &str, policy: Option<Value>) {
    let mut h = json!({"peer_id":who,"device_id":"one","package_name":"wire.test","session_id":"stable","caps":["reliable_failover","parallel_links_v1","multipath_v1","connection_policy_v1"],"transport":name});
    if let Some(pol) = policy {
        h["connection"] = pol;
    }
    write_frame(
        dst,
        &Frame::with_json_header(FrameType::Hello, &h, "").unwrap(),
    )
    .await
    .unwrap();
}
async fn next(s: &mut DuplexStream, ty: FrameType) -> Frame {
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let f = read_frame(s, DEFAULT_MAX_PAYLOAD_LEN)
                .await
                .unwrap()
                .expect("connected");
            if f.frame_type == ty {
                return f;
            }
        }
    })
    .await
    .expect("missing frame")
}
async fn joined(
    tx: &mpsc::Sender<InboundConnection>,
    name: &str,
    who: &str,
    policy: Option<Value>,
) -> (DuplexStream, Value) {
    let (mut client, server) = duplex(64 * 1024);
    tx.send(into_stream_frame_connection(
        server,
        meta(name),
        CancellationToken::new(),
        None,
    ))
    .await
    .unwrap();
    write_hello(&mut client, name, who, policy).await;
    let ack = next(&mut client, FrameType::HelloAck)
        .await
        .parse_header()
        .unwrap();
    (client, ack)
}
#[tokio::test]
async fn distinct_and_grouped() {
    let (a, txa, pa) = adapter("stress-alpha");
    let (b, txb, pb) = adapter("stress-beta");
    let hub = ConnektHub::builder()
        .with_transport(a)
        .with_transport(b)
        .start()
        .await
        .unwrap();
    assert_eq!(pa.load(Ordering::SeqCst) + pb.load(Ordering::SeqCst), 2);
    assert_eq!(hub.transport_names(), ["stress-alpha", "stress-beta"]);
    let (mut conn, ack) = joined(&txa, "stress-alpha", "p", None).await;
    assert!(ack["caps"]
        .as_array()
        .unwrap()
        .contains(&json!("multipath_v1")));
    hub.channel("echo")
        .on_request(|req| async move { Ok(req.payload) })
        .await;
    write_frame(
        &mut conn,
        &Frame::with_json_header(
            FrameType::Req,
            &json!({"src":"p","dst":"pc","ch":"echo"}),
            "custom-up-and-down",
        )
        .unwrap()
        .with_req_id(5)
        .with_seq(1),
    )
    .await
    .unwrap();
    assert_eq!(
        next(&mut conn, FrameType::Resp).await.payload,
        "custom-up-and-down"
    );
    let (_conn_b, ack2) = joined(&txb, "stress-beta", "p", None).await;
    assert_eq!(ack2["resumed"], true);
    let info = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let p = hub.get_peer("p").await.unwrap();
            if p.connection.paths.len() == 2 {
                break p;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let paths: Vec<_> = info
        .connection
        .paths
        .iter()
        .map(|p| (p.transport.as_str(), p.group.as_str()))
        .collect();
    assert_eq!(
        paths,
        vec![("stress-alpha", "custom"), ("stress-beta", "custom")]
    );
    let (_second, _) = joined(&txa, "stress-alpha", "p", None).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(hub.get_peer("p").await.unwrap().connection.paths.len(), 2);
    let (_, refusal) = joined(
        &txa,
        "stress-alpha",
        "restricted",
        Some(json!({"allow":["usb","lan"]})),
    )
    .await;
    assert_eq!(refusal["connection_error"], "TRANSPORT_NOT_ALLOWED");
    let (_, refusal) = joined(
        &txa,
        "stress-alpha",
        "named",
        Some(json!({"allow":["stress-alpha"]})),
    )
    .await;
    assert_eq!(refusal["connection_error"], "INVALID_CONNECTION_POLICY");
    hub.close().await;
    let (a, _, pa) = adapter("stress-alpha");
    let err = ConnektHub::builder()
        .with_transports([TransportPath::Usb, TransportPath::Lan])
        .with_transport(a)
        .start()
        .await
        .err()
        .expect("custom transport with with_transports() must fail");
    assert!(
        matches!(err, connekt_hub::ConnektError::InvalidArgument(_)),
        "expected InvalidArgument, got {err:?}"
    );
    assert_eq!(pa.load(Ordering::SeqCst), 0);

    let (b, _, pb) = adapter("stress-beta");
    let err = ConnektHub::builder()
        .with_transport(b)
        .with_transports([TransportPath::Usb])
        .start()
        .await
        .err()
        .expect("with_transport followed by with_transports() must fail");
    assert!(
        matches!(err, connekt_hub::ConnektError::InvalidArgument(_)),
        "expected InvalidArgument, got {err:?}"
    );
    assert_eq!(pb.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn split_media_form_one_duplex_path() {
    let (a, tx, _) = adapter("physical-pair");
    let hub = ConnektHub::builder()
        .with_transport(a)
        .start()
        .await
        .unwrap();
    let (mut client_up, hub_up) = duplex(2048);
    let (hub_down, mut client_down) = duplex(2048);
    let (r, _) = tokio::io::split(hub_up);
    let (_, w) = tokio::io::split(hub_down);
    tx.send(InboundConnection {
        meta: meta("physical-pair"),
        reader: Box::new(StreamFrameReader::new(r, DEFAULT_MAX_PAYLOAD_LEN, None)),
        writer: Box::new(StreamFrameWriter::new(w)),
        disconnect: CancellationToken::new(),
    })
    .await
    .unwrap();
    write_hello(&mut client_up, "physical-pair", "p", None).await;
    let ack: Value = next(&mut client_down, FrameType::HelloAck)
        .await
        .parse_header()
        .unwrap();
    assert_eq!(ack["accepted_peer_id"], "p");
    hub.channel("echo")
        .on_request(|req| async move { Ok(req.payload) })
        .await;
    write_frame(
        &mut client_up,
        &Frame::with_json_header(
            FrameType::Req,
            &json!({"src":"p","dst":"pc","ch":"echo"}),
            "two-media",
        )
        .unwrap()
        .with_req_id(5)
        .with_seq(1),
    )
    .await
    .unwrap();
    assert_eq!(
        next(&mut client_down, FrameType::Resp).await.payload,
        "two-media"
    );
    hub.close().await;
}
#[tokio::test]
async fn registered_groups_share_only_when_declared_and_do_not_grant_usb_policy() {
    let (mut a, at, _) = adapter("addon-a");
    a.group = Some("radio");
    let (mut b, bt, _) = adapter("addon-b");
    b.group = Some("radio");
    let (mut c, ct, _) = adapter("addon-c");
    c.group = Some("usb"); // A custom group identifier is not evidence of a USB cable.
    let hub = ConnektHub::builder()
        .with_transport(a)
        .with_transport(b)
        .with_transport(c)
        .start()
        .await
        .unwrap();
    let (_a, _) = joined(&at, "addon-a", "p", None).await;
    let (_b, _) = joined(&bt, "addon-b", "p", None).await;
    let (_c, _) = joined(&ct, "addon-c", "p", None).await;
    let info = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let p = hub.get_peer("p").await.unwrap();
            if p.connection.paths.len() == 3 {
                break p;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let groups = info
        .connection
        .paths
        .iter()
        .map(|p| (p.transport.as_str(), p.group.as_str()))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(groups["addon-a"], "custom:radio");
    assert_eq!(groups["addon-b"], "custom:radio");
    assert_eq!(groups["addon-c"], "custom:usb");
    let (_, reply) = joined(&ct, "addon-c", "restricted", Some(json!({"allow":["usb"]}))).await;
    assert_eq!(reply["connection_error"], "TRANSPORT_NOT_ALLOWED");
    hub.close().await;
}
