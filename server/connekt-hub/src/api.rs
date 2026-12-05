use crate::DaemonState;
use connekt_core::{ConnektError, ErrorCode, IntoTargets, PeerInfo, Targets};
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

const DAEMON_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Payload encoding format used across HTTP and WebSocket Control API JSON envelopes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PayloadEncoding {
    #[default]
    Utf8,
    Base64,
}

/// Decodes a JSON payload string into raw bytes according to `encoding`.
pub fn decode_payload(raw: &str, encoding: PayloadEncoding) -> Result<Bytes, (ErrorCode, String)> {
    match encoding {
        PayloadEncoding::Utf8 => Ok(Bytes::copy_from_slice(raw.as_bytes())),
        PayloadEncoding::Base64 => BASE64
            .decode(raw)
            .map(Bytes::from)
            .map_err(|e| (ErrorCode::InvalidRequest, format!("invalid base64 payload: {e}"))),
    }
}

/// Encodes raw bytes into `(encoding, string)`, using `utf8` when valid UTF-8 and falling back to `base64`.
pub fn encode_payload(bytes: &[u8]) -> (PayloadEncoding, String) {
    match std::str::from_utf8(bytes) {
        Ok(text) => (PayloadEncoding::Utf8, text.to_string()),
        Err(_) => (PayloadEncoding::Base64, BASE64.encode(bytes)),
    }
}

/// Maps an [`ConnektError`] to a standard protocol `(ErrorCode, String)` pair.
pub fn map_error(err: ConnektError) -> (ErrorCode, String) {
    match err {
        ConnektError::PeerOffline(p) => (ErrorCode::PeerOffline, format!("peer '{p}' is offline")),
        ConnektError::Timeout(d) => (
            ErrorCode::Timeout,
            format!("request timed out after {}ms", d.as_millis()),
        ),
        ConnektError::Remote { code, message } => (code, message),
        ConnektError::InvalidArgument(msg) => (ErrorCode::InvalidRequest, msg),
        other => (ErrorCode::InternalError, other.to_string()),
    }
}

#[derive(Serialize)]
pub struct HealthResponse {
    pub status: &'static str,
    pub version: &'static str,
    pub web_ui: bool,
    pub uptime_ms: u64,
    pub transports: TransportsHealth,
    pub online_peers: usize,
}

#[derive(Serialize)]
pub struct TransportsHealth {
    pub adb: AdbHealth,
    pub usbmux: UsbmuxHealth,
    pub lan_ws: LanWsHealth,
    pub bonjour: BonjourHealth,
}

#[derive(Serialize)]
pub struct AdbHealth {
    pub enabled: bool,
    pub reverse_port: u16,
}

#[derive(Serialize)]
pub struct UsbmuxHealth {
    pub enabled: bool,
    pub port_range: [u16; 2],
}

#[derive(Serialize)]
pub struct LanWsHealth {
    pub enabled: bool,
    pub listen: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan_urls: Vec<String>,
}

#[derive(Serialize)]
pub struct BonjourHealth {
    pub enabled: bool,
}

pub async fn health(State(state): State<Arc<DaemonState>>) -> Json<HealthResponse> {
    let lan_urls = if state.config.lan_ws_enabled {
        state.hub.lan_ws_urls().await
    } else {
        Vec::new()
    };
    Json(HealthResponse {
        status: "ok",
        version: DAEMON_VERSION,
        web_ui: cfg!(feature = "web-ui"),
        uptime_ms: state.hub.uptime_ms(),
        transports: TransportsHealth {
            adb: AdbHealth {
                enabled: state.config.adb_enabled,
                reverse_port: state.config.adb_reverse_port,
            },
            usbmux: UsbmuxHealth {
                enabled: state.config.usbmux_enabled,
                port_range: [
                    state.config.usbmux_port_range.0,
                    state.config.usbmux_port_range.1,
                ],
            },
            lan_ws: LanWsHealth {
                enabled: state.config.lan_ws_enabled,
                listen: state.config.listen_addr.clone(),
                lan_urls,
            },
            bonjour: BonjourHealth {
                enabled: state.config.bonjour_enabled,
            },
        },
        online_peers: state.hub.peer_count().await,
    })
}

#[derive(Serialize)]
pub struct PeersResponse {
    pub peers: Vec<PeerInfo>,
}

pub async fn list_peers(State(state): State<Arc<DaemonState>>) -> Json<PeersResponse> {
    Json(PeersResponse {
        peers: state.hub.list_peers().await,
    })
}

/// Single peer ID, `"*"` broadcast, or array of peer IDs accepted by Control API `send` endpoints.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum DstInput {
    One(String),
    Many(Vec<String>),
}

impl<'a> IntoTargets<'a> for &'a DstInput {
    fn into_targets(self) -> Targets<'a> {
        match self {
            DstInput::One(s) => Targets::One(s.as_str()),
            DstInput::Many(list) => Targets::ManyStrings(list.as_slice()),
        }
    }
}

#[derive(Deserialize)]
pub struct SendRequestBody {
    pub dst: DstInput,
    pub ch: String,
    #[serde(default)]
    pub payload_encoding: PayloadEncoding,
    #[serde(default)]
    pub payload: String,
}

#[derive(Serialize)]
pub struct SendResponseBody {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub err_code: Option<ErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub err_msg: Option<String>,
}

pub async fn send_message(
    State(state): State<Arc<DaemonState>>,
    Json(body): Json<SendRequestBody>,
) -> (StatusCode, Json<SendResponseBody>) {
    let payload = match decode_payload(&body.payload, body.payload_encoding) {
        Ok(b) => b,
        Err((code, msg)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(SendResponseBody {
                    ok: false,
                    delivered_count: None,
                    err_code: Some(code),
                    err_msg: Some(msg),
                }),
            );
        }
    };

    match state.hub.send(&body.dst, &body.ch, payload).await {
        Ok(delivered) => (
            StatusCode::OK,
            Json(SendResponseBody {
                ok: true,
                delivered_count: Some(delivered),
                err_code: None,
                err_msg: None,
            }),
        ),
        Err(err) => {
            let (code, msg) = map_error(err);
            let status = match code {
                ErrorCode::PeerOffline => StatusCode::NOT_FOUND,
                ErrorCode::InvalidRequest => StatusCode::BAD_REQUEST,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            };
            (
                status,
                Json(SendResponseBody {
                    ok: false,
                    delivered_count: None,
                    err_code: Some(code),
                    err_msg: Some(msg),
                }),
            )
        }
    }
}

#[derive(Deserialize)]
pub struct RpcRequestBody {
    pub dst: String,
    pub ch: String,
    #[serde(default)]
    pub payload_encoding: PayloadEncoding,
    #[serde(default)]
    pub payload: String,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_timeout_ms() -> u64 {
    5_000
}

#[derive(Serialize)]
pub struct RpcResponseBody {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload_encoding: Option<PayloadEncoding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub err_code: Option<ErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub err_msg: Option<String>,
}

pub async fn send_request(
    State(state): State<Arc<DaemonState>>,
    Json(body): Json<RpcRequestBody>,
) -> (StatusCode, Json<RpcResponseBody>) {
    let payload = match decode_payload(&body.payload, body.payload_encoding) {
        Ok(b) => b,
        Err((code, msg)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(RpcResponseBody {
                    ok: false,
                    src: None,
                    ch: None,
                    payload_encoding: None,
                    payload: None,
                    err_code: Some(code),
                    err_msg: Some(msg),
                }),
            );
        }
    };

    let timeout = Duration::from_millis(body.timeout_ms.max(1));
    match state.hub.request(&body.dst, &body.ch, payload, timeout).await {
        Ok(resp_bytes) => {
            let (enc, encoded) = encode_payload(&resp_bytes);
            (
                StatusCode::OK,
                Json(RpcResponseBody {
                    ok: true,
                    src: Some(body.dst),
                    ch: Some(body.ch),
                    payload_encoding: Some(enc),
                    payload: Some(encoded),
                    err_code: None,
                    err_msg: None,
                }),
            )
        }
        Err(err) => {
            let (code, msg) = map_error(err);
            let status = match code {
                ErrorCode::PeerOffline => StatusCode::NOT_FOUND,
                ErrorCode::Timeout => StatusCode::GATEWAY_TIMEOUT,
                ErrorCode::InvalidRequest => StatusCode::BAD_REQUEST,
                _ => StatusCode::OK,
            };
            (
                status,
                Json(RpcResponseBody {
                    ok: false,
                    src: None,
                    ch: Some(body.ch),
                    payload_encoding: None,
                    payload: None,
                    err_code: Some(code),
                    err_msg: Some(msg),
                }),
            )
        }
    }
}
