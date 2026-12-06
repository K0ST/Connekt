use crate::error::ErrorCode;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;

/// Reserved routing address for the PC Hub itself.
pub const PEER_PC: &str = "pc";
/// Reserved routing address for broadcasting `DATA` frames to all online peers.
pub const PEER_BROADCAST: &str = "*";
/// Capability token negotiated in `HELLO` / `HELLO_ACK` enabling zero-loss USB <-> Wi-Fi
/// session migration (`FLAG_HAS_SEQ` + `FrameType::Ack` + replay buffer).
pub const CAP_RELIABLE_FAILOVER: &str = "reliable_failover";

/// Underlying physical/network transport kind.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TransportKind {
    Adb,
    Usbmux,
    Lan,
    Relay,
    Custom(String),
}

impl TransportKind {
    /// Link priority for automatic multi-link selection (`adb/usbmux > lan > custom > relay`).
    pub fn priority(&self) -> u8 {
        match self {
            Self::Adb | Self::Usbmux => 100,
            Self::Lan => 50,
            Self::Custom(_) => 25,
            Self::Relay => 10,
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Adb => "adb",
            Self::Usbmux => "usbmux",
            Self::Lan => "lan",
            Self::Relay => "relay",
            Self::Custom(name) => name.as_str(),
        }
    }

    /// Returns `true` for physically tethered higher-trust USB transports (`adb` and `usbmux`).
    pub fn is_usb(&self) -> bool {
        matches!(self, Self::Adb | Self::Usbmux)
    }
}

impl Serialize for TransportKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for TransportKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(match s.as_str() {
            "adb" => Self::Adb,
            "usbmux" => Self::Usbmux,
            "lan" => Self::Lan,
            "relay" => Self::Relay,
            _ => Self::Custom(s),
        })
    }
}

/// Optional product id on handshake and discovery packets. The inner fields stay
/// at the top level, so existing code constructing unscoped headers is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppHeader<T> {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_id: String,
    #[serde(flatten)]
    pub header: T,
}

impl<T> AppHeader<T> {
    pub fn new(app_id: &str, header: T) -> Self {
        Self {
            app_id: app_id.trim().to_owned(),
            header,
        }
    }
}

/// JSON header for `HELLO` (Client -> PC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloHeader {
    pub peer_id: String,
    pub device_id: String,
    pub package_name: String,
    #[serde(default)]
    pub app_name: String,
    #[serde(default)]
    pub process_name: String,
    #[serde(default)]
    pub pid: u32,
    #[serde(default = "default_platform")]
    pub platform: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub manufacturer: String,
    #[serde(default)]
    pub os_version: String,
    pub transport: TransportKind,
    #[serde(default)]
    pub sdk_version: String,
    /// Stable per-process session epoch ID for zero-loss multi-link migration & resume.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_id: String,
    /// Optional capability tokens advertised by the client (e.g. `["reliable_failover"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caps: Vec<String>,
    /// Highest contiguous `seq` already received from the Hub in this `session_id`.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub last_rx_seq: u64,
}

impl HelloHeader {
    pub fn supports_reliable_failover(&self) -> bool {
        !self.session_id.is_empty() && self.caps.iter().any(|c| c == CAP_RELIABLE_FAILOVER)
    }
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn default_platform() -> String {
    "android".to_string()
}

/// JSON header for `HELLO_ACK` (PC -> Client).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloAckHeader {
    pub hub_id: String,
    pub hub_version: String,
    pub accepted_peer_id: String,
    pub heartbeat_interval_ms: u64,
    /// Optional ordered candidate LAN WebSocket URLs (`ws://<ip>:<port>/ws`) advertised by PC Hub
    /// so USB-connected clients can automatically prepare Wi-Fi failover without manual IP entry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lan_urls: Vec<String>,
    /// Negotiated capability tokens supported by both Hub and client.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caps: Vec<String>,
    /// Highest contiguous `seq` already received by the Hub from this client session.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub last_rx_seq: u64,
    /// `true` when this connection attached to or resumed an existing live/suspended session.
    #[serde(default, skip_serializing_if = "is_false")]
    pub resumed: bool,
}

/// Public snapshot describing an online peer (an Android App instance).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub peer_id: String,
    pub device_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    pub package_name: String,
    pub app_name: String,
    pub process_name: String,
    pub pid: u32,
    pub platform: String,
    pub model: String,
    pub manufacturer: String,
    pub os_version: String,
    pub sdk_version: String,
    pub transports: Vec<TransportKind>,
    pub active_transport: TransportKind,
    pub connected_at_ms: u64,
}

/// JSON header for `PEER_LIST` (PC -> Client).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerListHeader {
    pub peers: Vec<PeerInfo>,
}

/// JSON header for `DATA`, `REQ`, `RESP`, `STREAM_OPEN`, and error `STREAM_CLOSE` frames.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteHeader {
    #[serde(default)]
    pub src: String,
    #[serde(default)]
    pub dst: String,
    /// Optional multicast destination list for unidirectional `DATA` and `STREAM_OPEN` frames.
    /// Omitted on the wire when empty so unicast/broadcast frames have zero overhead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dsts: Vec<String>,
    #[serde(default)]
    pub ch: String,
    /// Optional lightweight key-value metadata carried once on `STREAM_OPEN`.
    /// Omitted on the wire when empty so non-stream frames have zero overhead.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub meta: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub err_code: Option<ErrorCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub err_msg: Option<String>,
}
