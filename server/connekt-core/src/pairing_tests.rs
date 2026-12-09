use crate::protocol::{read_frame, write_frame, Frame, FrameType, DEFAULT_MAX_PAYLOAD_LEN};
use crate::{ConnektHub, TransportKind};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use ring::{
    rand::SystemRandom,
    signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc, time::Duration};
use tokio::net::TcpStream;
use tokio_rustls::{rustls, TlsConnector};
use tokio_tungstenite::{tungstenite::Message, WebSocketStream};

const CAPS: [&str; 3] = [
    "usb_pairing_v1",
    "reliable_failover",
    "connection_policy_v1",
];

struct ConnectOpts<'a> {
    peer: &'a str,
    kind: TransportKind,
    unverified_usb: bool,
    custom: bool,
    hello_fields: Option<Value>,
}
fn opts(id: &str, kind: TransportKind) -> ConnectOpts<'_> {
    ConnectOpts {
        peer: id,
        kind,
        unverified_usb: false,
        custom: false,
        hello_fields: None,
    }
}
async fn start_handshake_with_opts(
    hub: &ConnektHub,
    opts: ConnectOpts<'_>,
) -> tokio::io::DuplexStream {
    let (mut phone, host) = tokio::io::duplex(65536);
    let wired = opts.kind.is_usb() && !opts.unverified_usb;
    let conn = crate::transport::into_stream_frame_connection(
        host,
        crate::ConnectionMeta {
            wired_usb: wired,
            adb_pairing: wired,
            transport: opts.kind.clone(),
            serial: Some("test serial".into()),
            remote_addr: None,
        },
        tokio_util::sync::CancellationToken::new(),
        None,
    );
    if opts.custom {
        hub.accept_connection(conn).await.unwrap();
    } else {
        hub.inbound_tx.send(conn).await.unwrap();
    }
    let id = opts.peer;
    let mut hello = json!({"peer_id":id,"device_id":format!("dev-{id}"),"package_name":format!("com.test.{id}"),
        "process_name":format!("com.test.{id}"),"session_id":"session1","transport":opts.kind,"caps":CAPS});
    if let Some(fields) = opts.hello_fields {
        hello
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
    }
    let frame = Frame::with_json_header(FrameType::Hello, &hello, Bytes::new()).unwrap();
    write_frame(&mut phone, &frame).await.unwrap();
    phone
}
async fn start(dir: &Path) -> ConnektHub {
    ConnektHub::builder()
        .with_pairing(crate::PairingConfig {
            dir: Some(dir.to_path_buf()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .start()
        .await
        .unwrap()
}
async fn ack(hub: &ConnektHub, opts: ConnectOpts<'_>) -> Value {
    let mut pipe = start_handshake_with_opts(hub, opts).await;
    tokio::time::timeout(
        Duration::from_secs(3),
        read_frame(&mut pipe, DEFAULT_MAX_PAYLOAD_LEN),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap()
    .parse_header()
    .unwrap()
}

fn signing_key() -> EcdsaKeyPair {
    let rng = SystemRandom::new();
    let pk = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pk.as_ref(), &rng).unwrap()
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|v| format!("{v:02x}")).collect()
}
async fn wired(
    hub: &ConnektHub,
    key: &EcdsaKeyPair,
    sign_with: &EcdsaKeyPair,
    previous: Option<&str>,
    usb_only: bool,
) -> (Value, String) {
    let mut options = opts("phone", TransportKind::Aoa);
    options.hello_fields =
        Some(json!({"caps":CAPS,"pairing_public_key":hex(key.public_key().as_ref())}));
    if usb_only {
        options.hello_fields.as_mut().unwrap()["connection"] = json!({"allow":["usb"]});
    }
    let mut pipe = start_handshake_with_opts(hub, options).await;
    let probe = read_frame(&mut pipe, DEFAULT_MAX_PAYLOAD_LEN)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(probe.frame_type, FrameType::Ping);
    let header: Value = probe.parse_header().unwrap();
    let challenge = header["pairing_challenge"].as_str().unwrap();
    let id = header["pairing_hub_id"].as_str().unwrap();
    assert_eq!(challenge.len(), 64);
    let data = format!("Connekt USB pairing v1\n{id}\n{challenge}");
    let signature = previous.map(str::to_owned).unwrap_or_else(|| {
        hex(sign_with
            .sign(&SystemRandom::new(), data.as_bytes())
            .unwrap()
            .as_ref())
    });
    let reply = Frame::with_json_header(
        FrameType::Pong,
        &json!({"pairing_signature":signature}),
        Bytes::new(),
    )
    .unwrap();
    write_frame(&mut pipe, &reply).await.unwrap();
    let ack = read_frame(&mut pipe, DEFAULT_MAX_PAYLOAD_LEN)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ack.frame_type, FrameType::HelloAck);
    (ack.parse_header().unwrap(), signature)
}

type MobileSocket = WebSocketStream<tokio_rustls::client::TlsStream<TcpStream>>;
async fn connect_wss(port: u16, der: Vec<u8>) -> Option<MobileSocket> {
    let mut store = rustls::RootCertStore::empty();
    store.add(der.into()).unwrap();
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(store)
        .with_no_client_auth();
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let tls = TlsConnector::from(Arc::new(config))
        .connect("connekt.local".try_into().unwrap(), tcp)
        .await
        .ok()?;
    Some(
        tokio_tungstenite::client_async("wss://connekt.local/ws", tls)
            .await
            .unwrap()
            .0,
    )
}
async fn wireless(ws: &mut MobileSocket, id: &str, token: &str) -> Value {
    let header = json!({"peer_id":id,"device_id":format!("dev-{id}"),"package_name":format!("com.test.{id}"),
        "process_name":format!("com.test.{id}"),"transport":"lan","session_id":"session2","caps":CAPS,"pairing_token":token});
    let hello = Frame::with_json_header(FrameType::Hello, &header, Bytes::new()).unwrap();
    ws.send(Message::Binary(hello.encode().unwrap()))
        .await
        .unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    Frame::decode(&msg.into_data())
        .unwrap()
        .parse_header()
        .unwrap()
}

#[tokio::test]
async fn usb_then_tls_restart_revoke_and_identity_checks() {
    let dir = tempfile::tempdir().unwrap();
    let first = start(dir.path()).await;
    let key = signing_key();
    let stranger_key = signing_key();
    let (first_ack, signature) = wired(&first, &key, &key, None, false).await;
    let offer = &first_ack["pairing"];
    assert_eq!(first_ack["wired_usb"], true);
    assert_eq!(first.paired_peers(), ["phone"]);
    // Repeating another app's public ID/key, changing the key, and replaying a
    // previously valid response must all fail to recover the first credential.
    for (advertised, signer, prior) in [
        (&key, &stranger_key, None),
        (&stranger_key, &stranger_key, None),
        (&key, &key, Some(signature.as_str())),
    ] {
        assert!(wired(&first, advertised, signer, prior, false)
            .await
            .0
            .get("pairing")
            .is_none());
    }
    let retry = wired(&first, &key, &key, None, false).await.0;
    assert_eq!(retry["pairing"]["token"], offer["token"]);
    let token = offer["token"].as_str().unwrap().to_owned();
    let identity: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("identity.json")).unwrap()).unwrap();
    let der: Vec<u8> = serde_json::from_value(identity["certificate"].clone()).unwrap();
    assert_eq!(offer["tls_sha256"], format!("{:x}", Sha256::digest(&der)));
    assert!(serde_json::to_string(offer).unwrap().contains("wss://") || offer["urls"] == json!([]));
    let other = tempfile::tempdir().unwrap();
    let stranger = start(other.path()).await;
    assert!(
        connect_wss(stranger.paired_lan_port().unwrap(), der.clone())
            .await
            .is_none()
    );
    stranger.close().await;

    first.close().await;
    let second = start(dir.path()).await;
    let port = second.paired_lan_port().unwrap();
    for (id, credential) in [("other", token.as_str()), ("phone", "bad")] {
        let mut sock = connect_wss(port, der.clone()).await.unwrap();
        assert_eq!(
            wireless(&mut sock, id, credential).await["connection_error"],
            "PAIRING_REQUIRED"
        );
    }
    let usb_only = wired(&second, &key, &key, None, true).await.0;
    assert!(usb_only.get("pairing").is_none() && usb_only.get("connection_error").is_none());
    let missing_key = ack(&second, opts("phone", TransportKind::Aoa)).await;
    assert_eq!(missing_key["connection_error"], "PAIRING_REQUIRED");
    let mut ok = connect_wss(port, der.clone()).await.unwrap();
    let reply = wireless(&mut ok, "phone", &token).await;
    assert_eq!(reply["accepted_peer_id"], "phone");
    assert!(reply.get("connection_error").is_none() && reply.get("pairing").is_none());
    assert!(second.forget_peer("phone").unwrap());
    assert!(!second.forget_peer("phone").unwrap());
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(msg)) = ok.next().await {
            if msg.is_close() {
                return;
            }
        }
    })
    .await
    .unwrap();
    second.close().await;

    let third = start(dir.path()).await;
    assert!(third.paired_peers().is_empty());
    let mut sock = connect_wss(third.paired_lan_port().unwrap(), der)
        .await
        .unwrap();
    assert_eq!(
        wireless(&mut sock, "phone", &token).await["connection_error"],
        "PAIRING_REQUIRED"
    );
    third.close().await;
}

#[tokio::test]
async fn only_verified_usb_offers_pairing_and_both_policies_must_allow_lan() {
    let dir = tempfile::tempdir().unwrap();
    let hub = start(dir.path()).await;
    let mut custom = opts("custom", TransportKind::Usbmux);
    custom.custom = true;
    custom.hello_fields =
        Some(json!({"caps":CAPS,"pairing_public_key":hex(signing_key().public_key().as_ref())}));
    assert!(ack(&hub, custom).await.get("pairing").is_none());
    let mut wireless_adb = opts("fake-usb", TransportKind::Adb);
    wireless_adb.unverified_usb = true;
    assert_eq!(
        ack(&hub, wireless_adb).await["connection_error"],
        "PAIRING_REQUIRED"
    );
    let mut fake = opts("forged", TransportKind::Lan);
    fake.hello_fields =
        Some(json!({"caps":CAPS,"transport":"aoa","wired_usb":true,"platform":"web"}));
    assert_eq!(
        ack(&hub, fake).await["connection_error"],
        "PAIRING_REQUIRED"
    );
    let mut usb_only = opts("usb-only", TransportKind::Adb);
    usb_only.hello_fields = Some(json!({"caps":CAPS,"connection":{"allow":["usb"]}}));
    assert!(ack(&hub, usb_only).await.get("pairing").is_none());
    assert!(hub.paired_peers().is_empty());
    hub.close().await;
    let usb = ConnektHub::builder()
        .with_transports([crate::TransportPath::Usb])
        .start()
        .await
        .unwrap();
    assert!(!usb.paired_lan_enabled());
    assert!(ack(&usb, opts("usb", TransportKind::Adb))
        .await
        .get("pairing")
        .is_none());
    usb.close().await;
}

#[tokio::test]
async fn explicit_directory_belongs_to_one_product_and_one_running_hub() {
    let dir = tempfile::tempdir().unwrap();
    let hub = start(dir.path()).await;
    let other = ConnektHub::builder()
        .with_pairing(crate::PairingConfig {
            dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .start()
        .await;
    assert!(other.is_err());
    hub.close().await;
    let wrong_product = ConnektHub::builder()
        .with_app_id("another.product")
        .with_pairing(crate::PairingConfig {
            dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .start()
        .await;
    assert!(wrong_product.is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = std::fs::metadata(dir.path().join("identity.json")).unwrap();
        assert_eq!(file.permissions().mode() & 0o077, 0);
    }
}

async fn connect_pair(port: u16, der: Vec<u8>) -> Result<MobileSocket, u16> {
    let mut store = rustls::RootCertStore::empty();
    store.add(der.into()).unwrap();
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(store)
        .with_no_client_auth();
    let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let tls = TlsConnector::from(Arc::new(config))
        .connect("connekt.local".try_into().unwrap(), tcp)
        .await
        .unwrap();
    match tokio_tungstenite::client_async("wss://connekt.local/pair", tls).await {
        Ok((ws, _)) => Ok(ws),
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => Err(resp.status().as_u16()),
        Err(err) => panic!("unexpected /pair connect error: {err}"),
    }
}

async fn pair_send(ws: &mut MobileSocket, body: &Value) {
    ws.send(Message::Text(body.to_string().into()))
        .await
        .unwrap();
}

async fn pair_recv(ws: &mut MobileSocket) -> Value {
    let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let text = msg.into_text().unwrap();
    serde_json::from_str(&text).unwrap()
}

fn read_cert_der(dir: &Path) -> Vec<u8> {
    let identity: Value =
        serde_json::from_slice(&std::fs::read(dir.join("identity.json")).unwrap()).unwrap();
    serde_json::from_value(identity["certificate"].clone()).unwrap()
}

#[tokio::test]
async fn wireless_qr_and_cpace_short_code_pairing_and_lockout() {
    let dir = tempfile::tempdir().unwrap();
    let hub = ConnektHub::builder()
        .with_app_id("wireless.demo")
        .with_transports([crate::TransportPath::Lan])
        .with_pairing(crate::PairingConfig {
            dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .start()
        .await
        .unwrap();
    let port = hub.paired_lan_port().unwrap();
    let der = read_cert_der(dir.path());
    let hub_id = hub.pairing_hub_id().unwrap();
    assert_eq!(hub_id, format!("{:x}", Sha256::digest(&der)));

    // /pair is closed (403) when no pairing code or approval handler is active.
    assert_eq!(connect_pair(port, der.clone()).await.unwrap_err(), 403);

    // 1. QR pairing flow.
    let code_info = hub
        .create_pairing_code(crate::PairingCodeOptions::default())
        .unwrap();
    assert_eq!(code_info.code.len(), 6);
    assert!(code_info.qr_payload.starts_with("connekt://pair?v=1&h="));
    let secret = code_info
        .qr_payload
        .split('&')
        .find_map(|p| p.strip_prefix("s="))
        .unwrap()
        .to_owned();
    assert_eq!(secret.len(), 32);

    let key = signing_key();
    let pub_hex = hex(key.public_key().as_ref());
    let mut ws = connect_pair(port, der.clone()).await.unwrap();
    pair_send(
        &mut ws,
        &json!({
            "type": "pair_hello",
            "version": 1,
            "method": "qr",
            "app_id": "wireless.demo",
            "peer_id": "qr-phone",
            "device_id": "dev-qr-phone",
            "package_name": "com.test.qr-phone",
            "app_name": "QR Phone",
            "process_name": "com.test.qr-phone",
            "platform": "android",
            "model": "Pixel 9",
            "pairing_public_key": pub_hex,
            "secret": secret,
        }),
    )
    .await;
    let challenge_msg = pair_recv(&mut ws).await;
    assert_eq!(challenge_msg["type"], "pair_challenge");
    assert_eq!(challenge_msg["pairing_hub_id"], hub_id);
    let challenge = challenge_msg["challenge"].as_str().unwrap();
    let sig_input = format!("Connekt wireless pairing v1\n{hub_id}\n{challenge}");
    let sig = hex(key
        .sign(&SystemRandom::new(), sig_input.as_bytes())
        .unwrap()
        .as_ref());
    pair_send(&mut ws, &json!({"type": "pair_prove", "signature": sig})).await;
    let done = pair_recv(&mut ws).await;
    assert_eq!(done["type"], "pair_complete");
    let token = done["pairing"]["token"].as_str().unwrap().to_owned();
    assert_eq!(done["pairing"]["hub_id"], hub_id);
    assert_eq!(hub.paired_peers(), ["qr-phone"]);

    // Single-use code is now depleted -> /pair returns 403.
    assert_eq!(connect_pair(port, der.clone()).await.unwrap_err(), 403);

    // Connect over pinned TLS /ws using the freshly issued wireless token!
    let mut lan = connect_wss(port, der.clone()).await.unwrap();
    let hello = json!({
        "app_id": "wireless.demo",
        "peer_id": "qr-phone",
        "device_id": "dev-qr-phone",
        "package_name": "com.test.qr-phone",
        "process_name": "com.test.qr-phone",
        "transport": "lan",
        "session_id": "s-qr",
        "caps": CAPS,
        "pairing_token": token,
    });
    let frame = Frame::with_json_header(FrameType::Hello, &hello, Bytes::new()).unwrap();
    lan.send(Message::Binary(frame.encode().unwrap()))
        .await
        .unwrap();
    let ack_msg = lan.next().await.unwrap().unwrap();
    let ack_json: Value = Frame::decode(&ack_msg.into_data())
        .unwrap()
        .parse_header()
        .unwrap();
    assert_eq!(ack_json["accepted_peer_id"], "qr-phone");

    // 2. 6-digit CPace short code flow: 5 wrong attempts invalidate the code.
    let lockout_code = hub
        .create_pairing_code(crate::PairingCodeOptions::default())
        .unwrap();
    let wrong_pin = if lockout_code.code == "000000" {
        "111111"
    } else {
        "000000"
    };
    let key2 = signing_key();
    let pub2 = hex(key2.public_key().as_ref());
    for attempt in 0..5 {
        let mut ws = connect_pair(port, der.clone()).await.unwrap();
        let client_nonce = format!("{attempt:032x}");
        pair_send(
            &mut ws,
            &json!({
                "type": "pair_hello",
                "version": 1,
                "method": "code",
                "app_id": "wireless.demo",
                "peer_id": "pin-phone",
                "device_id": "dev-pin",
                "package_name": "com.test.pin",
                "process_name": "com.test.pin",
                "pairing_public_key": pub2,
                "client_nonce": client_nonce,
            }),
        )
        .await;
        let init = pair_recv(&mut ws).await;
        assert_eq!(init["type"], "pair_pake_init");
        let hub_nonce = init["hub_nonce"].as_str().unwrap();
        let yb_vec = crate::pairing::decode_lower_hex(init["pake_hub_pub"].as_str().unwrap(), 32)
            .unwrap();
        let mut yb = [0u8; 32];
        yb.copy_from_slice(&yb_vec);
        let sid = crate::cpace::compute_sid("wireless.demo", &client_nonce, hub_nonce);
        let g = crate::cpace::derive_generator(wrong_pin, &hub_id, &sid);
        let ya_scalar = [7u8; 32];
        let ya = crate::cpace::x25519(&ya_scalar, &g);
        let k = crate::cpace::x25519(&ya_scalar, &yb);
        let isk = crate::cpace::derive_isk(&k, &ya, &yb, &hub_id, &sid, &pub2);
        let mac_c = crate::cpace::encode_lower_hex(&crate::cpace::confirm_mac(&isk, b"client-confirm"));
        pair_send(
            &mut ws,
            &json!({
                "type": "pair_pake_finish",
                "pake_client_pub": crate::cpace::encode_lower_hex(&ya),
                "client_mac": mac_c,
                "signature": "00",
            }),
        )
        .await;
        let err = pair_recv(&mut ws).await;
        assert_eq!(err["type"], "pair_error");
        assert_eq!(err["code"], "INVALID_PAIRING_CODE");
    }
    // After 5 failures, the code is automatically revoked -> /pair returns 403.
    assert_eq!(connect_pair(port, der.clone()).await.unwrap_err(), 403);

    // 3. Correct 6-digit CPace short code succeeds and verifies hub_mac!
    let good_code = hub
        .create_pairing_code(crate::PairingCodeOptions::default())
        .unwrap();
    let mut ws = connect_pair(port, der.clone()).await.unwrap();
    let client_nonce = "aa".repeat(16);
    pair_send(
        &mut ws,
        &json!({
            "type": "pair_hello",
            "version": 1,
            "method": "code",
            "app_id": "wireless.demo",
            "peer_id": "pin-phone",
            "device_id": "dev-pin",
            "package_name": "com.test.pin",
            "process_name": "com.test.pin",
            "pairing_public_key": pub2,
            "client_nonce": client_nonce,
        }),
    )
    .await;
    let init = pair_recv(&mut ws).await;
    assert_eq!(init["type"], "pair_pake_init");
    let hub_nonce = init["hub_nonce"].as_str().unwrap();
    let yb_vec =
        crate::pairing::decode_lower_hex(init["pake_hub_pub"].as_str().unwrap(), 32).unwrap();
    let mut yb = [0u8; 32];
    yb.copy_from_slice(&yb_vec);
    let sid = crate::cpace::compute_sid("wireless.demo", &client_nonce, hub_nonce);
    let sid_hex = crate::cpace::encode_lower_hex(&sid);
    let g = crate::cpace::derive_generator(&good_code.code, &hub_id, &sid);
    let ya_scalar = [9u8; 32];
    let ya = crate::cpace::x25519(&ya_scalar, &g);
    let k = crate::cpace::x25519(&ya_scalar, &yb);
    let isk = crate::cpace::derive_isk(&k, &ya, &yb, &hub_id, &sid, &pub2);
    let mac_c = crate::cpace::encode_lower_hex(&crate::cpace::confirm_mac(&isk, b"client-confirm"));
    let expected_hub_mac =
        crate::cpace::encode_lower_hex(&crate::cpace::confirm_mac(&isk, b"hub-confirm"));
    let sig_input = format!("Connekt wireless pairing v1\n{hub_id}\n{sid_hex}\n{mac_c}");
    let sig = hex(key2
        .sign(&SystemRandom::new(), sig_input.as_bytes())
        .unwrap()
        .as_ref());
    pair_send(
        &mut ws,
        &json!({
            "type": "pair_pake_finish",
            "pake_client_pub": crate::cpace::encode_lower_hex(&ya),
            "client_mac": mac_c,
            "signature": sig,
        }),
    )
    .await;
    let done = pair_recv(&mut ws).await;
    assert_eq!(done["type"], "pair_complete");
    assert_eq!(done["hub_mac"], expected_hub_mac);
    assert!(hub.paired_peers().contains(&"pin-phone".to_owned()));
    hub.close().await;
}

#[tokio::test]
async fn wireless_approval_pairing_sas_reject_cooldown_and_method_gating() {
    let dir = tempfile::tempdir().unwrap();
    // 1. Explicitly disabling wireless methods blocks create_pairing_code and on_pairing_request.
    let usb_only_methods = ConnektHub::builder()
        .with_pairing(crate::PairingConfig {
            methods: Some(vec![crate::PairingMethod::Usb]),
            dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .start()
        .await
        .unwrap();
    assert!(usb_only_methods
        .create_pairing_code(crate::PairingCodeOptions::default())
        .is_err());
    assert!(usb_only_methods.subscribe_pairing_requests().is_err());
    usb_only_methods.close().await;

    // 2. Approval pairing flow with SAS verification, rejection cooldown, and approval success.
    let dir2 = tempfile::tempdir().unwrap();
    let hub = ConnektHub::builder()
        .with_transports([crate::TransportPath::Lan])
        .with_pairing(crate::PairingConfig {
            methods: Some(vec![crate::PairingMethod::Approval]),
            dir: Some(dir2.path().to_path_buf()),
            ..Default::default()
        })
        .with_pairing_discovery(None, false)
        .start()
        .await
        .unwrap();
    let port = hub.paired_lan_port().unwrap();
    let der = read_cert_der(dir2.path());
    let hub_id = hub.pairing_hub_id().unwrap();

    // Without a registered handler, /pair is closed (403).
    assert_eq!(connect_pair(port, der.clone()).await.unwrap_err(), 403);

    let (sub, mut rx) = hub.subscribe_pairing_requests().unwrap();

    async fn run_approval_client(
        port: u16,
        der: Vec<u8>,
        hub_id: &str,
        peer_id: &str,
        key: &EcdsaKeyPair,
    ) -> (Option<String>, Value) {
        let pub_hex = hex(key.public_key().as_ref());
        let mut ws = connect_pair(port, der).await.unwrap();
        pair_send(
            &mut ws,
            &json!({
                "type": "pair_hello",
                "version": 1,
                "method": "approval",
                "peer_id": peer_id,
                "device_id": format!("dev-{peer_id}"),
                "package_name": format!("com.test.{peer_id}"),
                "app_name": "Approval Test",
                "process_name": format!("com.test.{peer_id}"),
                "platform": "ios",
                "model": "iPhone 17 Pro",
                "pairing_public_key": pub_hex,
            }),
        )
        .await;
        let commit = pair_recv(&mut ws).await;
        if commit["type"] == "pair_error" {
            return (None, commit);
        }
        assert_eq!(commit["type"], "pair_commit");
        let commit_h = commit["commit_h"].as_str().unwrap().to_owned();
        let nonce_c = "cc".repeat(32);
        let sig_input = format!("Connekt approval v1\n{hub_id}\n{commit_h}\n{nonce_c}");
        let sig = hex(key
            .sign(&SystemRandom::new(), sig_input.as_bytes())
            .unwrap()
            .as_ref());
        pair_send(
            &mut ws,
            &json!({"type": "pair_prove", "nonce_c": nonce_c, "signature": sig}),
        )
        .await;
        let reveal = pair_recv(&mut ws).await;
        assert_eq!(reveal["type"], "pair_reveal");
        let nonce_h = reveal["nonce_h"].as_str().unwrap();
        assert_eq!(hex(&Sha256::digest(nonce_h.as_bytes())), commit_h);
        let client_sas = crate::cpace::approval_sas(hub_id, &pub_hex, nonce_h, &nonce_c);
        // Send a WebSocket Ping while waiting for approval to ensure heartbeats don't abort waiting.
        ws.send(Message::Ping(Bytes::from_static(b"hi")))
            .await
            .unwrap();
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if msg.is_pong() {
                continue;
            }
            let text = msg.into_text().unwrap();
            return (Some(client_sas), serde_json::from_str(&text).unwrap());
        }
    }

    // Reject peer-a and verify cooldown.
    let key_a = signing_key();
    let client_a = tokio::spawn({
        let der = der.clone();
        let hub_id = hub_id.clone();
        async move { run_approval_client(port, der, &hub_id, "peer-a", &key_a).await }
    });
    let req_a = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let hub_sas_a = req_a.info.verification_code.clone();
    assert_eq!(req_a.info.model, "iPhone 17 Pro");
    req_a.reject();
    let (client_sas_a, res_a) = client_a.await.unwrap();
    assert_eq!(client_sas_a.as_deref(), Some(hub_sas_a.as_str()));
    assert_eq!(res_a["type"], "pair_error");
    assert_eq!(res_a["code"], "PAIRING_REJECTED");

    // Immediate retry by peer-a hits cooldown.
    let key_a2 = signing_key();
    let (_, cooldown_res) =
        run_approval_client(port, der.clone(), &hub_id, "peer-a", &key_a2).await;
    assert_eq!(cooldown_res["code"], "PAIRING_COOLDOWN");

    // Approve peer-b and verify SAS match + /ws connection.
    let key_b = signing_key();
    let client_b = tokio::spawn({
        let der = der.clone();
        let hub_id = hub_id.clone();
        async move { run_approval_client(port, der, &hub_id, "peer-b", &key_b).await }
    });
    let req_b = tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let hub_sas_b = req_b.info.verification_code.clone();
    req_b.approve();
    let (client_sas_b, res_b) = client_b.await.unwrap();
    assert_eq!(client_sas_b.as_deref(), Some(hub_sas_b.as_str()));
    assert_eq!(res_b["type"], "pair_complete");
    let token_b = res_b["pairing"]["token"].as_str().unwrap().to_owned();

    let mut lan = connect_wss(port, der.clone()).await.unwrap();
    let ack_b = wireless(&mut lan, "peer-b", &token_b).await;
    assert_eq!(ack_b["accepted_peer_id"], "peer-b");

    // Cancelling approval subscription immediately closes /pair (403).
    sub.cancel();
    assert_eq!(connect_pair(port, der).await.unwrap_err(), 403);
    hub.close().await;
}
