//! Wireless pairing WebSocket handler served on `/pair` over the Hub's TLS listener.
//!
//! Supports three methods:
//! - `"qr"`: Pinned TLS + 128-bit one-time secret + ECDSA P-256 installation proof.
//! - `"code"`: 6-digit short code using CPace-X25519 PAKE bound to the Hub's TLS certificate.
//! - `"approval"`: LAN discovery + commit-before-reveal 6-digit SAS approval flow.

use crate::cpace;
use crate::pairing::{
    decode_lower_hex, now_unix_ms, random_bytes, random_token, IncomingPairingRequest, Pairing,
    PairingMethod, PairingRequestInfo, WirelessPeerMeta, APPROVAL_TIMEOUT,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

const STEP_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const MAX_PAIR_MESSAGE_BYTES: usize = 16 * 1024;
pub(crate) const MAX_CONCURRENT_PAIR_CONNS: usize = 8;

#[derive(Deserialize)]
struct PairHello {
    #[serde(rename = "type")]
    msg_type: String,
    version: u8,
    method: String,
    #[serde(default)]
    app_id: String,
    peer_id: String,
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    package_name: String,
    #[serde(default)]
    app_name: String,
    #[serde(default)]
    process_name: String,
    #[serde(default)]
    platform: String,
    #[serde(default)]
    model: String,
    pairing_public_key: String,
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    client_nonce: Option<String>,
}

#[derive(Deserialize)]
struct PairProve {
    #[serde(rename = "type")]
    msg_type: String,
    signature: String,
    #[serde(default)]
    nonce_c: Option<String>,
}

#[derive(Deserialize)]
struct PairPakeFinish {
    #[serde(rename = "type")]
    msg_type: String,
    pake_client_pub: String,
    client_mac: String,
    signature: String,
}

#[derive(Serialize)]
struct PairError<'a> {
    #[serde(rename = "type")]
    msg_type: &'static str,
    code: &'a str,
    message: &'a str,
}

async fn send_json<S>(ws: &mut WebSocketStream<S>, value: &impl Serialize) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Ok(text) = serde_json::to_string(value) else {
        return false;
    };
    ws.send(Message::Text(text.into())).await.is_ok()
}

async fn send_error<S>(ws: &mut WebSocketStream<S>, code: &str, message: &str)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let _ = send_json(
        ws,
        &PairError {
            msg_type: "pair_error",
            code,
            message,
        },
    )
    .await;
    let _ = ws.close(None).await;
}

async fn recv_json<S, T>(
    ws: &mut WebSocketStream<S>,
    shutdown: &CancellationToken,
    wait: Duration,
) -> Result<T, (&'static str, &'static str)>
where
    S: AsyncRead + AsyncWrite + Unpin,
    T: for<'de> Deserialize<'de>,
{
    let step = async {
        while let Some(item) = ws.next().await {
            match item {
                Ok(Message::Text(text)) => {
                    if text.len() > MAX_PAIR_MESSAGE_BYTES {
                        return Err(("INVALID_REQUEST", "pairing message too large"));
                    }
                    return serde_json::from_str::<T>(&text)
                        .map_err(|_| ("INVALID_REQUEST", "malformed pairing message"));
                }
                Ok(Message::Ping(data)) => {
                    let _ = ws.send(Message::Pong(data)).await;
                }
                Ok(Message::Pong(_)) => {}
                Ok(Message::Close(_)) => return Err(("CLOSED", "pairing connection closed")),
                Ok(_) => return Err(("INVALID_REQUEST", "expected JSON text pairing message")),
                Err(_) => return Err(("CLOSED", "pairing transport error")),
            }
        }
        Err(("CLOSED", "pairing connection closed"))
    };
    tokio::select! {
        _ = shutdown.cancelled() => Err(("HUB_CLOSED", "Hub is shutting down")),
        res = tokio::time::timeout(wait, step) => {
            res.unwrap_or(Err(("PAIRING_TIMEOUT", "pairing step timed out")))
        }
    }
}

fn verify_p256_signature(public_key_hex: &str, signed_text: &str, signature_hex: &str) -> bool {
    if public_key_hex.len() != 130 || !public_key_hex.starts_with("04") {
        return false;
    }
    let Some(key) = decode_lower_hex(public_key_hex, 65) else {
        return false;
    };
    let Some(sig) = decode_lower_hex(signature_hex, 72) else {
        return false;
    };
    ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_ASN1, &key)
        .verify(signed_text.as_bytes(), &sig)
        .is_ok()
}

fn validate_peer(hello: &PairHello) -> Result<WirelessPeerMeta, (&'static str, &'static str)> {
    let peer_id = hello.peer_id.trim();
    if peer_id.is_empty() || peer_id == "pc" || peer_id == "*" || peer_id.len() > 256 {
        return Err(("INVALID_REQUEST", "invalid peer_id"));
    }
    if hello.pairing_public_key.len() != 130
        || !hello.pairing_public_key.starts_with("04")
        || decode_lower_hex(&hello.pairing_public_key, 65).is_none()
    {
        return Err(("INVALID_REQUEST", "invalid pairing_public_key"));
    }
    if hello.device_id.len() > 256
        || hello.package_name.len() > 256
        || hello.app_name.len() > 256
        || hello.process_name.len() > 256
        || hello.platform.len() > 64
        || hello.model.len() > 128
    {
        return Err(("INVALID_REQUEST", "pairing metadata field exceeds limit"));
    }
    Ok(WirelessPeerMeta {
        peer_id: peer_id.to_owned(),
        device_id: hello.device_id.clone(),
        package_name: hello.package_name.clone(),
        app_name: hello.app_name.clone(),
        process_name: hello.process_name.clone(),
        platform: hello.platform.clone(),
        model: hello.model.clone(),
    })
}

pub(crate) async fn handle_pair_connection<S>(
    mut ws: WebSocketStream<S>,
    pairing: Arc<Pairing>,
    remote: SocketAddr,
    shutdown: CancellationToken,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let hello: PairHello = match recv_json(&mut ws, &shutdown, STEP_TIMEOUT).await {
        Ok(h) => h,
        Err((code, msg)) => {
            if code != "CLOSED" {
                send_error(&mut ws, code, msg).await;
            }
            return;
        }
    };
    if hello.msg_type != "pair_hello" || hello.version != 1 {
        send_error(&mut ws, "INVALID_REQUEST", "unsupported pairing handshake").await;
        return;
    }
    if hello.app_id.trim() != pairing.app_id {
        send_error(&mut ws, "APP_ID_MISMATCH", "appId does not match this Hub").await;
        return;
    }
    let peer = match validate_peer(&hello) {
        Ok(p) => p,
        Err((code, msg)) => {
            send_error(&mut ws, code, msg).await;
            return;
        }
    };

    match hello.method.as_str() {
        "qr" => handle_qr(&mut ws, &pairing, &hello, &peer, &shutdown).await,
        "code" => handle_code_pake(&mut ws, &pairing, &hello, &peer, &shutdown).await,
        "approval" => handle_approval(&mut ws, &pairing, &hello, &peer, remote, &shutdown).await,
        _ => {
            send_error(&mut ws, "INVALID_REQUEST", "unknown pairing method").await;
        }
    }
}

async fn handle_qr<S>(
    ws: &mut WebSocketStream<S>,
    pairing: &Arc<Pairing>,
    hello: &PairHello,
    peer: &WirelessPeerMeta,
    shutdown: &CancellationToken,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if !pairing.is_method_enabled(PairingMethod::Code) {
        send_error(ws, "PAIRING_DISABLED", "code pairing is not enabled").await;
        return;
    }
    let Some(secret) = hello.secret.as_deref() else {
        send_error(ws, "INVALID_REQUEST", "missing QR pairing secret").await;
        return;
    };
    let Some(code_id) = pairing.match_qr_secret(secret) else {
        send_error(
            ws,
            "INVALID_PAIRING_CODE",
            "pairing code is invalid or expired",
        )
        .await;
        return;
    };
    let Ok(challenge) = random_token() else {
        send_error(ws, "INTERNAL_ERROR", "random number generator unavailable").await;
        return;
    };
    let challenge_msg = serde_json::json!({
        "type": "pair_challenge",
        "pairing_hub_id": pairing.id,
        "challenge": challenge,
    });
    if !send_json(ws, &challenge_msg).await {
        return;
    }
    let prove: PairProve = match recv_json(ws, shutdown, STEP_TIMEOUT).await {
        Ok(p) => p,
        Err((code, msg)) => {
            if code != "CLOSED" {
                send_error(ws, code, msg).await;
            }
            return;
        }
    };
    if prove.msg_type != "pair_prove" {
        send_error(ws, "INVALID_REQUEST", "expected pair_prove").await;
        return;
    }
    let signed = format!("Connekt wireless pairing v1\n{}\n{}", pairing.id, challenge);
    if !verify_p256_signature(&hello.pairing_public_key, &signed, &prove.signature) {
        send_error(ws, "INVALID_SIGNATURE", "client key proof failed").await;
        return;
    }
    if !pairing.consume_pairing_code(&code_id) {
        send_error(
            ws,
            "INVALID_PAIRING_CODE",
            "pairing code was already used or expired",
        )
        .await;
        return;
    }
    match pairing.enroll_wireless(peer, &hello.pairing_public_key, PairingMethod::Code) {
        Ok(offer) => {
            let done = serde_json::json!({
                "type": "pair_complete",
                "pairing": offer,
            });
            let _ = send_json(ws, &done).await;
            let _ = ws.close(None).await;
            debug!(peer_id = %peer.peer_id, "completed QR wireless pairing");
        }
        Err(err) => {
            warn!(error = %err, "failed to save QR wireless pairing");
            send_error(ws, "INTERNAL_ERROR", "could not persist pairing record").await;
        }
    }
}

async fn handle_code_pake<S>(
    ws: &mut WebSocketStream<S>,
    pairing: &Arc<Pairing>,
    hello: &PairHello,
    peer: &WirelessPeerMeta,
    shutdown: &CancellationToken,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if !pairing.is_method_enabled(PairingMethod::Code) {
        send_error(ws, "PAIRING_DISABLED", "code pairing is not enabled").await;
        return;
    }
    let Some(client_nonce) = hello
        .client_nonce
        .as_deref()
        .filter(|n| n.len() == 32 && decode_lower_hex(n, 16).is_some())
    else {
        send_error(ws, "INVALID_REQUEST", "missing or invalid client_nonce").await;
        return;
    };
    let Some(active) = pairing.snapshot_active_code() else {
        send_error(ws, "NO_ACTIVE_CODE", "no active pairing code on this Hub").await;
        return;
    };
    let Ok(hub_nonce_bytes) = random_bytes::<16>() else {
        send_error(ws, "INTERNAL_ERROR", "random number generator unavailable").await;
        return;
    };
    let hub_nonce = cpace::encode_lower_hex(&hub_nonce_bytes);
    let Ok(yb_scalar) = random_bytes::<32>() else {
        send_error(ws, "INTERNAL_ERROR", "random number generator unavailable").await;
        return;
    };
    let sid = cpace::compute_sid(&pairing.app_id, client_nonce, &hub_nonce);
    let sid_hex = cpace::encode_lower_hex(&sid);
    let generator = cpace::derive_generator(&active.code, &pairing.id, &sid);
    let yb = cpace::x25519(&yb_scalar, &generator);
    if cpace::is_all_zero(&yb) {
        send_error(ws, "INTERNAL_ERROR", "PAKE initialization failed").await;
        return;
    }

    let init_msg = serde_json::json!({
        "type": "pair_pake_init",
        "pairing_hub_id": pairing.id,
        "hub_nonce": hub_nonce,
        "pake_hub_pub": cpace::encode_lower_hex(&yb),
    });
    if !send_json(ws, &init_msg).await {
        return;
    }

    let finish: PairPakeFinish = match recv_json(ws, shutdown, STEP_TIMEOUT).await {
        Ok(f) => f,
        Err((code, msg)) => {
            if code != "CLOSED" {
                send_error(ws, code, msg).await;
            }
            return;
        }
    };
    if finish.msg_type != "pair_pake_finish" {
        send_error(ws, "INVALID_REQUEST", "expected pair_pake_finish").await;
        return;
    }
    let Some(ya_vec) = decode_lower_hex(&finish.pake_client_pub, 32).filter(|v| v.len() == 32)
    else {
        send_error(ws, "INVALID_REQUEST", "invalid pake_client_pub").await;
        return;
    };
    let Some(client_mac_vec) = decode_lower_hex(&finish.client_mac, 32).filter(|v| v.len() == 32)
    else {
        send_error(ws, "INVALID_REQUEST", "invalid client_mac").await;
        return;
    };
    let mut ya = [0u8; 32];
    ya.copy_from_slice(&ya_vec);
    if cpace::is_all_zero(&ya) {
        pairing.record_code_failure(&active.id);
        send_error(ws, "INVALID_PAIRING_CODE", "invalid pairing code").await;
        return;
    }
    let shared_k = cpace::x25519(&yb_scalar, &ya);
    if cpace::is_all_zero(&shared_k) {
        pairing.record_code_failure(&active.id);
        send_error(ws, "INVALID_PAIRING_CODE", "invalid pairing code").await;
        return;
    }
    let isk = cpace::derive_isk(
        &shared_k,
        &ya,
        &yb,
        &pairing.id,
        &sid,
        &hello.pairing_public_key,
    );
    let expected_client_mac = cpace::confirm_mac(&isk, b"client-confirm");
    if !bool::from(expected_client_mac.ct_eq(&client_mac_vec[..])) {
        let revoked = pairing.record_code_failure(&active.id);
        let msg = if revoked {
            "pairing code invalidated after too many failed attempts"
        } else {
            "incorrect pairing code"
        };
        send_error(ws, "INVALID_PAIRING_CODE", msg).await;
        return;
    }
    let signed = format!(
        "Connekt wireless pairing v1\n{}\n{}\n{}",
        pairing.id, sid_hex, finish.client_mac
    );
    if !verify_p256_signature(&hello.pairing_public_key, &signed, &finish.signature) {
        send_error(ws, "INVALID_SIGNATURE", "client key proof failed").await;
        return;
    }
    if !pairing.consume_pairing_code(&active.id) {
        send_error(
            ws,
            "INVALID_PAIRING_CODE",
            "pairing code was already used or expired",
        )
        .await;
        return;
    }
    match pairing.enroll_wireless(peer, &hello.pairing_public_key, PairingMethod::Code) {
        Ok(offer) => {
            let hub_mac = cpace::encode_lower_hex(&cpace::confirm_mac(&isk, b"hub-confirm"));
            let done = serde_json::json!({
                "type": "pair_complete",
                "hub_mac": hub_mac,
                "pairing": offer,
            });
            let _ = send_json(ws, &done).await;
            let _ = ws.close(None).await;
            debug!(peer_id = %peer.peer_id, "completed CPace short-code wireless pairing");
        }
        Err(err) => {
            warn!(error = %err, "failed to save short-code wireless pairing");
            send_error(ws, "INTERNAL_ERROR", "could not persist pairing record").await;
        }
    }
}

struct ApprovalGuard {
    pairing: Arc<Pairing>,
    peer_id: String,
    remote_ip: Option<std::net::IpAddr>,
    rejected: bool,
    released: bool,
}

impl ApprovalGuard {
    fn mark_rejected(&mut self) {
        self.rejected = true;
    }
    fn release(&mut self) {
        if !self.released {
            self.released = true;
            self.pairing
                .finish_approval(&self.peer_id, self.remote_ip, self.rejected);
        }
    }
}

impl Drop for ApprovalGuard {
    fn drop(&mut self) {
        self.release();
    }
}

async fn handle_approval<S>(
    ws: &mut WebSocketStream<S>,
    pairing: &Arc<Pairing>,
    hello: &PairHello,
    peer: &WirelessPeerMeta,
    remote: SocketAddr,
    shutdown: &CancellationToken,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let remote_ip = Some(remote.ip());
    let approval_tx = match pairing.try_begin_approval(&peer.peer_id, remote_ip) {
        Ok(tx) => tx,
        Err((code, msg)) => {
            send_error(ws, code, msg).await;
            return;
        }
    };
    let mut guard = ApprovalGuard {
        pairing: pairing.clone(),
        peer_id: peer.peer_id.clone(),
        remote_ip,
        rejected: false,
        released: false,
    };

    let Ok(nonce_h) = random_token() else {
        send_error(ws, "INTERNAL_ERROR", "random number generator unavailable").await;
        return;
    };
    let commit_h = cpace::encode_lower_hex(&Sha256::digest(nonce_h.as_bytes()));
    let commit_msg = serde_json::json!({
        "type": "pair_commit",
        "pairing_hub_id": pairing.id,
        "commit_h": commit_h,
    });
    if !send_json(ws, &commit_msg).await {
        return;
    }

    let prove: PairProve = match recv_json(ws, shutdown, STEP_TIMEOUT).await {
        Ok(p) => p,
        Err((code, msg)) => {
            if code != "CLOSED" {
                send_error(ws, code, msg).await;
            }
            return;
        }
    };
    let Some(nonce_c) = prove
        .nonce_c
        .as_deref()
        .filter(|n| n.len() == 64 && decode_lower_hex(n, 32).is_some())
    else {
        send_error(ws, "INVALID_REQUEST", "missing or invalid nonce_c").await;
        return;
    };
    if prove.msg_type != "pair_prove" {
        send_error(ws, "INVALID_REQUEST", "expected pair_prove").await;
        return;
    }
    let signed = format!(
        "Connekt approval v1\n{}\n{}\n{}",
        pairing.id, commit_h, nonce_c
    );
    if !verify_p256_signature(&hello.pairing_public_key, &signed, &prove.signature) {
        send_error(ws, "INVALID_SIGNATURE", "client approval proof failed").await;
        return;
    }

    let reveal_msg = serde_json::json!({
        "type": "pair_reveal",
        "nonce_h": nonce_h,
        "expires_in_ms": APPROVAL_TIMEOUT.as_millis() as u64,
    });
    if !send_json(ws, &reveal_msg).await {
        return;
    }

    let verification_code =
        cpace::approval_sas(&pairing.id, &hello.pairing_public_key, &nonce_h, nonce_c);
    let Ok(req_id_hex) = random_bytes::<16>() else {
        send_error(ws, "INTERNAL_ERROR", "random number generator unavailable").await;
        return;
    };
    let req_id = format!("req-{}", cpace::encode_lower_hex(&req_id_hex));
    let info = PairingRequestInfo {
        id: req_id,
        peer_id: peer.peer_id.clone(),
        device_id: peer.device_id.clone(),
        package_name: peer.package_name.clone(),
        app_name: peer.app_name.clone(),
        process_name: peer.process_name.clone(),
        platform: peer.platform.clone(),
        model: peer.model.clone(),
        verification_code,
        expires_at_ms: now_unix_ms().saturating_add(APPROVAL_TIMEOUT.as_millis() as u64),
    };
    let (decision_tx, mut decision_rx) = oneshot::channel();
    if approval_tx
        .try_send(IncomingPairingRequest::new(info, decision_tx))
        .is_err()
    {
        send_error(
            ws,
            "PAIRING_UNAVAILABLE",
            "approval handler is busy or unavailable",
        )
        .await;
        return;
    }

    // Wait for Hub decision while also watching for client disconnect or shutdown.
    let deadline = tokio::time::Instant::now() + APPROVAL_TIMEOUT;
    let approved = loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                send_error(ws, "HUB_CLOSED", "Hub is shutting down").await;
                return;
            }
            _ = tokio::time::sleep_until(deadline) => {
                send_error(ws, "PAIRING_TIMEOUT", "pairing approval timed out").await;
                return;
            }
            res = &mut decision_rx => {
                match res {
                    Ok(true) => break true,
                    Ok(false) | Err(_) => {
                        guard.mark_rejected();
                        send_error(ws, "PAIRING_REJECTED", "pairing request was rejected").await;
                        return;
                    }
                }
            }
            maybe_frame = ws.next() => {
                match maybe_frame {
                    Some(Ok(Message::Ping(data))) => {
                        let _ = ws.send(Message::Pong(data)).await;
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    _ => {
                        // Client closed or sent unexpected message while waiting for approval.
                        return;
                    }
                }
            }
        }
    };

    if approved {
        match pairing.enroll_wireless(peer, &hello.pairing_public_key, PairingMethod::Approval) {
            Ok(offer) => {
                let done = serde_json::json!({
                    "type": "pair_complete",
                    "pairing": offer,
                });
                let _ = send_json(ws, &done).await;
                let _ = ws.close(None).await;
                debug!(peer_id = %peer.peer_id, "completed approval wireless pairing");
            }
            Err(err) => {
                warn!(error = %err, "failed to save approval wireless pairing");
                send_error(ws, "INTERNAL_ERROR", "could not persist pairing record").await;
            }
        }
    }
    guard.release();
}
